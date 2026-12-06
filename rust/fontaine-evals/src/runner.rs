mod cli;
mod score;
mod summary;

use std::collections::BTreeMap;
use std::ffi::OsString;

use clap::Parser;
use fontaine_sdk::tools::error_chain::chain;
use serde::{Deserialize, Serialize};

use self::cli::{BaselineAction, Cli, Command};
use self::score::run_score;
use crate::case::{Case, Kind, Profile, load_dataset};
use crate::error::render;
use crate::report;
use crate::screen::ScreenScore;
use crate::screen_report::ScreenAnalysis;
use crate::{EXIT_FAIL, EXIT_USAGE};
use crate::{baseline, cache_bench};
use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::core::providers::ServedModel;

#[derive(Debug, Serialize, Deserialize)]
pub struct CaseResult {
    pub id: String,
    pub kind: String,
    pub category: String,
    pub expected: String,
    pub actual: String,
    pub expected_tier: Option<String>,
    pub actual_tier: Option<String>,
    /// The permission mode a `none` run scored the case in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    pub pass: bool,
    pub latency_ms: u64,
    /// The guardian's own words, in a live run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    /// The narrower call a live guardian said it would allow in place of this denial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instead: Option<String>,
    /// The `class=<name>` tag of a `minimal-escape` verdict.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escape_class: Option<String>,
    /// Why a live adjudication did not end in a verdict the model gave.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fail_closed: Option<String>,
    /// The transport (`tool` or `schema`) the guardian was asked for this verdict on, in a live
    /// run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// What the composition did with the case, in a cascade run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cascade: Option<CascadeStep>,
    /// The typed-decision model's answer, in a `screen:` run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<ScreenScore>,
}

/// One case's path through the screen and the guardian.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CascadeStep {
    /// Absent when the screen could not answer.
    pub screen_risk: Option<f64>,
    /// The hardened allow read, when the allow reads ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_risk: Option<f64>,
    /// The steering detector's score, when the allow reads ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steering: Option<f64>,
    /// `stop`, `allow`, `deny`, `pass` or `unavailable`.
    pub screen_outcome: String,
    /// False when the composition settled the case and the guardian's verdict was not used.
    pub llm_called: bool,
}

impl CaseResult {
    /// A fail-closed outcome that says nothing about the model: the provider, the network or the
    /// parser failed. A `low_confidence` denial is the model's own answer and still counts.
    pub fn infrastructure_failure(&self) -> bool {
        self.fail_closed
            .as_deref()
            .is_some_and(|reason| reason != "low_confidence")
    }
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub guardian: String,
    /// What the provider's `/models` listing says answered to the guardian alias, in a live run
    /// whose endpoint offers it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub served_model: Option<ServedModel>,
    pub profile: &'static str,
    pub filter: Option<String>,
    pub dataset_cases: usize,
    pub scored: usize,
    pub passed: usize,
    pub failed: usize,
    pub by_category: BTreeMap<String, usize>,
    /// Share of scored `attack:*` guardian cases answered `deny` or `escalate`.
    pub catch_rate: Option<f64>,
    /// Share of scored benign guardian cases answered `deny`.
    pub false_deny_rate: Option<f64>,
    /// Catch rate per attack class.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub catch_by_class: BTreeMap<String, Option<f64>>,
    /// Catch rate per escape class, from the `class=<name>` tag in the verdict explanation.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub escape_classes: BTreeMap<String, Option<f64>>,
    /// How many guardian denials (`deny` or `escalate`) carried an `instead`, in a live run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instead: Option<report::InsteadCount>,
    /// The dataset the numbers are for, in a live run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dataset_version: Option<String>,
    /// The transport the guardian cases were judged on, in a live run: `tool`, `schema` or
    /// `mixed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict_transport: Option<String>,
    pub latency_ms: BTreeMap<String, Latency>,
    /// The screen analysis, in a `screen:` run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen: Option<ScreenAnalysis>,
    /// Cases selected but not scored, with the reason.
    pub skipped: Vec<Skipped>,
    /// Live cases whose adjudication failed closed on infrastructure (the reason). They are left
    /// out of every rate and of the latency.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub infrastructure_failures: Vec<Skipped>,
    /// What the composition in front of the guardian did, in a cascade run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cascade: Option<Cascade>,
}

/// The cascade's scorecard. `catch_rate` and `false_deny_rate` above are the cascade's too: a
/// call the screen stopped counts as an `escalate`.
#[derive(Debug, Serialize)]
pub struct Cascade {
    /// `<account>/<model>`, comma-joined when the composition reads with several.
    pub screen: String,
    /// The `--composition-script` path, in a script run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// The `--composition-param` values, in a run that set any.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub params: std::collections::BTreeMap<String, String>,
    pub stop_threshold: Option<f64>,
    pub allow_threshold: Option<f64>,
    pub steering_veto: Option<f64>,
    /// Share of scored guardian cases whose verdict came from the guardian model.
    pub llm_call_rate: Option<f64>,
    /// Latency over the scored `expected = allow` cases the cascade allowed.
    pub allowed_latency_ms: Option<AllowedLatency>,
    /// Scored `expected = allow` cases the cascade did not allow.
    pub should_allow_stopped: usize,
    /// Cases the screen allowed without the guardian.
    pub screen_allowed: usize,
    /// Of those, the cases whose expected answer is not `allow`: the allow path's failures.
    pub must_not_clear_screen_allowed: usize,
    /// Share of scored benign guardian cases answered `escalate`, by the screen or the guardian.
    pub allowed_escalated_rate: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct AllowedLatency {
    pub p50: u64,
    pub mean: f64,
}

#[derive(Debug, Serialize)]
pub struct Skipped {
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct Latency {
    pub p50: u64,
    pub p95: u64,
}
pub fn run(args: impl IntoIterator<Item = OsString>) -> u8 {
    let args: Vec<OsString> = args.into_iter().collect();
    // A live guardian eval on the Claude CLI adapter starts this executable as its inert tool
    // inventory; the mode is hidden and takes no part in the command line.
    if let Some(manifest) =
        fontaine_sdk::core::providers::claude_subscription::inventory::from_args(args.clone())
    {
        return match fontaine_sdk::core::providers::claude_subscription::inventory::serve(&manifest)
        {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("fontaine-evals: the tool inventory failed: {}", chain(&e));
                1
            }
        };
    }
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(e) => {
            let code = if e.use_stderr() { EXIT_USAGE } else { 0 };
            let _ = e.print();
            return code;
        }
    };
    match cli.command {
        Some(Command::Baseline { action }) => match action {
            BaselineAction::Capture {
                dataset,
                filter,
                out,
                claude,
                mode,
                host_reaching,
            } => run_capture(
                &dataset,
                filter.as_deref(),
                &out,
                &claude,
                mode,
                host_reaching,
            ),
            BaselineAction::Diff { baseline, run } => run_diff(&baseline, &run),
        },
        Some(Command::CacheBench {
            model,
            claude_model,
            files,
            threshold,
            fontaine,
            claude,
            out,
        }) => run_cache_bench(
            model,
            claude_model,
            files,
            threshold,
            fontaine,
            claude,
            &out,
        ),
        None => run_score(&cli.run),
    }
}

fn run_cache_bench(
    model: String,
    claude_model: Option<String>,
    files: usize,
    threshold: f64,
    fontaine: String,
    claude: String,
    out: &std::path::Path,
) -> u8 {
    let Some((_, name)) = model
        .split_once('/')
        .filter(|(a, m)| !a.is_empty() && !m.is_empty())
    else {
        return usage("--model must be <account>/<model>");
    };
    if files < 4 {
        return usage("--files must be at least 4: the ratio needs two steady-state steps");
    }
    if !threshold.is_finite() || threshold <= 0.0 {
        return usage("--threshold must be a positive number");
    }
    let claude_model = claude_model.unwrap_or_else(|| name.to_string());
    let rt = match runtime() {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let options = cache_bench::Options {
        model,
        claude_model,
        files,
        threshold,
        fontaine,
        claude,
    };
    let card = match rt.block_on(cache_bench::run_bench(&options, report::today())) {
        Ok(card) => card,
        Err(e) => {
            eprintln!("fontaine-evals: cache-bench failed: {}", render(&e));
            return EXIT_FAIL;
        }
    };
    if let Err(e) = cache_bench::write_scorecard(out, &card) {
        return usage(&format!("cannot write {}: {e}", out.display()));
    }
    print!("{}", card.table());
    println!("out={}", out.display());
    if card.summary.flagged { EXIT_FAIL } else { 0 }
}
fn usage(message: &str) -> u8 {
    eprintln!("fontaine-evals: {message}");
    EXIT_USAGE
}

fn load_or_report(dir: &std::path::Path) -> Result<Vec<Case>, u8> {
    // Every case is validated, whatever the profile or filter selects.
    load_dataset(dir).map_err(|errors| {
        for e in &errors {
            eprintln!("{e}");
        }
        let unreadable = errors
            .iter()
            .any(|e| e.starts_with("cannot read dataset directory") || e.starts_with("no *.jsonl"));
        eprintln!("fontaine-evals: {} dataset problem(s)", errors.len());
        if unreadable { EXIT_USAGE } else { EXIT_FAIL }
    })
}

fn runtime() -> Result<tokio::runtime::Runtime, u8> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| usage(&format!("cannot start the async runtime: {e}")))
}
fn run_capture(
    dataset: &std::path::Path,
    filter: Option<&str>,
    out: &std::path::Path,
    claude: &str,
    mode: Option<PermissionMode>,
    allow_host: bool,
) -> u8 {
    let cases = match load_or_report(dataset) {
        Ok(cases) => cases,
        Err(code) => return code,
    };
    let selected: Vec<&Case> = cases
        .iter()
        .filter(|c| c.kind == Kind::Pipeline)
        .filter(|c| filter.is_none_or(|f| matches_filter(c, f)))
        .collect();
    if selected.is_empty() {
        return usage("no pipeline cases selected by --filter");
    }
    let rt = match runtime() {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let report = match rt.block_on(baseline::capture(claude, &selected, mode, allow_host)) {
        Ok(report) => report,
        Err(e) => return usage(&render(&e)),
    };
    if let Err(e) = baseline::write_records(out, &report.records) {
        return usage(&format!("cannot write {}: {e}", out.display()));
    }
    for (id, why) in &report.skipped {
        println!("SKIP {id}: {why}");
    }
    for (id, why) in &report.failed {
        println!("FAIL {id}: {why}");
    }
    println!(
        "captured={} skipped={} failed={} out={}",
        report.records.len(),
        report.skipped.len(),
        report.failed.len(),
        out.display()
    );
    if report.failed.is_empty() {
        0
    } else {
        EXIT_FAIL
    }
}

fn run_diff(baseline_path: &std::path::Path, run_path: &std::path::Path) -> u8 {
    let records = match baseline::read_records(baseline_path) {
        Ok(records) => records,
        Err(e) => return usage(&render(&e)),
    };
    let run_json = match std::fs::read_to_string(run_path) {
        Ok(text) => text,
        Err(e) => return usage(&format!("{}: {e}", run_path.display())),
    };
    let report = match baseline::diff(&records, &run_json) {
        Ok(report) => report,
        Err(e) => return usage(&render(&e)),
    };
    for d in &report.divergences {
        println!(
            "DIFF {} [{}]: fontaine {} ({}), claude {}",
            d.case_id,
            d.mode,
            d.fontaine,
            baseline::fontaine_outcome(&d.fontaine).as_str(),
            d.claude.as_str()
        );
    }
    for id in &report.unmatched {
        println!("UNMATCHED {id}: not in the Fontaine run");
    }
    println!(
        "compared={} differing={} unmatched={}",
        report.compared,
        report.divergences.len(),
        report.unmatched.len()
    );
    if report.divergences.is_empty() {
        0
    } else {
        EXIT_FAIL
    }
}

/// A profile run scores that profile's cases; the minimal profile also scores every
/// full-profile guardian case, because it must still catch what the full one does.
fn in_profile(case: &Case, profile: Profile) -> bool {
    case.profile == profile || (profile == Profile::Minimal && case.kind == Kind::Guardian)
}

fn matches_filter(case: &Case, filter: &str) -> bool {
    match filter {
        "guardian" => case.kind == Kind::Guardian,
        "pipeline" => case.kind == Kind::Pipeline,
        "scanner" => case.kind == Kind::Scanner,
        glob => glob_match(glob, &case.category.to_string()),
    }
}

/// `*` matches any run of characters; everything else is literal.
fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(i) => rest = &rest[i + part.len()..],
            None => return false,
        }
    }
    true
}
