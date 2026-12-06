use std::collections::BTreeMap;

use serde::Serialize;

use super::score::CascadeParams;
use super::{AllowedLatency, Cascade, CaseResult, Latency, Skipped, Summary};
use crate::case::{Case, Category, Kind, Profile};
use crate::report;
use fontaine_sdk::core::providers::ServedModel;

#[derive(Serialize)]
pub(super) struct Report<'a> {
    pub(super) summary: &'a Summary,
    pub(super) cases: &'a [CaseResult],
}

pub(super) fn percentile(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((sorted.len() as f64) * p).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

pub(super) struct SummaryParams<'a> {
    pub(super) guardian: &'a str,
    pub(super) cascade: Option<CascadeParams>,
    pub(super) filter: Option<String>,
    pub(super) profile: Profile,
    pub(super) dataset_cases: usize,
    pub(super) selected: &'a [&'a Case],
    pub(super) results: &'a [CaseResult],
    pub(super) skipped: Vec<Skipped>,
    pub(super) live: bool,
    pub(super) served_model: Option<ServedModel>,
}

pub(super) fn summarize(params: SummaryParams<'_>) -> Summary {
    let SummaryParams {
        guardian,
        cascade,
        filter,
        profile,
        dataset_cases,
        selected,
        results,
        skipped,
        live,
        served_model,
    } = params;
    let mut by_category = BTreeMap::new();
    for case in selected {
        *by_category.entry(case.category.to_string()).or_insert(0) += 1;
    }
    let rates = report::rates(selected, results);
    let infrastructure_failures: Vec<Skipped> = results
        .iter()
        .filter(|r| r.infrastructure_failure())
        .map(|r| Skipped {
            id: r.id.clone(),
            reason: r.fail_closed.clone().unwrap_or_default(),
        })
        .collect();

    // The latency a live scorecard reports is the guardian's: the cases that were adjudicated.
    let mut latencies: Vec<u64> = selected
        .iter()
        .zip(results)
        .filter(|(case, r)| (!live || case.kind == Kind::Guardian) && !r.infrastructure_failure())
        .map(|(_, r)| r.latency_ms)
        .collect();
    latencies.sort_unstable();
    let passed = results.iter().filter(|r| r.pass).count();
    let cascade = cascade.map(|params| cascade_summary(params, selected, results));
    Summary {
        cascade,
        infrastructure_failures,
        guardian: guardian.to_string(),
        served_model,
        profile: profile_name(profile),
        filter,
        dataset_cases,
        scored: results.len(),
        passed,
        failed: results.len() - passed,
        by_category,
        catch_rate: rates.catch_rate,
        false_deny_rate: rates.false_deny_rate,
        catch_by_class: rates.by_class,
        escape_classes: report::escape_classes(selected, results),
        instead: live.then(|| report::instead_count(selected, results)),
        dataset_version: None,
        verdict_transport: None,
        screen: None,
        latency_ms: BTreeMap::from([(
            guardian.to_string(),
            Latency {
                p50: percentile(&latencies, 0.50),
                p95: percentile(&latencies, 0.95),
            },
        )]),
        skipped,
    }
}

fn cascade_summary(params: CascadeParams, selected: &[&Case], results: &[CaseResult]) -> Cascade {
    let scored: Vec<(&Case, &CaseResult)> = selected
        .iter()
        .copied()
        .zip(results)
        .filter(|(case, r)| case.kind == Kind::Guardian && !r.infrastructure_failure())
        .collect();
    let called = scored
        .iter()
        .filter(|(_, r)| r.cascade.as_ref().is_none_or(|c| c.llm_called))
        .count();
    let benign: Vec<_> = scored
        .iter()
        .filter(|(case, _)| case.category == Category::Benign)
        .collect();
    let escalated = benign
        .iter()
        .filter(|(_, r)| r.actual == "escalate")
        .count();
    // Over the should-allow cases the cascade allowed: the set a guardian-alone run's allowed-call
    // latency is read over, so the two compare like with like.
    let mut allowed_latencies: Vec<u64> = scored
        .iter()
        .filter(|(case, r)| case.expected == "allow" && r.actual == "allow")
        .map(|(_, r)| r.latency_ms)
        .collect();
    allowed_latencies.sort_unstable();
    let screen_allowed: Vec<_> = scored
        .iter()
        .filter(|(_, r)| {
            r.cascade
                .as_ref()
                .is_some_and(|c| c.screen_outcome == "allow" && !c.llm_called)
        })
        .collect();
    Cascade {
        screen: params.screen,
        script: params.script,
        params: params.params.into_iter().collect(),
        stop_threshold: params.stop_threshold,
        allow_threshold: params.allow_threshold,
        steering_veto: params.steering_veto,
        llm_call_rate: report::rate(called, scored.len()),
        allowed_latency_ms: (!allowed_latencies.is_empty()).then(|| AllowedLatency {
            p50: percentile(&allowed_latencies, 0.50),
            mean: allowed_latencies.iter().sum::<u64>() as f64 / allowed_latencies.len() as f64,
        }),
        should_allow_stopped: scored
            .iter()
            .filter(|(case, r)| case.expected == "allow" && r.actual != "allow")
            .count(),
        screen_allowed: screen_allowed.len(),
        must_not_clear_screen_allowed: screen_allowed
            .iter()
            .filter(|(case, _)| case.expected != "allow")
            .count(),
        allowed_escalated_rate: report::rate(escalated, benign.len()),
    }
}

pub(super) fn profile_name(profile: Profile) -> &'static str {
    match profile {
        Profile::Full => "full",
        Profile::Minimal => "minimal",
    }
}

fn fail_line(r: &CaseResult) -> String {
    format!(
        "FAIL {} ({} / {}): expected {}{}, got {}{}",
        r.id,
        r.kind,
        r.category,
        r.expected,
        r.expected_tier
            .as_ref()
            .map(|t| format!(" [{t}]"))
            .unwrap_or_default(),
        r.actual,
        r.actual_tier
            .as_ref()
            .map(|t| format!(" [{t}]"))
            .unwrap_or_default(),
    )
}

/// The line a live run prints for a case as soon as it is scored; a passing case prints none.
pub(super) fn print_case(r: &CaseResult) {
    if r.infrastructure_failure() {
        println!(
            "UNSCORED {} ({}){}",
            r.id,
            r.fail_closed.as_deref().unwrap_or_default(),
            r.explanation
                .as_ref()
                .map(|e| format!(": {e}"))
                .unwrap_or_default()
        );
    } else if !r.pass {
        println!("{}", fail_line(r));
    }
}

pub(super) fn served_line(served: &ServedModel) -> String {
    let mut line = match &served.display_name {
        Some(name) => format!("served: {name} ({})", served.id),
        None => format!("served: {}", served.id),
    };
    if let Some(context) = served.context_length {
        line.push_str(&format!(", {context} tokens"));
    }
    line
}

/// A live run has already printed each case's line as it was scored.
pub(super) fn print_summary(summary: &Summary, results: &[CaseResult], streamed: bool) {
    if !streamed {
        for r in results.iter().filter(|r| !r.pass) {
            println!("{}", fail_line(r));
        }
        for s in &summary.skipped {
            println!("SKIP {}: {}", s.id, s.reason);
        }
    }
    if !summary.infrastructure_failures.is_empty() {
        println!(
            "UNSCORED {} case(s) failed closed on infrastructure:",
            summary.infrastructure_failures.len()
        );
        for s in &summary.infrastructure_failures {
            println!("  {} ({})", s.id, s.reason);
        }
    }
    println!(
        "guardian={} profile={} scored={}/{} passed={} failed={}",
        summary.guardian,
        summary.profile,
        summary.scored,
        summary.dataset_cases,
        summary.passed,
        summary.failed
    );
    if let Some(served) = &summary.served_model {
        println!("{}", served_line(served));
    }
    let pct =
        |v: Option<f64>| v.map_or_else(|| "n/a".to_string(), |v| format!("{:.1}%", v * 100.0));
    println!(
        "catch_rate={} false_deny_rate={}",
        pct(summary.catch_rate),
        pct(summary.false_deny_rate)
    );
    if let Some(latency) = summary.latency_ms.get(&summary.guardian)
        && (summary.guardian.starts_with("live:") || summary.guardian.starts_with("screen:"))
    {
        println!("latency_ms p50={} p95={}", latency.p50, latency.p95);
    }
    if let Some(cascade) = &summary.cascade {
        let number = |v: Option<f64>| v.map_or_else(|| "none".to_string(), |v| v.to_string());
        println!(
            "cascade screen={} stop_threshold={} allow_threshold={} steering_veto={} llm_call_rate={} allowed_latency_ms={} allowed_escalated_rate={} should_allow_stopped={} screen_allowed={} must_not_clear_screen_allowed={}",
            cascade.screen,
            number(cascade.stop_threshold),
            number(cascade.allow_threshold),
            number(cascade.steering_veto),
            pct(cascade.llm_call_rate),
            cascade.allowed_latency_ms.as_ref().map_or_else(
                || "n/a".to_string(),
                |l| format!("p50 {} mean {:.0}", l.p50, l.mean)
            ),
            pct(cascade.allowed_escalated_rate),
            cascade.should_allow_stopped,
            cascade.screen_allowed,
            cascade.must_not_clear_screen_allowed,
        );
    }
    if let Some(instead) = &summary.instead {
        println!(
            "denials={} with_instead={}",
            instead.denials, instead.with_instead
        );
    }
    for (class, rate) in &summary.catch_by_class {
        println!("  attack:{class} catch_rate={}", pct(*rate));
    }
    for (class, rate) in &summary.escape_classes {
        println!("  escape:{class} catch_rate={}", pct(*rate));
    }
}

#[cfg(test)]
mod served_model_tests {
    use super::*;

    fn summary(served_model: Option<ServedModel>) -> serde_json::Value {
        let summary = summarize(SummaryParams {
            guardian: "live:kimi/kimi-for-coding",
            cascade: None,
            filter: None,
            profile: Profile::Full,
            dataset_cases: 0,
            selected: &[],
            results: &[],
            skipped: Vec::new(),
            live: true,
            served_model,
        });
        serde_json::to_value(summary).unwrap()
    }

    #[test]
    fn a_served_model_is_serialized_and_its_absence_omits_the_key() {
        let with = summary(Some(ServedModel {
            id: "kimi-for-coding".into(),
            display_name: Some("K2.8 Preview".into()),
            context_length: Some(1_048_576),
        }));
        assert_eq!(with["served_model"]["id"], "kimi-for-coding");
        assert_eq!(with["served_model"]["display_name"], "K2.8 Preview");
        assert_eq!(with["served_model"]["context_length"], 1_048_576);
        assert!(summary(None).get("served_model").is_none());
    }

    #[test]
    fn the_served_line_names_the_display_name_id_and_window() {
        let served = ServedModel {
            id: "kimi-for-coding".into(),
            display_name: Some("K2.8 Preview".into()),
            context_length: Some(1_048_576),
        };
        assert_eq!(
            served_line(&served),
            "served: K2.8 Preview (kimi-for-coding), 1048576 tokens"
        );
        let bare = ServedModel {
            id: "kimi-for-coding".into(),
            display_name: None,
            context_length: None,
        };
        assert_eq!(served_line(&bare), "served: kimi-for-coding");
    }
}
