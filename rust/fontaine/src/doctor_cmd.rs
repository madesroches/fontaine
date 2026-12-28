//! `fontaine doctor`: reads the setup and says what loaded, what did not, and why. It starts no
//! session and sends no prompt; the only processes it starts are the MCP servers a session
//! would start, and only to count their tools. `--fix` rewrites the auto-memory index, and nothing
//! else, after showing every edit and asking for confirmation on a terminal.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use fontaine_sdk::core::audit::{self, AuditLog, Decision, DecisionRecord};
use fontaine_sdk::core::config::{self, Config, LayerDiagnosis, Slot};
use fontaine_sdk::core::config_catalog::Running;
use fontaine_sdk::core::containment;
use fontaine_sdk::core::dirs::Dirs;
use fontaine_sdk::core::doctor_report::{
    self as report, DoctorReport, ExtensionFacts, Finding, GuardianFact, HookCount, McpRow,
    ModelFacts, ProjectExecutables, Section, SkillCounts, TrustFacts,
};
use fontaine_sdk::core::extensions::{self, Scope};
use fontaine_sdk::core::instructions::{self, Sources};
use fontaine_sdk::core::memory;
use fontaine_sdk::core::models::{
    self, GuardianChoice, GuardianModel, LISTING_TIMEOUT, ResolveParams,
};
use fontaine_sdk::core::plugins::PluginContributions;
use fontaine_sdk::core::session;
use fontaine_sdk::core::tier::Tier;
use fontaine_sdk::core::trust;
use fontaine_sdk::guardian::Profile;
use fontaine_sdk::tools::display::escape_controls;
use fontaine_sdk::tools::error_chain::chain;
use serde_json::json;

use crate::cli::{Cli, DoctorArgs, ReportFormat, Toggle};
use crate::mcp_probe::{apply_installed_plugins, probe_servers};
use crate::telemetry::{self, DebugSink};
use crate::{
    Host, home_dir, load_params, resolve_dirs, resolve_roots, shared_env, timeout, trust_summary,
};

pub fn run(cli: &Cli, args: &DoctorArgs, host: &Host, sink: Option<&DebugSink>) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("fontaine: cannot start the async runtime: {}", chain(&e));
            return ExitCode::from(1);
        }
    };
    let built = runtime.block_on(build_report(cli, args, host, sink));
    let mut report = built.report;
    let mut refused = false;
    if args.fix
        && let (Some(dirs), Some(store)) = (built.dirs.as_ref(), built.store.as_deref())
    {
        refused = fix(cli, dirs, store, built.auto, &mut report);
    }
    match args.format.format {
        ReportFormat::Text => print!("{}", report.render_text()),
        ReportFormat::Json => println!("{}", report.to_json()),
    }
    if refused || report.failed() {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

/// The one plan `doctor --fix` gates on: reports why it refused on stderr and returns whether the
/// run must exit 1, replacing the report's Memory section with the post-fix one when an edit was
/// applied.
fn fix(
    cli: &Cli,
    dirs: &Dirs,
    store: &Path,
    auto: Option<bool>,
    doctor: &mut DoctorReport,
) -> bool {
    let plan = match memory::plan_repair(store) {
        Ok(plan) => plan,
        Err(e) => {
            eprintln!("fontaine: doctor --fix: {}", chain(&e));
            return true;
        }
    };
    if plan.edits().is_empty() {
        for line in memory::skip_lines(&plan) {
            eprintln!("fontaine: doctor --fix: {line}");
        }
        return false;
    }
    if cli.print || !std::io::stdin().is_terminal() {
        eprintln!(
            "fontaine: doctor --fix: refusing to apply {} edit(s) to the memory store without a terminal to confirm on",
            plan.edits().len()
        );
        return true;
    }
    let mut input = std::io::stdin().lock();
    let mut out = std::io::stderr();
    let outcome = apply_fix(dirs, store, &plan, &mut input, &mut out);
    match outcome {
        FixOutcome::Nothing => false,
        FixOutcome::Declined => {
            eprintln!("fontaine: doctor --fix: declined; the memory store is unchanged");
            false
        }
        FixOutcome::Refused(reason) => {
            eprintln!("fontaine: doctor --fix: {reason}");
            true
        }
        FixOutcome::Applied { rows, audit_error } => {
            let findings = memory::check(store);
            let mut section = report::memory_section(store, auto, &findings);
            let fixed: Vec<Finding> = rows
                .iter()
                .map(|row| Finding::ok("fixed", row.clone()))
                .collect();
            // The two leading rows are the store and the setting; the edits come before the
            // findings of the post-fix check.
            section.findings.splice(2..2, fixed);
            if let Some(existing) = doctor
                .sections
                .iter_mut()
                .find(|section| section.title == report::MEMORY)
            {
                *existing = section;
            }
            if let Some(error) = audit_error {
                eprintln!(
                    "fontaine: doctor --fix: the memory store was repaired, but an audit record could not be written: {error}"
                );
                return true;
            }
            false
        }
    }
}

/// What one `doctor --fix` run did.
#[derive(Debug, PartialEq, Eq)]
enum FixOutcome {
    Nothing,
    Declined,
    /// Nothing was written; the reason, or the error chain of a failed apply.
    Refused(String),
    /// The index was written: `rows` are the `fixed` report rows, and `audit_error` is the error
    /// chain of an audit append that failed after the write (nothing else about the repair failed).
    Applied {
        rows: Vec<String>,
        audit_error: Option<String>,
    },
}

/// Confirms and applies one repair plan: shows it on `out`, reads one answer from `input`, writes
/// the index and records every edit in a fresh audit log. The topic files are never written.
fn apply_fix(
    dirs: &Dirs,
    store: &Path,
    plan: &memory::RepairPlan,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> FixOutcome {
    if plan.edits().is_empty() {
        return FixOutcome::Nothing;
    }
    match memory::confirm_repair(plan, input, out) {
        Ok(true) => {}
        Ok(false) => return FixOutcome::Declined,
        Err(e) => return FixOutcome::Refused(chain(&e)),
    }
    // The audit log is opened before the index is written, so a data directory that cannot be
    // written refuses the repair with the store untouched.
    let session_id = session::new_id();
    let log = match AuditLog::create(&dirs.data, &session_id) {
        Ok(log) => log,
        Err(e) => {
            return FixOutcome::Refused(format!(
                "cannot write an audit record for the repair of {}: {}",
                store.display(),
                chain(&e)
            ));
        }
    };
    if let Err(e) = memory::apply_repair(plan) {
        return FixOutcome::Refused(chain(&e));
    }
    let mut rows = Vec::new();
    let mut audit_error = None;
    for edit in plan.edits() {
        rows.push(fixed_row(edit));
        if audit_error.is_some() {
            continue;
        }
        let (digest, explanation) = audit_parts(edit);
        let mut record = DecisionRecord::new(
            session_id.clone(),
            "user".to_string(),
            "memory".to_string(),
            digest,
            Tier::Human,
            Decision::Allow,
            "doctor".to_string(),
            false,
        );
        record.rule = Some("doctor_fix".to_string());
        record.explanation = Some(explanation);
        if let Err(e) = log.append(&record) {
            audit_error = Some(chain(&e));
        }
    }
    FixOutcome::Applied { rows, audit_error }
}

/// What the report row of one applied edit says.
fn fixed_row(edit: &memory::Edit) -> String {
    match edit {
        memory::Edit::Remove {
            line,
            text,
            targets,
        } => {
            let text = escape_controls(text);
            if targets.is_empty() {
                format!("removed index line {line}: {text}")
            } else {
                format!(
                    "removed index line {line} (linked {}): {text}",
                    targets.join(", ")
                )
            }
        }
        memory::Edit::Link { file, line, .. } => {
            format!("appended {line} for the orphan {file}")
        }
    }
}

/// The audit record of one applied edit: the digest of the affected line and store files only,
/// and an explanation that names them without the index line's own text.
fn audit_parts(edit: &memory::Edit) -> (String, String) {
    match edit {
        memory::Edit::Remove { line, targets, .. } => (
            audit::args_digest(&json!({ "line": line, "targets": targets })),
            if targets.is_empty() {
                format!("removed index line {line}")
            } else {
                format!("removed index line {line} (linked {})", targets.join(", "))
            },
        ),
        memory::Edit::Link { file, line, .. } => (
            audit::args_digest(&json!({ "append": file })),
            format!("appended {line} for the orphan {file}"),
        ),
    }
}

/// What `build_report` gathered that `--fix` needs afterwards.
struct Built {
    report: DoctorReport,
    /// `None` only when the directories could not be resolved.
    dirs: Option<Dirs>,
    store: Option<PathBuf>,
    /// The `[memory] auto` value the Memory section was built with, `None` when the config did
    /// not load.
    auto: Option<bool>,
}

async fn build_report(
    cli: &Cli,
    args: &DoctorArgs,
    host: &Host,
    sink: Option<&DebugSink>,
) -> Built {
    let version = crate::VERSION;
    let dirs = match telemetry::with_debug_only(sink, || resolve_dirs(host)) {
        Ok(dirs) => dirs,
        Err(e) => {
            return Built {
                report: DoctorReport {
                    sections: vec![report::install_failure_section(version, &e)],
                },
                dirs: None,
                store: None,
                auto: None,
            };
        }
    };
    let params = load_params(cli, host, &dirs);
    let loaded = telemetry::with_debug_only(sink, || config::load(&params));
    let (mut config, load_error, layers) = match loaded {
        Ok(config) => {
            let layers = LayerDiagnosis::from_scopes(&config, &dirs.data);
            (Some(config), None, layers)
        }
        Err(e) => {
            let layers = telemetry::with_debug_only(sink, || config::diagnose(&params));
            (None, Some(e), layers)
        }
    };
    let workspace = match &config {
        Some(config) => config.workspace.clone(),
        None => std::fs::canonicalize(&host.cwd).unwrap_or_else(|_| host.cwd.clone()),
    };

    let mut sections = vec![
        report::install_section(version, &dirs.config, &dirs.data, &workspace),
        report::layers_section(
            &layers,
            load_error.as_ref().map(|e| e as &dyn std::error::Error),
        ),
    ];
    let trusted = trust::is_trusted(&dirs.data, &workspace);

    let Some(base) = config.take() else {
        sections.push(report::skipped_section(report::SETTINGS));
        sections.push(report::trust_section(&TrustFacts {
            workspace: &workspace,
            trusted,
            headless_requires_trust: false,
            store_problem: trust::unreadable(&dirs.data),
            project: None,
        }));
        sections.push(report::skipped_section(report::MODELS));
        sections.push(report::skipped_section(report::MCP));
        sections.push(report::skipped_section(report::EXTENSIONS));
        let store = memory::dir(&dirs.data, &workspace);
        sections.push(report::memory_section(&store, None, &memory::check(&store)));
        return Built {
            report: DoctorReport { sections },
            dirs: Some(dirs),
            store: Some(store),
            auto: None,
        };
    };

    // Plugin servers, hooks and skills belong to a session's configuration, so they are applied
    // here; staged updates are not, because applying them writes.
    let (config, contributions, plugin_error) = apply_installed_plugins(base, &dirs, host);

    let resolved = timeout(
        LISTING_TIMEOUT,
        models::resolve(&ResolveParams {
            config: &config,
            data_dir: &dirs.data,
            env: shared_env(host),
            model_override: cli.model.as_deref(),
            session_id: None,
        }),
    )
    .await;
    let pinned_guardian = resolved.as_ref().ok().and_then(|m| {
        (m.guardian_choice == GuardianChoice::Pinned)
            .then(|| m.guardian.as_ref().map(|g| g.reference().to_string()))
            .flatten()
    });
    let main_model = resolved
        .as_ref()
        .map(|m| m.main.reference.to_string())
        .unwrap_or_else(|_| "(not resolved)".to_string());
    let running = Running {
        theme: config.tui.theme.as_str(),
        main_model: &main_model,
        guardian_model: pinned_guardian.as_deref(),
        effort: cli.effort.or(config.effort),
    };
    sections.push(report::settings_section(&config, &running, args.all));
    sections.push(report::trust_section(&TrustFacts {
        workspace: &workspace,
        trusted,
        headless_requires_trust: config.headless.require_trust,
        store_problem: trust::unreadable(&dirs.data),
        project: Some({
            let summary = trust_summary(&config);
            ProjectExecutables {
                hooks: summary.hooks,
                servers: summary.servers,
                skills: summary.skills,
            }
        }),
    }));
    let contained = containment::resolve(
        config.guardian.profile,
        cli.in_container,
        containment::detect(),
    );
    let mut models_section = report::models_section(
        resolved.as_ref().map(model_facts).map_err(|e| chain(&**e)),
        match contained.profile {
            Profile::Full => "full",
            Profile::Minimal => "minimal",
        },
    );
    if let Some(notice) = contained.notice {
        models_section
            .findings
            .push(Finding::warn("notice", notice.headline));
    }
    sections.push(models_section);
    sections.push(mcp_section(&config, &dirs, host, args, trusted).await);
    sections.push(extensions_section(
        cli,
        &config,
        &dirs,
        host,
        &contributions,
        plugin_error,
        trusted,
    ));
    let auto = Some(config.memory.auto);
    let store = memory::dir(&dirs.data, &workspace);
    sections.push(report::memory_section(&store, auto, &memory::check(&store)));
    Built {
        report: DoctorReport { sections },
        dirs: Some(dirs),
        store: Some(store),
        auto,
    }
}

fn model_facts(models: &models::Models) -> ModelFacts {
    ModelFacts {
        main: models.main.reference.to_string(),
        guardian: match &models.guardian {
            Some(GuardianModel::Ready(handle)) => GuardianFact::Ready(handle.reference.to_string()),
            Some(GuardianModel::Unavailable {
                reference, reason, ..
            }) => GuardianFact::Unavailable {
                reference: reference.to_string(),
                reason: reason.clone(),
            },
            None => GuardianFact::NotConfigured,
        },
        choice: match models.guardian_choice {
            GuardianChoice::Pinned => "pinned",
            GuardianChoice::Default => "default",
            GuardianChoice::MainFallback => "main model",
        },
        notices: models.notices.iter().map(ToString::to_string).collect(),
    }
}

async fn mcp_section(
    config: &Config,
    dirs: &Dirs,
    host: &Host,
    args: &DoctorArgs,
    trusted: bool,
) -> Section {
    let probed = probe_servers(
        config,
        dirs,
        host,
        trusted,
        args.connect != Toggle::No,
        None,
    )
    .await;
    let rows: Vec<McpRow> = probed
        .into_iter()
        .map(|probed| {
            let server = &config.mcp_servers[&probed.name];
            let origin = config
                .mcp_origins
                .get(&probed.name)
                .copied()
                .unwrap_or_default();
            McpRow {
                name: probed.name,
                origin: origin.slot.label(),
                transport: if server.command.is_some() {
                    "stdio"
                } else {
                    "http"
                },
                gate: probed.gate,
                project: origin.is_project(),
                state: probed.state,
            }
        })
        .collect();
    report::mcp_section(&rows)
}

fn extensions_section(
    cli: &Cli,
    config: &Config,
    dirs: &Dirs,
    host: &Host,
    contributions: &PluginContributions,
    plugin_error: Option<String>,
    trusted: bool,
) -> Section {
    let roots = resolve_roots(cli, config, host);
    let sources = Sources::for_launch(
        dirs.config.clone(),
        home_dir(host),
        &roots.roots,
        config
            .permissions
            .deny
            .iter()
            .map(|r| r.rule.clone())
            .collect(),
    );
    let loaded = instructions::load(&sources);

    let mut warnings: Vec<String> = roots.warnings;
    warnings.extend(config.warnings.iter().cloned());
    warnings.extend(contributions.warnings.iter().cloned());
    warnings.extend(config.lsp_table().warnings);
    let servers: Vec<String> = config.mcp_servers.keys().cloned().collect();
    let mut skill_warnings = Vec::new();
    let skills = extensions::load(&mut extensions::LoadParams {
        config_dir: &dirs.config,
        project_root: &config.workspace,
        servers: &servers,
        plugins: &contributions.dirs,
        warnings: &mut skill_warnings,
    })
    .map(|loaded| {
        let count = |scope| loaded.skills.iter().filter(|s| s.scope == scope).count();
        SkillCounts {
            user: count(Scope::User),
            project: count(Scope::Project),
            plugin: count(Scope::Plugin),
            agents: loaded.agent_types.len(),
        }
    })
    .map_err(|e| chain(&e));
    warnings.extend(skill_warnings);

    report::extensions_section(&ExtensionFacts {
        instructions: loaded
            .files
            .iter()
            .map(|f| (f.path.clone(), f.origin.label()))
            .collect(),
        instruction_warnings: loaded.warnings,
        hooks: hook_counts(config),
        workspace_trusted: trusted,
        headless_requires_trust: config.headless.require_trust,
        skills,
        plugin_error,
        warnings,
    })
}

/// Hooks per event and scope, in the order the events are documented.
fn hook_counts(config: &Config) -> Vec<HookCount> {
    let events = config
        .hooks
        .iter()
        .map(|(event, list)| (event.config_key(), list));
    let mut out = Vec::new();
    for (event, list) in events {
        for slot in [
            Slot::User,
            Slot::Project,
            Slot::ProjectLocal,
            Slot::Cli,
            Slot::Plugin,
        ] {
            let count = list.iter().filter(|h| h.origin.slot == slot).count();
            if count > 0 {
                out.push(HookCount {
                    event,
                    scope: slot.label(),
                    project: matches!(slot, Slot::Project | Slot::ProjectLocal),
                    count,
                    never_run: list
                        .iter()
                        .filter(|h| {
                            h.origin.slot == slot
                                && h.origin.is_project()
                                && h.kind != config::HandlerKind::Command
                                && !h.origin.user_trust
                        })
                        .count(),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(data: &Path) -> Dirs {
        Dirs {
            config: data.join("config"),
            data: data.to_path_buf(),
        }
    }

    fn store(tmp: &Path) -> PathBuf {
        let dir = tmp.join("memory").join("k");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run(
        dirs: &Dirs,
        store: &Path,
        plan: &memory::RepairPlan,
        answer: &str,
    ) -> (FixOutcome, String) {
        let mut input = std::io::Cursor::new(answer.to_string());
        let mut out: Vec<u8> = Vec::new();
        let outcome = apply_fix(dirs, store, plan, &mut input, &mut out);
        (outcome, String::from_utf8(out).unwrap())
    }

    fn audit_records(data: &Path) -> Vec<DecisionRecord> {
        let dir = data.join("audit");
        let mut records = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            for line in text.lines() {
                records.push(serde_json::from_str(line).unwrap());
            }
        }
        records
    }

    #[test]
    fn an_accepted_plan_rewrites_the_index_and_audits_every_edit() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = dirs(tmp.path());
        let store = store(tmp.path());
        let index = "- [gone](gone.md)\n";
        std::fs::write(store.join("MEMORY.md"), index).unwrap();
        std::fs::write(store.join("notes.md"), "Build and test commands\n").unwrap();
        let plan = memory::plan_repair(&store).unwrap();
        let (outcome, prompt) = run(&dirs, &store, &plan, "y\n");
        assert!(
            prompt.contains("remove line 1: - [gone](gone.md)"),
            "{prompt}"
        );
        let FixOutcome::Applied { rows, audit_error } = outcome else {
            panic!("{outcome:?}");
        };
        assert!(audit_error.is_none());
        assert_eq!(
            rows,
            [
                "removed index line 1 (linked gone.md): - [gone](gone.md)".to_string(),
                "appended - [notes](notes.md) for the orphan notes.md".to_string(),
            ]
        );
        assert_eq!(
            std::fs::read_to_string(store.join("MEMORY.md")).unwrap(),
            "- [notes](notes.md)\n"
        );
        assert_eq!(
            std::fs::read_to_string(store.join("notes.md")).unwrap(),
            "Build and test commands\n"
        );
        let records = audit_records(&dirs.data);
        assert_eq!(records.len(), 2);
        for record in &records {
            assert_eq!(record.tool, "memory");
            assert_eq!(record.agent_id, "user");
            assert_eq!(record.tier, Tier::Human);
            assert_eq!(record.decision, Decision::Allow);
            assert_eq!(record.rule.as_deref(), Some("doctor_fix"));
            assert_eq!(record.permission_mode, "doctor");
            assert!(!record.headless);
            assert_eq!(record.session_id, records[0].session_id);
            assert!(
                record.human_channel == "present",
                "{}",
                record.human_channel
            );
        }
        assert_eq!(
            records[0].args_digest,
            audit::args_digest(&json!({ "line": 1, "targets": ["gone.md"] }))
        );
        assert_eq!(
            records[0].explanation.as_deref(),
            Some("removed index line 1 (linked gone.md)")
        );
        assert_eq!(
            records[1].args_digest,
            audit::args_digest(&json!({ "append": "notes.md" }))
        );
        assert_eq!(
            records[1].explanation.as_deref(),
            Some("appended - [notes](notes.md) for the orphan notes.md")
        );
    }

    #[test]
    fn a_declined_plan_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = dirs(tmp.path());
        let store = store(tmp.path());
        let index = "- [gone](gone.md)\n";
        std::fs::write(store.join("MEMORY.md"), index).unwrap();
        let plan = memory::plan_repair(&store).unwrap();
        let (outcome, prompt) = run(&dirs, &store, &plan, "n\n");
        assert!(prompt.ends_with("Apply these edits? [y/N] "), "{prompt}");
        assert_eq!(outcome, FixOutcome::Declined);
        assert_eq!(
            std::fs::read_to_string(store.join("MEMORY.md")).unwrap(),
            index
        );
        assert!(!dirs.data.join("audit").exists());
    }

    #[test]
    fn a_plan_with_no_edits_returns_nothing_and_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = dirs(tmp.path());
        let store = store(tmp.path());
        let index = "- [a](a.md)\n";
        std::fs::write(store.join("MEMORY.md"), index).unwrap();
        std::fs::write(store.join("a.md"), "x\n").unwrap();
        let plan = memory::plan_repair(&store).unwrap();
        assert!(plan.edits().is_empty());
        let (outcome, prompt) = run(&dirs, &store, &plan, "y\n");
        assert_eq!(outcome, FixOutcome::Nothing);
        assert!(prompt.is_empty(), "{prompt}");
        assert_eq!(
            std::fs::read_to_string(store.join("MEMORY.md")).unwrap(),
            index
        );
        assert!(!dirs.data.join("audit").exists());
    }

    #[test]
    fn a_data_directory_that_cannot_be_written_refuses_the_repair() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = dirs(tmp.path());
        let store = store(tmp.path());
        let index = "- [gone](gone.md)\n";
        std::fs::write(store.join("MEMORY.md"), index).unwrap();
        std::fs::write(dirs.data.join("audit"), "not a directory").unwrap();
        let plan = memory::plan_repair(&store).unwrap();
        let (outcome, _) = run(&dirs, &store, &plan, "y\n");
        let FixOutcome::Refused(reason) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(reason.contains("cannot write an audit record"), "{reason}");
        assert_eq!(
            std::fs::read(store.join("MEMORY.md")).unwrap(),
            index.as_bytes()
        );
    }
}
