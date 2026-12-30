//! The streaming cards of the transcript: the last rows of the subagent a pending `job_output`
//! waits on. Pure logic, so it is tested without ImGui.

use std::collections::BTreeMap;

use crate::select;
use fontaine_remote::mirror::{AgentSummary, Entry, ToolStatus};

/// Rows a subagent's tail shows, matching the terminal UI's.
pub const LIVE_ROWS: usize = 5;
/// Drawn before each tail row; the ASCII form of the terminal's live gutter.
pub const LIVE_GUTTER: &str = "  : ";

/// The transcript of the subagent a pending `job_output` waits on: by id first, then by name
/// through `agents`. `None` for any other entry, a `job-…` id (a background job, not an agent),
/// an unknown agent, or a settled call.
pub fn waited_agent<'a>(
    entry: &Entry,
    by_agent: &'a BTreeMap<String, Vec<Entry>>,
    agents: &[AgentSummary],
) -> Option<&'a [Entry]> {
    let Entry::Tool {
        tool,
        call,
        status: ToolStatus::Pending,
        ..
    } = entry
    else {
        return None;
    };
    if tool != "job_output" || call.starts_with("job-") {
        return None;
    }
    let wanted = call.trim();
    if let Some(found) = by_agent.get(wanted) {
        return Some(found.as_slice());
    }
    let id = agents
        .iter()
        .find(|agent| agent.name == wanted)?
        .id
        .as_deref()?;
    by_agent.get(id).map(Vec::as_slice)
}

/// The last `LIVE_ROWS` lines of `entries` as the app draws them, each behind the gutter;
/// empty when the agent has drawn nothing yet.
pub fn tail_rows(entries: &[Entry]) -> Vec<String> {
    let none = BTreeMap::new();
    let mut rows: Vec<String> = Vec::new();
    // Newest first, so a long transcript costs only its tail; reversed at the end.
    for at in (0..entries.len()).rev() {
        for block in select::blocks(&entries[at..=at], |_| false, &none, None)
            .iter()
            .rev()
        {
            for part in block.parts.iter().rev() {
                rows.extend(part.text.lines().rev().map(str::to_string));
            }
        }
        if rows.len() >= LIVE_ROWS {
            break;
        }
    }
    rows.truncate(LIVE_ROWS);
    rows.reverse();
    rows.into_iter()
        .map(|row| format!("{LIVE_GUTTER}{row}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontaine_remote::mirror::Snapshot;
    use serde_json::json;

    fn job_output(call: &str, status: ToolStatus) -> Entry {
        Entry::Tool {
            id: String::new(),
            tool: "job_output".into(),
            summary: call.into(),
            call: call.into(),
            args: String::new(),
            status,
            ordinal: 0,
            output: None,
            diff: None,
        }
    }

    fn worker() -> Vec<AgentSummary> {
        vec![
            AgentSummary::default(),
            AgentSummary {
                id: Some("a1".into()),
                name: "worker".into(),
                ..AgentSummary::default()
            },
        ]
    }

    fn transcripts() -> BTreeMap<String, Vec<Entry>> {
        BTreeMap::from([("a1".to_string(), vec![Entry::User("go".into())])])
    }

    #[test]
    fn a_pending_job_output_resolves_by_id_and_by_name() {
        let by_agent = transcripts();
        for call in ["a1", " worker "] {
            let found = waited_agent(&job_output(call, ToolStatus::Pending), &by_agent, &worker());
            assert_eq!(found, Some(by_agent["a1"].as_slice()), "{call}");
        }
    }

    #[test]
    fn anything_else_waits_on_no_agent() {
        let by_agent = transcripts();
        let agents = worker();
        let none = |entry: Entry| waited_agent(&entry, &by_agent, &agents).is_none();
        assert!(none(job_output("job-3", ToolStatus::Pending)));
        assert!(none(job_output("ghost", ToolStatus::Pending)));
        assert!(none(job_output("a1", ToolStatus::Done)));
        assert!(none(job_output("", ToolStatus::Pending)));
        assert!(none(Entry::Tool {
            id: String::new(),
            tool: "bash".into(),
            summary: "a1".into(),
            call: "a1".into(),
            args: String::new(),
            status: ToolStatus::Pending,
            ordinal: 0,
            output: None,
            diff: None,
        }));
        assert!(none(Entry::User("a1".into())));
    }

    #[test]
    fn a_tool_entry_from_an_older_host_without_a_call_waits_on_no_agent() {
        let state = json!({ "entries": [{ "Tool": {
            "tool": "job_output", "summary": "a1", "status": "Pending" } }] });
        let snapshot = Snapshot::parse(&state.to_string()).expect("a lenient decode");
        assert!(matches!(&snapshot.entries[0], Entry::Tool { call, .. } if call.is_empty()));
        let (by_agent, agents) = (transcripts(), worker());
        assert_eq!(waited_agent(&snapshot.entries[0], &by_agent, &agents), None);
    }

    #[test]
    fn a_known_agent_without_a_transcript_waits_on_nothing() {
        let by_agent = BTreeMap::new();
        let found = waited_agent(
            &job_output("worker", ToolStatus::Pending),
            &by_agent,
            &worker(),
        );
        assert_eq!(found, None);
    }

    #[test]
    fn tail_rows_keep_the_last_five_lines_across_entries_behind_the_gutter() {
        let entries = [
            Entry::User("zero\none\ntwo".into()),
            Entry::Assistant {
                text: "three\nfour".into(),
                streaming: false,
            },
            Entry::Error("five".into()),
            Entry::Other("Hologram".into()),
        ];
        // Six lines drawn; the first falls off.
        assert_eq!(
            tail_rows(&entries),
            ["one", "two", "three", "four", "! five"]
                .map(|row| format!("{LIVE_GUTTER}{row}"))
                .to_vec()
        );
        let more = [Entry::Assistant {
            text: "a\nb\nc\nd\ne\nf\ng".into(),
            streaming: false,
        }];
        // A blank line splits the assistant text into blocks; here it is one paragraph.
        assert_eq!(
            tail_rows(&more),
            ["c", "d", "e", "f", "g"]
                .map(|row| format!("{LIVE_GUTTER}{row}"))
                .to_vec()
        );
    }

    #[test]
    fn tail_rows_include_a_folded_card_and_are_empty_without_drawn_entries() {
        let entries = [
            Entry::User("go".into()),
            Entry::Reasoning {
                text: "raw".into(),
                live: "x\ny".into(),
                streaming: true,
                clipped: false,
                ended: false,
            },
        ];
        assert_eq!(
            tail_rows(&entries),
            ["  : > go", "  : x", "  : y"].map(String::from).to_vec()
        );
        let settled: Vec<String> = (0..8).map(|i| format!("think {i}")).collect();
        let reasoning = [Entry::Reasoning {
            text: settled.join("\n"),
            live: String::new(),
            streaming: false,
            clipped: false,
            ended: true,
        }];
        assert_eq!(
            tail_rows(&reasoning),
            ["think 1", "think 2", "think 3", "think 4", "… +3 rows"]
                .map(|row| format!("{LIVE_GUTTER}{row}"))
                .to_vec()
        );
        let tool = [Entry::Tool {
            id: String::new(),
            tool: "bash".into(),
            summary: "ls".into(),
            call: "ls".into(),
            args: String::new(),
            status: ToolStatus::Done,
            ordinal: 0,
            output: Some(fontaine_remote::mirror::ToolOutput {
                text: (1..=9)
                    .map(|i| format!("line {i}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                clipped: false,
            }),
            diff: None,
        }];
        assert_eq!(
            tail_rows(&tool),
            ["line 3", "line 4", "line 5", "line 6", "… +3 rows"]
                .map(|row| format!("{LIVE_GUTTER}{row}"))
                .to_vec()
        );
        assert!(tail_rows(&[]).is_empty());
        assert!(tail_rows(&[Entry::Other("Hologram".into())]).is_empty());
    }
}
