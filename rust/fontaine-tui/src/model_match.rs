//! Resolves a partial model name typed after `/model` against the models the accounts list.

use crate::model_picker::fuzzy;
use fontaine_sdk::core::models::{AccountListing, ModelRef};
use std::cmp::Ordering;
use std::iter::Peekable;
use std::str::Chars;

/// How many close candidates and alternative picks a message names.
pub const NAMED: usize = 3;

/// What a query came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Match {
    /// Every model the query matched, best first; never empty.
    Ranked(Vec<ModelRef>),
    /// No model matched; `close` holds the nearest subsequence matches, best first.
    None { close: Vec<ModelRef> },
}

struct Candidate {
    reference: ModelRef,
    exact: bool,
    recent: usize,
}

/// Matches `query` case-insensitively as a substring of each listed model id (never of the
/// account name). An id equal to the query outranks every partial match; within each of those
/// groups the most recently used model comes first, then the naturally greatest id (digit runs
/// compared as numbers), then the account name.
pub fn resolve(query: &str, listings: &[AccountListing], recent: &[ModelRef]) -> Match {
    let wanted = query.to_lowercase();
    let all: Vec<ModelRef> = listings
        .iter()
        .filter_map(|listing| {
            let ids = listing.models.as_ref().ok()?;
            Some(ids.iter().map(|id| ModelRef {
                account: listing.account.clone(),
                model: id.clone(),
            }))
        })
        .flatten()
        .collect();
    let mut matched: Vec<Candidate> = all
        .iter()
        .filter_map(|reference| {
            let id = reference.model.to_lowercase();
            id.contains(&wanted).then(|| Candidate {
                exact: id == wanted,
                recent: recent
                    .iter()
                    .position(|r| r == reference)
                    .unwrap_or(usize::MAX),
                reference: reference.clone(),
            })
        })
        .collect();
    if matched.is_empty() {
        let mut scored: Vec<(i32, &ModelRef)> = all
            .iter()
            .filter_map(|reference| Some((fuzzy(query, &reference.to_string())?, reference)))
            .collect();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.account.cmp(&b.1.account))
                .then_with(|| natural(&b.1.model, &a.1.model))
        });
        return Match::None {
            close: scored
                .into_iter()
                .take(NAMED)
                .map(|(_, reference)| reference.clone())
                .collect(),
        };
    }
    matched.sort_by(|a, b| {
        b.exact
            .cmp(&a.exact)
            .then(a.recent.cmp(&b.recent))
            .then_with(|| natural(&b.reference.model, &a.reference.model))
            .then_with(|| a.reference.account.cmp(&b.reference.account))
    });
    Match::Ranked(matched.into_iter().map(|c| c.reference).collect())
}

/// The accounts whose listing failed, which a query that matched nothing may have lived on.
pub fn unlisted(listings: &[AccountListing]) -> Vec<&str> {
    listings
        .iter()
        .filter(|listing| listing.models.is_err())
        .map(|listing| listing.account.as_str())
        .collect()
}

fn digit_run(chars: &mut Peekable<Chars<'_>>) -> String {
    let mut run = String::new();
    while let Some(c) = chars.next_if(char::is_ascii_digit) {
        run.push(c);
    }
    run
}

/// Orders two ids with each run of digits compared as a number, so `4-10` follows `4-9`.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (n, m) = (digit_run(&mut a), digit_run(&mut b));
                let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                match n.len().cmp(&m.len()).then_with(|| n.cmp(m)) {
                    Ordering::Equal => {}
                    other => return other,
                }
            }
            (Some(x), Some(y)) => match x.cmp(&y) {
                Ordering::Equal => {
                    a.next();
                    b.next();
                }
                other => return other,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontaine_sdk::core::config::AccountKind;
    use fontaine_sdk::core::providers::RefusedModel;

    fn listing(account: &str, ids: &[&str]) -> AccountListing {
        AccountListing {
            account: account.to_string(),
            kind: AccountKind::named("openai-compatible"),
            models: Ok(ids.iter().map(ToString::to_string).collect()),
            refused: Vec::new(),
        }
    }

    fn failed(account: &str) -> AccountListing {
        AccountListing {
            models: Err("boom".to_string()),
            ..listing(account, &[])
        }
    }

    fn model(account: &str, id: &str) -> ModelRef {
        ModelRef {
            account: account.to_string(),
            model: id.to_string(),
        }
    }

    fn ranked(found: Match) -> Vec<String> {
        match found {
            Match::Ranked(refs) => refs.iter().map(ToString::to_string).collect(),
            Match::None { .. } => panic!("expected a match"),
        }
    }

    #[test]
    fn an_exact_id_outranks_longer_partial_ids_even_when_they_are_more_recent() {
        let listings = [listing("a", &["gpt-4o", "gpt-4"])];
        let recent = [model("a", "gpt-4o")];
        assert_eq!(
            ranked(resolve("gpt-4", &listings, &recent)),
            ["a/gpt-4", "a/gpt-4o"]
        );
    }

    #[test]
    fn a_unique_substring_is_the_only_match() {
        let listings = [listing("a", &["sonnet-5", "opus-5"])];
        assert_eq!(ranked(resolve("onn", &listings, &[])), ["a/sonnet-5"]);
    }

    #[test]
    fn matching_ignores_case_and_looks_only_at_the_id() {
        let listings = [listing("Claude", &["Sonnet-5", "opus-5"])];
        assert_eq!(
            ranked(resolve("SONNET", &listings, &[])),
            ["Claude/Sonnet-5"]
        );
        assert!(matches!(
            resolve("claude", &listings, &[]),
            Match::None { .. }
        ));
    }

    #[test]
    fn recency_beats_id_order() {
        let listings = [listing("a", &["sonnet-4", "sonnet-5", "sonnet-6"])];
        let recent = [model("a", "sonnet-5"), model("a", "sonnet-4")];
        assert_eq!(
            ranked(resolve("sonnet", &listings, &recent)),
            ["a/sonnet-5", "a/sonnet-4", "a/sonnet-6"]
        );
    }

    #[test]
    fn without_recency_the_greatest_id_comes_first() {
        let listings = [listing("a", &["sonnet-4", "sonnet-6", "sonnet-5"])];
        assert_eq!(
            ranked(resolve("sonnet", &listings, &[])),
            ["a/sonnet-6", "a/sonnet-5", "a/sonnet-4"]
        );
    }

    #[test]
    fn digit_runs_compare_as_numbers() {
        let listings = [listing("a", &["opus-4-9", "opus-4-10", "opus-4-2"])];
        assert_eq!(
            ranked(resolve("opus", &listings, &[])),
            ["a/opus-4-10", "a/opus-4-9", "a/opus-4-2"]
        );
    }

    #[test]
    fn the_account_name_breaks_a_tie() {
        let listings = [listing("zed", &["sonnet"]), listing("abe", &["sonnet"])];
        assert_eq!(
            ranked(resolve("sonnet", &listings, &[])),
            ["abe/sonnet", "zed/sonnet"]
        );
    }

    #[test]
    fn an_account_that_failed_to_list_is_skipped_and_reported() {
        let listings = [failed("down"), listing("up", &["sonnet"])];
        assert_eq!(ranked(resolve("sonnet", &listings, &[])), ["up/sonnet"]);
        assert_eq!(unlisted(&listings), ["down"]);
    }

    #[test]
    fn refused_rows_are_not_candidates() {
        let mut one = listing("a", &["sonnet-5"]);
        one.refused.push(RefusedModel {
            id: "sonnet-9".to_string(),
            reason: "no".to_string(),
        });
        assert_eq!(ranked(resolve("sonnet", &[one], &[])), ["a/sonnet-5"]);
    }

    #[test]
    fn no_match_offers_the_closest_references() {
        let listings = [listing(
            "cloud",
            &["sonnet-5", "opus-5", "haiku-5", "sonic"],
        )];
        let Match::None { close } = resolve("sonet", &listings, &[]) else {
            panic!("expected no match");
        };
        assert!(close.len() <= NAMED);
        assert!(close.contains(&model("cloud", "sonnet-5")), "{close:?}");
        let Match::None { close } = resolve("zzz", &listings, &[]) else {
            panic!("expected no match");
        };
        assert!(close.is_empty());
    }

    #[test]
    fn no_listings_match_nothing() {
        assert_eq!(
            resolve("sonnet", &[], &[]),
            Match::None { close: Vec::new() }
        );
    }

    #[test]
    fn natural_order_treats_leading_zeros_and_ends_sensibly() {
        assert_eq!(natural("a-09", "a-9"), Ordering::Equal);
        assert_eq!(natural("a-10", "a-9"), Ordering::Greater);
        assert_eq!(natural("a", "a-1"), Ordering::Less);
    }
}
