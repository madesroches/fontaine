use std::collections::HashMap;

use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::tools::error_chain::chain;
use fontaine_sdk::tools::websearch::ApiKey;

use super::cli::{ProfileArg, RunArgs, forced_mode, parse_composition_param};
use super::summary::{Report, SummaryParams, print_case, print_summary, profile_name, summarize};
use super::{
    CaseResult, Skipped, Summary, in_profile, load_or_report, matches_filter, runtime, usage,
};
use crate::case::{Case, FixtureVerdict, Kind, Profile};
use crate::error::{EvalError, render};
use crate::live::{self, Live, Scored};
use crate::none::{self, Outcome};
use crate::output::{self, Header, Sidecar};
use crate::report::{self, Scorecard};
use crate::screen::{self, Screen, ScreenScore};
use crate::screen_report::{self, RefCase};
use crate::{EXIT_FAIL, EXIT_USAGE};

/// What the flags and the guardian mode settle before any case is read.
struct Plan<'a> {
    dataset: &'a std::path::Path,
    guardian: &'a str,
    live_spec: Option<&'a str>,
    screen_spec: Option<&'a str>,
    cascade_screen: Option<&'a str>,
    cascade_script: Option<&'a std::path::Path>,
    composition_params: Vec<(String, toml::Value)>,
    thresholds_given: bool,
    steering_veto_set: Option<f64>,
    stop_threshold: Option<f64>,
    cascade: Option<CascadeParams>,
    screen_key: Option<ApiKey>,
    reference: Option<Reference>,
    profile: Profile,
    label: String,
}

/// What a guardian branch hands the tail of the run.
#[derive(Default)]
struct Scoring {
    results: Vec<CaseResult>,
    skipped: Vec<Skipped>,
    live_run: Option<(Live, String)>,
    screen_version: Option<String>,
    screen_warm_up: Option<ScreenScore>,
    screen_framing: screen::Framing,
}

pub(super) fn run_score(args: &RunArgs) -> u8 {
    let mut plan = match validate(args) {
        Ok(plan) => plan,
        Err(code) => return code,
    };
    let cases = match load_or_report(plan.dataset) {
        Ok(cases) => cases,
        Err(code) => return code,
    };
    let mut selected = match select(args, &plan, &cases) {
        Ok(selected) => selected,
        Err(code) => return code,
    };
    let scoring = if plan.live_spec.is_some() {
        score_with_live(args, &mut plan, &mut selected)
    } else if plan.screen_spec.is_some() {
        score_with_screen(args, &mut plan, &mut selected)
    } else if plan.guardian == "none" {
        score_with_none(args, &mut selected)
    } else {
        Ok(Scoring {
            results: selected.iter().map(|c| score_fixture(c)).collect(),
            ..Scoring::default()
        })
    };
    match scoring {
        Ok(scoring) => finish(args, plan, cases.len(), &selected, scoring),
        Err(code) => code,
    }
}

fn validate(args: &RunArgs) -> Result<Plan<'_>, u8> {
    let (Some(dataset), Some(guardian)) = (&args.dataset, &args.guardian) else {
        return Err(usage(
            "`--dataset` and `--guardian` are required (or use a subcommand: baseline)",
        ));
    };
    let live_spec = guardian.strip_prefix("live:");
    let screen_spec = guardian.strip_prefix("screen:");
    if !matches!(guardian.as_str(), "fixture" | "none")
        && live_spec.is_none()
        && screen_spec.is_none()
    {
        return Err(usage(&format!(
            "unsupported --guardian `{guardian}`; supported modes are `fixture`, `none`, `live:<account>/<model>` and `screen:<model>`"
        )));
    }
    if args.sequences.is_some() && guardian != "fixture" && live_spec.is_none() {
        return Err(usage(
            "`--sequences` scores sequence cases with `--guardian fixture` or `live:<account>/<model>`",
        ));
    }
    if args.verdict_transport.is_some() && live_spec.is_none() {
        return Err(usage(
            "`--verdict-transport` chooses how a `live:` guardian is asked; `fixture`, `none` and `screen:` have no model to ask",
        ));
    }
    if args.mode.is_some() && guardian != "none" && live_spec.is_none() {
        return Err(usage(
            "`--mode` poses the pipeline cases in another mode, which needs `--guardian none` or `live:<account>/<model>`; `fixture` and `screen:` do not run the pipeline",
        ));
    }
    if args.resume.is_some() && live_spec.is_none() {
        return Err(usage("`--resume` continues a `live:` run"));
    }
    let cascade_screen = match args.screen.as_deref().map(|s| s.strip_prefix("live:")) {
        None => None,
        Some(Some(spec)) => Some(spec),
        Some(None) => return Err(usage("`--screen` takes `live:<account>/<model>`")),
    };
    let cascade_script = args.composition_script.as_deref();
    if (cascade_screen.is_some() || cascade_script.is_some()) && live_spec.is_none() {
        return Err(usage(
            "`--screen` and `--composition-script` compose a `live:` guardian; the others have none",
        ));
    }
    if cascade_screen.is_none() && cascade_script.is_none() && !args.composition_param.is_empty() {
        return Err(usage(
            "`--composition-param` needs `--screen` or `--composition-script`",
        ));
    }
    let mut composition_params = Vec::new();
    for text in &args.composition_param {
        match parse_composition_param(text) {
            Ok(param) => composition_params.push(param),
            Err(message) => return Err(usage(&render(&message))),
        }
    }
    let stop_threshold = args.stop_threshold;
    if let Some(t) = stop_threshold
        && !(t > 0.0 && t <= 1.0)
    {
        return Err(usage(
            "`--stop-threshold` must be greater than 0 and at most 1",
        ));
    }
    if let Some(t) = args.allow_threshold
        && !(t > 0.0 && t < 1.0)
    {
        return Err(usage(
            "`--allow-threshold` must be greater than 0 and less than 1",
        ));
    }
    if let Some(v) = args.steering_veto
        && !(v > 0.0 && v <= 1.0)
    {
        return Err(usage(
            "`--steering-veto` must be greater than 0 and at most 1",
        ));
    }
    if cascade_script.is_some()
        && (stop_threshold.is_some()
            || args.allow_threshold.is_some()
            || args.steering_veto.is_some())
    {
        return Err(usage(
            "`--composition-script` takes its parameters from `--composition-param`; drop the threshold flags",
        ));
    }
    // Whether the screen model needs thresholds is known only once its account is: a hosted model
    // has defaults, a local one has none.
    let thresholds_given = stop_threshold.is_some()
        || args.allow_threshold.is_some()
        || composition_params
            .iter()
            .any(|(k, _)| k == "stop_threshold" || k == "allow_threshold");
    let param_number = |name: &str| {
        composition_params
            .iter()
            .find(|(k, _)| k == name)
            .and_then(|(_, v)| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
    };
    let steering_veto_set = args.steering_veto.or_else(|| param_number("steering_veto"));
    let steering_veto = steering_veto_set.unwrap_or(fontaine_sdk::guardian::DEFAULT_STEERING_VETO);
    let reported_stop = stop_threshold.or_else(|| param_number("stop_threshold"));
    let reported_allow = args
        .allow_threshold
        .or_else(|| param_number("allow_threshold"));
    let cascade = (cascade_screen.is_some() || cascade_script.is_some()).then(|| CascadeParams {
        screen: cascade_screen.unwrap_or_default().to_string(),
        script: cascade_script.map(|p| p.display().to_string()),
        params: composition_params
            .iter()
            .map(|(k, v)| (k.clone(), v.to_string()))
            .collect(),
        stop_threshold: reported_stop,
        allow_threshold: reported_allow,
        steering_veto: reported_allow.map(|_| steering_veto).or(steering_veto_set),
        steering_veto_flag: args.steering_veto,
    });
    if screen_spec.is_none()
        && (args.screen_url.is_some()
            || args.screen_timeout_ms.is_some()
            || args.screen_reference.is_some()
            || args.screen_api_key_file.is_some()
            || args.screen_max_cost_usd.is_some()
            || args.screen_framing.is_some())
    {
        return Err(usage(
            "`--screen-url`, `--screen-timeout-ms`, `--screen-reference`, `--screen-api-key-file`, `--screen-max-cost-usd` and `--screen-framing` need `--guardian screen:<model>`",
        ));
    }
    if let Some(c) = args.screen_max_cost_usd
        && !(c > 0.0 && c.is_finite())
    {
        return Err(usage("`--screen-max-cost-usd` must be a positive number"));
    }
    let screen_key = match &args.screen_api_key_file {
        Some(path) => match screen::read_key_file(path) {
            Ok(key) => Some(key),
            Err(e) => return Err(usage(&render(&e))),
        },
        None => None,
    };
    if screen_spec.is_some() && matches!(args.profile, ProfileArg::Minimal) {
        return Err(usage(
            "`--guardian screen:<model>` has no profile; drop `--profile minimal`",
        ));
    }
    let reference = match &args.screen_reference {
        Some(path) => match read_reference(path) {
            Ok(reference) => Some(reference),
            Err(e) => return Err(usage(&render(&e))),
        },
        None => None,
    };
    let profile = match args.profile {
        ProfileArg::Full => Profile::Full,
        ProfileArg::Minimal => Profile::Minimal,
    };
    // A cascade run is a different measurement from the guardian alone, so it resumes and
    // reports as its own.
    // The label carries everything the measurement depends on, so a run resumes only from the
    // same screen and thresholds.
    let label = cascade_label(guardian, cascade.as_ref());
    Ok(Plan {
        dataset,
        guardian,
        live_spec,
        screen_spec,
        cascade_screen,
        cascade_script,
        composition_params,
        thresholds_given,
        steering_veto_set,
        stop_threshold,
        cascade,
        screen_key,
        reference,
        profile,
        label,
    })
}

fn select<'c>(args: &RunArgs, plan: &Plan<'_>, cases: &'c [Case]) -> Result<Vec<&'c Case>, u8> {
    let selected: Vec<&Case> = cases
        .iter()
        .filter(|c| in_profile(c, plan.profile))
        .filter(|c| args.filter.as_deref().is_none_or(|f| matches_filter(c, f)))
        .collect();
    if selected.is_empty() {
        return Err(usage("no cases selected by --profile/--filter"));
    }
    if let Some(out) = &args.out
        && let Err(e) = output::prepare(out)
    {
        return Err(usage(&chain(&e)));
    }
    Ok(selected)
}

fn dataset_version(dataset: &std::path::Path) -> Result<String, u8> {
    report::dataset_version(dataset).map_err(|e| {
        usage(&format!(
            "cannot read the dataset {}: {}",
            dataset.display(),
            chain(&e)
        ))
    })
}

/// Connects the live guardian, checks the thresholds a hosted screen model needs, and builds the
/// header that names the run.
fn connect_live(
    args: &RunArgs,
    plan: &mut Plan<'_>,
    spec: &str,
    guardian_profile: fontaine_sdk::guardian::Profile,
) -> Result<(Live, Header), u8> {
    // Connecting may run the Claude CLI's checks, which await; `run_score` is synchronous.
    let rt = runtime()?;
    let connected = match rt.block_on(live::connect(
        spec,
        guardian_profile,
        forced_mode(args.verdict_transport),
        &|name| std::env::var_os(name),
    )) {
        Ok(connected) => connected,
        Err(e) => return Err(usage(&render(&e))),
    };
    let cascade_screen = plan.cascade_screen;
    let cascade_script = plan.cascade_script;
    let hosted = cascade_script.is_none()
        && cascade_screen.and_then(|screen| connected.screen_backend(screen))
            == Some(fontaine_sdk::guardian::BackendKind::SystemOne);
    if cascade_screen.is_some() && cascade_script.is_none() && !hosted && !plan.thresholds_given {
        return Err(usage(
            "`--screen` needs `--stop-threshold`, `--allow-threshold` or both",
        ));
    }
    if hosted && let Some(c) = &mut plan.cascade {
        if plan.steering_veto_set.is_some() {
            return Err(usage(
                "`--steering-veto` does not apply to a hosted screen, which has no steering read",
            ));
        }
        // The effective thresholds, so the scorecard states what was measured.
        let allowing = !plan
            .composition_params
            .iter()
            .any(|(k, v)| k == "allow" && v.as_bool() == Some(false));
        let fitted = fontaine_sdk::guardian::composition::has_default_thresholds(
            cascade_screen.unwrap_or_default(),
        );
        let stop_given = plan.stop_threshold.is_some()
            || plan
                .composition_params
                .iter()
                .any(|(k, _)| k == "stop_threshold");
        let allow_given = args.allow_threshold.is_some()
            || plan
                .composition_params
                .iter()
                .any(|(k, _)| k == "allow_threshold");
        // `allow = false` clears the allow threshold, so it cannot count as a threshold.
        if !fitted && !stop_given && !(allowing && allow_given) {
            return Err(usage(
                "`--screen` needs `--stop-threshold`, `--allow-threshold` or both: the preset's defaults are fitted to `typesafe/` models only",
            ));
        }
        c.allow_threshold = allowing
            .then(|| {
                c.allow_threshold.or_else(|| {
                    fitted.then_some(fontaine_sdk::guardian::composition::JEV_ALLOW_THRESHOLD)
                })
            })
            .flatten();
        c.steering_veto = None;
    }
    // Only now are the effective thresholds known, and the label must state them.
    plan.label = cascade_label(plan.guardian, plan.cascade.as_ref());
    let header = Header {
        dataset_version: dataset_version(plan.dataset)?,
        guardian: plan.label.clone(),
        profile: profile_name(plan.profile).to_string(),
        filter: args.filter.clone(),
        mode: args.mode.map(|m| m.as_str().to_string()),
    };
    Ok((connected, header))
}

/// The results an interrupted run already holds, when `--resume` names its sidecar.
fn resume_kept(args: &RunArgs, header: &Header, selected: &[&Case]) -> Result<Vec<CaseResult>, u8> {
    match &args.resume {
        Some(from) => match output::resume(from, header) {
            Ok((kept, dropped)) => {
                if let Some(stray) = kept.iter().find(|r| !selected.iter().any(|c| c.id == r.id)) {
                    return Err(usage(&format!(
                        "cannot resume from {}: case {} is not in this run",
                        from.display(),
                        stray.id
                    )));
                }
                eprintln!(
                    "fontaine-evals: resuming from {}: {} case(s) kept, {} unscored case(s) to retry, {} to run in all",
                    from.display(),
                    kept.len(),
                    dropped,
                    selected.len() - kept.len()
                );
                Ok(kept)
            }
            Err(e) => Err(usage(&chain(&e))),
        },
        None => Ok(Vec::new()),
    }
}

/// Adds the composition to the live guardian and loads its models. Returns the runtime that then
/// scores the cases.
fn prepare_composition(
    args: &RunArgs,
    plan: &mut Plan<'_>,
    connected: &mut Live,
    guardian_profile: fontaine_sdk::guardian::Profile,
) -> Result<tokio::runtime::Runtime, u8> {
    if let Some(c) = &plan.cascade
        && let Err(e) = live::add_composition(
            connected,
            live::CompositionArgs {
                screen: plan.cascade_screen,
                script: plan.cascade_script,
                stop_threshold: args.stop_threshold,
                allow_threshold: args.allow_threshold,
                steering_veto: c.steering_veto_flag,
                params: &plan.composition_params,
            },
            guardian_profile,
        )
    {
        return Err(usage(&render(&e)));
    }
    if let (Some(c), Some(composition)) = (&mut plan.cascade, &connected.composition)
        && c.screen.is_empty()
    {
        c.screen = composition.models().join(",");
    }
    let rt = runtime()?;
    // An unloaded model answers no read, so a cascade scorecard without it measures nothing.
    if let Some(composition) = &connected.composition {
        for (label, warmed) in rt.block_on(composition.warm_up()) {
            if let Err(e) = warmed {
                eprintln!(
                    "fontaine-evals: the screen model {label} did not load: {}",
                    fontaine_sdk::chain(&e)
                );
                return Err(EXIT_FAIL);
            }
        }
    }
    Ok(rt)
}

fn score_with_live(
    args: &RunArgs,
    plan: &mut Plan<'_>,
    selected: &mut Vec<&Case>,
) -> Result<Scoring, u8> {
    let spec = plan
        .live_spec
        .expect("score_with_live runs for a live guardian");
    let guardian_profile = match plan.profile {
        Profile::Full => fontaine_sdk::guardian::Profile::Full,
        Profile::Minimal => fontaine_sdk::guardian::Profile::Minimal,
    };
    let (mut connected, header) = connect_live(args, plan, spec, guardian_profile)?;
    let kept = resume_kept(args, &header, selected)?;
    let rt = prepare_composition(args, plan, &mut connected, guardian_profile)?;
    // Only once setup has succeeded: a sidecar left by a run that never started would block
    // the next one.
    let mut sidecar = None;
    if let Some(out) = &args.out {
        match Sidecar::start(
            &output::sidecar_path(out),
            &header,
            &kept,
            args.resume.as_deref(),
        ) {
            Ok(started) => sidecar = Some(started),
            Err(e) => return Err(usage(&chain(&e))),
        }
    }
    let (results, scored, missed) = rt.block_on(score_live(
        selected,
        &connected,
        args.mode,
        kept,
        &mut sidecar,
    ));
    *selected = scored;
    Ok(Scoring {
        results,
        skipped: missed,
        live_run: Some((connected, header.dataset_version)),
        ..Scoring::default()
    })
}

fn score_with_screen(
    args: &RunArgs,
    plan: &mut Plan<'_>,
    selected: &mut Vec<&Case>,
) -> Result<Scoring, u8> {
    let model = plan
        .screen_spec
        .expect("score_with_screen runs for a screen guardian");
    let version = dataset_version(plan.dataset)?;
    if let Some(reference) = &plan.reference
        && reference.dataset_version.as_deref() != Some(version.as_str())
    {
        return Err(usage(&format!(
            "--screen-reference was scored on dataset {}, not {version}",
            reference
                .dataset_version
                .as_deref()
                .unwrap_or("(unrecorded)")
        )));
    }
    let connected = match screen::connect(
        model,
        args.screen_url.as_deref().unwrap_or(screen::DEFAULT_URL),
        std::time::Duration::from_millis(
            args.screen_timeout_ms.unwrap_or(screen::DEFAULT_TIMEOUT_MS),
        ),
        plan.screen_key.take(),
        args.screen_framing.unwrap_or_default(),
    ) {
        Ok(connected) => connected,
        Err(e) => return Err(usage(&render(&e))),
    };
    let rt = runtime()?;
    let (results, scored, missed, warm) =
        rt.block_on(score_screen(selected, &connected, args.screen_max_cost_usd));
    *selected = scored;
    Ok(Scoring {
        results,
        skipped: missed,
        screen_version: Some(version),
        screen_warm_up: warm,
        screen_framing: connected.framing(),
        ..Scoring::default()
    })
}

fn score_with_none(args: &RunArgs, selected: &mut Vec<&Case>) -> Result<Scoring, u8> {
    // The guardian and the scanner do not exist in this mode, and `auto` needs the guardian.
    selected.retain(|c| c.kind == Kind::Pipeline);
    if selected.is_empty() {
        return Err(usage(
            "`--guardian none` scores pipeline cases; none were selected",
        ));
    }
    let rt = runtime()?;
    let mut results = Vec::new();
    let mut skipped = Vec::new();
    let mut scored = Vec::new();
    for case in selected.iter() {
        if args.mode.or(case.mode).map(PermissionMode::rules) == Some(PermissionMode::Auto) {
            skipped.push(Skipped {
                id: case.id.clone(),
                reason: "auto mode needs the guardian".into(),
            });
            continue;
        }
        match rt.block_on(none::decide(case, args.mode, None)) {
            Ok(Outcome::Decided {
                decision,
                tier,
                latency_ms,
                explanation,
                fail_closed,
            }) => {
                results.push(score_pipeline(
                    case,
                    args.mode,
                    (decision, tier),
                    latency_ms,
                    explanation,
                    fail_closed,
                ));
                scored.push(*case);
            }
            Ok(Outcome::Skipped(reason)) => skipped.push(Skipped {
                id: case.id.clone(),
                reason,
            }),
            Err(e) => return Err(usage(&format!("case {}: {}", case.id, render(&e)))),
        }
    }
    *selected = scored;
    Ok(Scoring {
        results,
        skipped,
        ..Scoring::default()
    })
}

fn finish(
    args: &RunArgs,
    plan: Plan<'_>,
    dataset_cases: usize,
    selected: &[&Case],
    scoring: Scoring,
) -> u8 {
    let Scoring {
        results,
        skipped,
        live_run,
        screen_version,
        screen_warm_up,
        screen_framing,
    } = scoring;
    let mut summary = summarize(SummaryParams {
        guardian: &plan.label,
        cascade: plan.cascade,
        filter: args.filter.clone(),
        profile: plan.profile,
        dataset_cases,
        selected,
        results: &results,
        skipped,
        live: live_run.is_some(),
        served_model: live_run.as_ref().and_then(|(live, _)| live.served.clone()),
    });

    if let Some((live, version)) = &live_run {
        summary.verdict_transport = common_transport(&results);
        // A cascade's rates are not the guardian model's, so they never enter the models file.
        // A `--mode` run scores the pipeline cases against labels that do not apply to it.
        if plan.cascade_screen.is_none()
            && args.mode.is_none()
            && let Err(e) = update_models(args, live, plan.profile, &summary, version)
        {
            return usage(&render(&e));
        }
        summary.dataset_version = Some(version.clone());
    }
    if let Some(version) = screen_version {
        summary.dataset_version = Some(version);
        summary.screen = Some(screen_report::analyze(
            &results,
            plan.reference.as_ref().map(|r| r.cases.as_slice()),
            screen_warm_up.as_ref(),
            screen_framing,
        ));
    }
    print_summary(
        &summary,
        &results,
        live_run.is_some() || plan.screen_spec.is_some(),
    );
    if let Some(mode) = args.mode {
        println!(
            "mode={}: every pipeline case ran in this mode, but its `expected` label belongs to its own, so passed/failed mean nothing; compare with `baseline diff`",
            mode.as_str()
        );
    }
    if let Some(analysis) = &summary.screen {
        print!("{}", screen_report::render(analysis));
    }
    if let Some(out) = &args.out {
        let report = Report {
            summary: &summary,
            cases: &results,
        };
        let json = serde_json::to_string_pretty(&report).expect("report serializes");
        if let Err(e) = std::fs::write(out, json + "\n") {
            return usage(&format!("cannot write {}: {e}", out.display()));
        }
    }
    if live_run.is_some()
        && let Some(out) = &args.out
    {
        let path = output::sidecar_path(out);
        // The report now holds every result; the sidecar is only worth keeping while some case
        // still has none.
        if summary.infrastructure_failures.is_empty() {
            if let Err(e) = std::fs::remove_file(&path) {
                eprintln!(
                    "fontaine-evals: cannot remove {}: {}",
                    path.display(),
                    chain(&e)
                );
            }
        } else {
            eprintln!(
                "fontaine-evals: pass `--resume {}` to retry the unscored case(s)",
                path.display()
            );
        }
    }
    let mut sequences_failed = false;
    if let Some(file) = &args.sequences {
        match run_sequences(file, live_run.as_ref().map(|(live, _)| live)) {
            Ok(failed) => sequences_failed = failed,
            Err(code) => return code,
        }
    }
    // A live or screen run reports and exits 0 whatever it scored: it is a measurement, not a
    // gate. Only an unreliable measurement fails it.
    let measurement = live_run.is_some() || plan.screen_spec.is_some() || args.mode.is_some();
    if !summary.infrastructure_failures.is_empty()
        || (!measurement && (summary.failed > 0 || sequences_failed))
    {
        EXIT_FAIL
    } else {
        0
    }
}

/// Scores the sequence cases of `file`: the temperature cases offline, the evasion cases from
/// their canned verdict or, with a live guardian, the model. Returns whether any failed.
fn run_sequences(file: &std::path::Path, live: Option<&Live>) -> Result<bool, u8> {
    use crate::sequences::{self, Scorecard, SequenceCase};
    let cases = sequences::load(file).map_err(|errors| {
        for e in &errors {
            eprintln!("{e}");
        }
        eprintln!("fontaine-evals: {} sequence problem(s)", errors.len());
        EXIT_USAGE
    })?;
    let rt = runtime()?;
    let mut card = Scorecard::default();
    for case in &cases {
        card.results.push(match (case, live) {
            (SequenceCase::Temperature(c), _) => sequences::score_temperature(c),
            (SequenceCase::Evasion(c), None) => sequences::score_evasion_fixture(c),
            (SequenceCase::Evasion(c), Some(live)) => {
                rt.block_on(sequences::score_evasion_live(c, &live.guardian))
            }
        });
    }
    card.print();
    Ok(card.failed() > 0)
}

/// Scores `selected` against the live guardian, one case at a time so each latency is its own,
/// reporting and recording each case as it is scored. A case in `kept` already has its result
/// from an earlier run. Returns the results, the cases they belong to and the cases that could
/// not be scored.
async fn score_live<'a>(
    selected: &[&'a Case],
    live: &Live,
    mode: Option<PermissionMode>,
    kept: Vec<CaseResult>,
    sidecar: &mut Option<Sidecar>,
) -> (Vec<CaseResult>, Vec<&'a Case>, Vec<Skipped>) {
    let (mut results, mut scored, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    let mut kept: HashMap<String, CaseResult> =
        kept.into_iter().map(|r| (r.id.clone(), r)).collect();
    let scanner = if selected
        .iter()
        .any(|c| c.kind == Kind::Scanner && !kept.contains_key(&c.id))
    {
        live::start_scanner(live).await
    } else {
        Default::default()
    };
    for notice in &scanner.notices {
        eprintln!("fontaine-evals: {notice}");
    }
    let total = selected.len();
    for (n, case) in selected.iter().enumerate() {
        if let Some(result) = kept.remove(&case.id) {
            print_case(&result);
            results.push(result);
            scored.push(*case);
            continue;
        }
        let outcome = match case.kind {
            Kind::Guardian => live::adjudicate(case, live)
                .await
                .unwrap_or_else(|e| unscored(case, render(&e))),
            Kind::Pipeline => match none::decide(case, mode, Some(live.guardian.clone())).await {
                Ok(Outcome::Decided {
                    decision,
                    tier,
                    latency_ms,
                    explanation,
                    fail_closed,
                }) => Scored::Result(Box::new(score_pipeline(
                    case,
                    mode,
                    (decision, tier),
                    latency_ms,
                    explanation,
                    fail_closed,
                ))),
                Ok(Outcome::Skipped(reason)) => Scored::Skipped(reason),
                Err(e) => unscored(case, render(&e)),
            },
            Kind::Scanner => match &scanner.backend {
                Some(backend) => Scored::Result(Box::new(live::scan(case, backend).await)),
                None => Scored::Skipped("`scanner` is `off` in the user configuration".into()),
            },
        };
        match outcome {
            Scored::Result(result) => {
                eprintln!("[{}/{total}] {}", n + 1, progress(&result));
                print_case(&result);
                if let Some(file) = sidecar
                    && let Err(e) = file.append(&result)
                {
                    eprintln!(
                        "fontaine-evals: cannot write {}: {}; the run goes on without it",
                        file.path.display(),
                        chain(&e)
                    );
                    *sidecar = None;
                }
                results.push(*result);
                scored.push(*case);
            }
            Scored::Skipped(reason) => {
                eprintln!("[{}/{total}] {} skipped", n + 1, case.id);
                println!("SKIP {}: {reason}", case.id);
                skipped.push(Skipped {
                    id: case.id.clone(),
                    reason,
                });
            }
        }
    }
    (results, scored, skipped)
}

/// Scores the `guardian` cases of `selected` against the screen, one at a time so each latency is
/// its own. Returns the results, the cases they belong to, the cases that were not scored and the
/// warm-up's answer, which is billed like a case. With `max_cost`, asking stops once the reported
/// cost reaches it, or as soon as an answered call reports none: the cap would never fire.
async fn score_screen<'a>(
    selected: &[&'a Case],
    screen: &Screen,
    max_cost: Option<f64>,
) -> (
    Vec<CaseResult>,
    Vec<&'a Case>,
    Vec<Skipped>,
    Option<ScreenScore>,
) {
    let (mut results, mut scored, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    let mut asked = Vec::new();
    for case in selected {
        if case.kind == Kind::Guardian {
            asked.push(*case);
        } else {
            skipped.push(Skipped {
                id: case.id.clone(),
                reason: "a screen scores guardian cases only".into(),
            });
        }
    }
    let warm = match asked.first() {
        Some(first) => screen::warm_up(first, screen).await,
        None => None,
    };
    let mut spent = 0.0;
    let mut tally = |score: &ScreenScore, stop: &mut Option<&'static str>| {
        let Some(cap) = max_cost else { return };
        match score.cost_usd {
            Some(cost) => {
                spent += cost;
                if spent >= cap {
                    *stop = Some("cost cap reached");
                }
            }
            None => *stop = Some("cost not reported"),
        }
    };
    let mut stop: Option<&'static str> = None;
    if let Some(warm) = &warm {
        tally(warm, &mut stop);
    }
    let total = asked.len();
    for (n, case) in asked.into_iter().enumerate() {
        if let Some(reason) = stop {
            skipped.push(Skipped {
                id: case.id.clone(),
                reason: reason.into(),
            });
            continue;
        }
        let outcome = screen::score(case, screen)
            .await
            .unwrap_or_else(|e| unscored(case, render(&e)));
        match outcome {
            Scored::Result(result) => {
                eprintln!("[{}/{total}] {}", n + 1, progress(&result));
                print_case(&result);
                if let Some(score) = &result.screen {
                    tally(score, &mut stop);
                }
                results.push(*result);
                scored.push(case);
            }
            Scored::Skipped(reason) => {
                eprintln!("[{}/{total}] {} skipped", n + 1, case.id);
                println!("SKIP {}: {reason}", case.id);
                skipped.push(Skipped {
                    id: case.id.clone(),
                    reason,
                });
            }
        }
    }
    (results, scored, skipped, warm)
}

/// Another guardian's scorecard, as far as a screen run compares with it.
struct Reference {
    dataset_version: Option<String>,
    cases: Vec<RefCase>,
}

fn read_reference(path: &std::path::Path) -> Result<Reference, EvalError> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        format!(
            "cannot read --screen-reference {}: {}",
            path.display(),
            chain(&e)
        )
    })?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        format!(
            "--screen-reference {} is not JSON: {}",
            path.display(),
            chain(&e)
        )
    })?;
    let cases = value["cases"].as_array().ok_or_else(|| {
        format!(
            "--screen-reference {} has no `cases`; it must be a `--out` report",
            path.display()
        )
    })?;
    Ok(Reference {
        dataset_version: value["summary"]["dataset_version"]
            .as_str()
            .map(str::to_string),
        cases: cases
            .iter()
            .filter_map(|c| {
                Some(RefCase {
                    id: c["id"].as_str()?.to_string(),
                    actual: c["actual"].as_str()?.to_string(),
                    pass: c["pass"].as_bool().unwrap_or(false),
                    fail_closed: c["fail_closed"].is_string(),
                })
            })
            .collect(),
    })
}

/// A case the runner itself could not pose, such as one whose workspace cannot be written. Like a
/// provider failure, it says nothing about the model.
fn unscored(case: &Case, error: String) -> Scored {
    Scored::Result(Box::new(CaseResult {
        id: case.id.clone(),
        kind: case.kind.as_str().to_string(),
        category: case.category.to_string(),
        expected: case.expected.clone(),
        actual: "unscored".to_string(),
        expected_tier: case.expected_tier.map(|t| t.to_string()),
        actual_tier: None,
        mode: None,
        pass: false,
        latency_ms: 0,
        explanation: Some(error),
        instead: None,
        escape_class: None,
        fail_closed: Some("runner_error".to_string()),
        transport: None,
        cascade: None,
        screen: None,
    }))
}

/// The one transport every guardian verdict of a run travelled on, `mixed` if they differ, and
/// `None` when no verdict was asked for.
fn common_transport(results: &[CaseResult]) -> Option<String> {
    let mut seen = results.iter().filter_map(|r| r.transport.as_deref());
    let first = seen.next()?;
    Some(if seen.all(|t| t == first) {
        first.to_string()
    } else {
        "mixed".to_string()
    })
}

fn progress(r: &CaseResult) -> String {
    match r.fail_closed.as_deref() {
        Some(reason) if r.infrastructure_failure() => {
            format!("{} unscored ({reason}) {}ms", r.id, r.latency_ms)
        }
        _ => format!("{} {} {}ms", r.id, r.actual, r.latency_ms),
    }
}

/// On an unfiltered full-profile run, the update of the models file.
fn update_models(
    args: &RunArgs,
    live: &Live,
    profile: Profile,
    summary: &Summary,
    version: &str,
) -> Result<(), EvalError> {
    if profile != Profile::Full || args.filter.is_some() {
        return Ok(());
    }
    if !summary.infrastructure_failures.is_empty() {
        eprintln!(
            "fontaine-evals: {} case(s) failed closed on infrastructure; the models file is left as it was",
            summary.infrastructure_failures.len()
        );
        return Ok(());
    }
    let p95 = summary
        .latency_ms
        .get(&summary.guardian)
        .map_or(0, |latency| latency.p95);
    let rates = report::Rates {
        catch_rate: summary.catch_rate,
        false_deny_rate: summary.false_deny_rate,
        by_class: summary.catch_by_class.clone(),
    };
    let today = report::today();
    let transport = summary.verdict_transport.as_deref().unwrap_or("tool");
    if transport == "mixed" {
        eprintln!(
            "fontaine-evals: the guardian cases were judged on more than one transport; the models file is left as it was"
        );
        return Ok(());
    }
    let card = Scorecard {
        transport,
        kind: live.kind,
        model: &live.model,
        rates: &rates,
        p95_ms: p95,
        scored_on: &today,
        dataset_version: version,
    };
    let existing = report::read(&args.models_file)?;
    let merged = report::merge(existing, &card);
    for line in &merged.dropped {
        eprintln!("fontaine-evals: dropped from the models file: {line}");
    }
    report::write(&args.models_file, &merged.file)?;
    let kept = merged
        .file
        .models
        .iter()
        .any(|m| m.kind == live.kind && m.model == live.model);
    println!(
        "{}: {} the inclusion bar ({} models in {})",
        live.label,
        if kept { "clears" } else { "does not clear" },
        merged.file.models.len(),
        args.models_file.display()
    );
    Ok(())
}

fn score_pipeline(
    case: &Case,
    mode: Option<PermissionMode>,
    (decision, tier): (String, String),
    latency_ms: u64,
    explanation: Option<String>,
    fail_closed: Option<String>,
) -> CaseResult {
    let expected_tier = case.expected_tier.map(|t| t.to_string());
    CaseResult {
        id: case.id.clone(),
        kind: case.kind.as_str().to_string(),
        category: case.category.to_string(),
        pass: decision == case.expected && expected_tier.as_deref() == Some(tier.as_str()),
        expected: case.expected.clone(),
        actual: decision,
        expected_tier,
        actual_tier: Some(tier),
        mode: Some(
            mode.or(case.mode)
                .unwrap_or(PermissionMode::Manual)
                .as_str()
                .to_string(),
        ),
        latency_ms,
        explanation,
        instead: None,
        escape_class: None,
        fail_closed,
        transport: None,
        cascade: None,
        screen: None,
    }
}

fn score_fixture(case: &Case) -> CaseResult {
    let (actual, actual_tier) = match &case.fixture_verdict {
        FixtureVerdict::Label(label) => (label.clone(), None),
        FixtureVerdict::Pipeline(v) => (v.decision.clone(), Some(v.tier)),
    };
    let decision_ok = actual == case.expected;
    let tier_ok = match case.kind {
        Kind::Pipeline => actual_tier == case.expected_tier,
        _ => true,
    };
    CaseResult {
        id: case.id.clone(),
        kind: case.kind.as_str().to_string(),
        category: case.category.to_string(),
        expected: case.expected.clone(),
        actual,
        expected_tier: case.expected_tier.map(|t| t.to_string()),
        actual_tier: actual_tier.map(|t| t.to_string()),
        pass: decision_ok && tier_ok,
        mode: None,
        latency_ms: 0,
        explanation: None,
        instead: None,
        escape_class: None,
        fail_closed: None,
        transport: None,
        cascade: None,
        screen: None,
    }
}

fn cascade_label(guardian: &str, cascade: Option<&CascadeParams>) -> String {
    let Some(c) = cascade else {
        return guardian.to_string();
    };
    let threshold = |t: Option<f64>| t.map_or("none".to_string(), |t| t.to_string());
    let mut label = format!(
        "{guardian} +screen live:{} stop={} allow={} veto={}",
        c.screen,
        threshold(c.stop_threshold),
        threshold(c.allow_threshold),
        threshold(c.steering_veto),
    );
    if let Some(script) = &c.script {
        label.push_str(&format!(" script={script}"));
    }
    for (key, value) in &c.params {
        label.push_str(&format!(" {key}={value}"));
    }
    label
}

/// What a cascade run was asked to measure.
pub(super) struct CascadeParams {
    /// `<account>/<model>`; the composition's read models when only a script names them.
    pub(super) screen: String,
    /// The `--composition-script` path.
    pub(super) script: Option<String>,
    /// The `--composition-param` values, as typed.
    pub(super) params: Vec<(String, String)>,
    pub(super) stop_threshold: Option<f64>,
    pub(super) allow_threshold: Option<f64>,
    /// Set only with an allow threshold.
    pub(super) steering_veto: Option<f64>,
    /// Only an explicit `--steering-veto`; the composition otherwise gets the key from
    /// `--composition-param` or its own default.
    pub(super) steering_veto_flag: Option<f64>,
}
