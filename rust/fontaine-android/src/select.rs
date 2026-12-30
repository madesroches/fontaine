//! Block selection in the transcript. It holds no ImGui types: the Android layer records the
//! vertical span of each drawn block, feeds touch positions in and puts the copied text on the
//! clipboard.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

#[cfg(test)]
use fontaine_remote::mirror::ToolOutput;
use fontaine_remote::mirror::{Entry, Severity, ToolStatus};

/// Lines of a tool's output that are drawn folded, and so selectable and copied.
const TOOL_OUTPUT_LINES: usize = 6;
/// Lines of a tool call's other arguments that are drawn folded, and so selectable and copied.
pub(crate) const TOOL_ARG_LINES: usize = 6;
/// Rows of a folded reasoning or shell card.
const CARD_ROWS: usize = 5;
/// KiB of text kept at each end of a clipped result, as the host's clipped note names it.
const CLIPPED_KIB: usize = 32;

/// Which colour a drawn part takes; the Android layer maps it to RGBA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorTag {
    Plain,
    User,
    Dim,
    Output,
    Pending,
    Ok,
    Failed,
    Caution,
    Warning,
}

/// One drawn item of a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub text: String,
    pub color: ColorTag,
}

/// One selectable unit of the transcript. `parts` are the drawn items; `copy` is the separate
/// text that goes on the clipboard, since decorations and fence lines are drawn but not copied;
/// `toggles` is set when a tap on this block flips the entry's expanded state because the folded
/// preview hides rows or the host clipped the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub entry: usize,
    pub parts: Vec<Part>,
    pub copy: String,
    pub toggles: bool,
}

fn part(text: impl Into<String>, color: ColorTag) -> Part {
    Part {
        text: text.into(),
        color,
    }
}

fn is_fence(line: &str) -> bool {
    line.trim_start().starts_with("```")
}

fn assistant_blocks(entry: usize, text: &str, out: &mut Vec<Block>) {
    let mut paragraph: Vec<&str> = Vec::new();
    let mut fence_all: Vec<&str> = Vec::new();
    let mut fence_body: Vec<&str> = Vec::new();
    let mut in_fence = false;

    let flush_paragraph = |paragraph: &mut Vec<&str>, out: &mut Vec<Block>| {
        if paragraph.is_empty() {
            return;
        }
        let body = paragraph.join("\n");
        paragraph.clear();
        out.push(Block {
            entry,
            parts: vec![part(body.clone(), ColorTag::Plain)],
            copy: body,
            toggles: false,
        });
    };
    let flush_fence = |all: &mut Vec<&str>, body: &mut Vec<&str>, out: &mut Vec<Block>| {
        out.push(Block {
            entry,
            parts: vec![part(all.join("\n"), ColorTag::Plain)],
            copy: body.join("\n"),
            toggles: false,
        });
        all.clear();
        body.clear();
    };

    for line in text.lines() {
        if in_fence {
            fence_all.push(line);
            if is_fence(line) {
                flush_fence(&mut fence_all, &mut fence_body, out);
                in_fence = false;
            } else {
                fence_body.push(line);
            }
        } else if is_fence(line) {
            flush_paragraph(&mut paragraph, out);
            in_fence = true;
            fence_all.push(line);
        } else if line.trim().is_empty() {
            flush_paragraph(&mut paragraph, out);
        } else {
            paragraph.push(line);
        }
    }
    if in_fence {
        flush_fence(&mut fence_all, &mut fence_body, out);
    }
    flush_paragraph(&mut paragraph, out);
}

fn joined(parts: &[Part]) -> String {
    parts
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The marker a folded preview ends with when it hides `hidden` rows.
fn hidden_rows(hidden: usize) -> String {
    format!("… +{hidden} rows")
}

/// The note an expanded card ends with when the host kept only the ends of `what`.
fn clipped_note(what: &str) -> String {
    format!("… clipped: only the first and last {CLIPPED_KIB} KiB of the {what} are kept")
}

/// Splits entries into blocks, in order. Entries that draw nothing yield none. Every folding card
/// — reasoning, a tool call and a shell command — yields one block folded or expanded, so
/// expanding a card never shifts a later block's index. `expanded` says which entries are
/// expanded. `tails` holds, by entry index, the rows a pending call draws dimmed under itself;
/// they sit inside the tool's block and are not copied, so a tail never shifts block indices.
pub fn blocks(
    entries: &[Entry],
    expanded: impl Fn(usize) -> bool,
    tails: &BTreeMap<usize, Vec<String>>,
) -> Vec<Block> {
    let mut out = Vec::new();
    for (at, entry) in entries.iter().enumerate() {
        let single = |parts: Vec<Part>, copy: String, toggles: bool| Block {
            entry: at,
            parts,
            copy,
            toggles,
        };
        match entry {
            Entry::User(body) => out.push(single(
                vec![part(format!("> {body}"), ColorTag::User)],
                body.clone(),
                false,
            )),
            Entry::Error(body) => out.push(single(
                vec![part(format!("! {body}"), ColorTag::Failed)],
                body.clone(),
                false,
            )),
            Entry::Notice {
                severity, headline, ..
            } => out.push(single(
                vec![part(
                    headline.clone(),
                    if *severity == Severity::Warning {
                        ColorTag::Warning
                    } else {
                        ColorTag::Output
                    },
                )],
                headline.clone(),
                false,
            )),
            Entry::Attachment(name) => out.push(single(
                vec![part(format!("attached: {name}"), ColorTag::Dim)],
                name.clone(),
                false,
            )),
            Entry::Assistant { text, .. } => assistant_blocks(at, text, &mut out),
            Entry::Tool {
                tool,
                summary,
                status,
                args,
                output,
                ..
            } => {
                let (mark, color) = match status {
                    ToolStatus::Pending => ("...", ColorTag::Pending),
                    ToolStatus::Done => ("ok", ColorTag::Ok),
                    ToolStatus::Failed(_) => ("failed", ColorTag::Failed),
                    ToolStatus::Denied(_) => ("denied", ColorTag::Caution),
                    ToolStatus::Interrupted => ("interrupted", ColorTag::Caution),
                    ToolStatus::Unknown => ("?", ColorTag::Pending),
                };
                let arg_rows: Vec<&str> = args.lines().collect();
                let out_rows: Vec<&str> = output
                    .as_ref()
                    .map(|o| o.text.lines().collect())
                    .unwrap_or_default();
                let toggles = arg_rows.len() > TOOL_ARG_LINES
                    || out_rows.len() > TOOL_OUTPUT_LINES
                    || output.as_ref().is_some_and(|o| o.clipped);
                let reopened = expanded(at);
                let mut parts = vec![part(format!("[{tool}] {summary} - {mark}"), color)];
                if !args.is_empty() {
                    let text = if reopened {
                        arg_rows.join("\n")
                    } else if arg_rows.len() > TOOL_ARG_LINES {
                        format!(
                            "{}\n{}",
                            arg_rows[..TOOL_ARG_LINES].join("\n"),
                            hidden_rows(arg_rows.len() - TOOL_ARG_LINES)
                        )
                    } else {
                        arg_rows.join("\n")
                    };
                    parts.push(part(text, ColorTag::Dim));
                }
                if let ToolStatus::Failed(why) | ToolStatus::Denied(why) = status {
                    parts.push(part(why.clone(), ColorTag::Plain));
                }
                if let Some(output) = output {
                    let text = if reopened {
                        let mut text = out_rows.join("\n");
                        if output.clipped {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(&clipped_note("output"));
                        }
                        text
                    } else if out_rows.len() > TOOL_OUTPUT_LINES {
                        format!(
                            "{}\n{}",
                            out_rows[..TOOL_OUTPUT_LINES].join("\n"),
                            hidden_rows(out_rows.len() - TOOL_OUTPUT_LINES)
                        )
                    } else {
                        out_rows.join("\n")
                    };
                    if !text.is_empty() {
                        parts.push(part(text, ColorTag::Output));
                    }
                }
                let copy = joined(&parts);
                if let Some(tail) = tails.get(&at).filter(|rows| !rows.is_empty()) {
                    parts.push(part(tail.join("\n"), ColorTag::Dim));
                }
                out.push(single(parts, copy, toggles));
            }
            Entry::Shell {
                command, output, ..
            } => {
                let rows: Vec<&str> = output.lines().collect();
                let toggles = rows.len() > CARD_ROWS;
                let reopened = expanded(at);
                let mut parts = vec![part(format!("$ {command}"), ColorTag::User)];
                if !output.is_empty() {
                    let text = if reopened {
                        rows.join("\n")
                    } else if rows.len() > CARD_ROWS {
                        format!(
                            "{}\n{}",
                            rows[..CARD_ROWS].join("\n"),
                            hidden_rows(rows.len() - CARD_ROWS)
                        )
                    } else {
                        rows.join("\n")
                    };
                    parts.push(part(text, ColorTag::Output));
                }
                let copy = joined(&parts);
                out.push(single(parts, copy, toggles));
            }
            Entry::Reasoning {
                streaming, clipped, ..
            } => {
                let text = entry.shown_reasoning().unwrap_or_default();
                if text.is_empty() {
                    continue;
                }
                let rows: Vec<&str> = text.lines().collect();
                let toggles = rows.len() > CARD_ROWS || *clipped;
                let reopened = expanded(at);
                let body = if reopened {
                    let mut body = rows.join("\n");
                    if *clipped {
                        if !body.is_empty() {
                            body.push('\n');
                        }
                        body.push_str(&clipped_note("reasoning"));
                    }
                    body
                } else if *streaming {
                    rows[rows.len().saturating_sub(CARD_ROWS)..].join("\n")
                } else if rows.len() > CARD_ROWS {
                    format!(
                        "{}\n{}",
                        rows[..CARD_ROWS].join("\n"),
                        hidden_rows(rows.len() - CARD_ROWS)
                    )
                } else {
                    rows.join("\n")
                };
                out.push(single(
                    vec![part(body.clone(), ColorTag::Dim)],
                    body,
                    toggles,
                ));
            }
            Entry::Other(_) => {}
        }
    }
    out
}

/// An inclusive range of block indices; `anchor` is where the press began and `cursor` the end
/// that moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockSelection {
    anchor: usize,
    cursor: usize,
}

impl BlockSelection {
    pub fn new(at: usize) -> Self {
        BlockSelection {
            anchor: at,
            cursor: at,
        }
    }

    pub fn start(&self) -> usize {
        self.anchor.min(self.cursor)
    }

    pub fn end(&self) -> usize {
        self.anchor.max(self.cursor)
    }

    pub fn extend_to(&mut self, at: usize) {
        self.cursor = at;
    }

    /// Moves the start or the end to `at`; dragged past the other end, the ends swap. Returns
    /// whether the dragged handle is the start afterwards, so a drag in progress keeps following
    /// the same finger.
    pub fn move_handle(&mut self, start: bool, at: usize) -> bool {
        let fixed = if start { self.end() } else { self.start() };
        self.anchor = fixed;
        self.cursor = at;
        at <= fixed
    }

    pub fn range(&self) -> RangeInclusive<usize> {
        self.start()..=self.end()
    }

    /// Pulls both ends inside `len` blocks; false when there is nothing left to select.
    pub fn clamp(&mut self, len: usize) -> bool {
        let Some(last) = len.checked_sub(1) else {
            return false;
        };
        self.anchor = self.anchor.min(last);
        self.cursor = self.cursor.min(last);
        true
    }
}

/// The block whose vertical span holds `y`, else the nearest one, so a press in the gap between
/// blocks or a drag past either end still resolves. `None` when there are no blocks.
pub fn block_at(spans: &[(f32, f32)], y: f32) -> Option<usize> {
    let distance = |&(top, bottom): &(f32, f32)| {
        if y < top {
            top - y
        } else if y > bottom {
            y - bottom
        } else {
            0.0
        }
    };
    let mut best: Option<(usize, f32)> = None;
    for (i, span) in spans.iter().enumerate() {
        let d = distance(span);
        if best.is_none_or(|(_, b)| d < b) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

/// The selected blocks' copy text in document order, joined by a blank line.
pub fn copy_text(blocks: &[Block], selection: &BlockSelection) -> String {
    let Some(last) = blocks.len().checked_sub(1) else {
        return String::new();
    };
    let range = selection.start().min(last)..=selection.end().min(last);
    blocks[range]
        .iter()
        .map(|b| b.copy.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assistant(text: &str) -> Entry {
        Entry::Assistant {
            text: text.into(),
            streaming: false,
        }
    }

    fn none_expanded(_: usize) -> bool {
        false
    }

    fn blocks(entries: &[Entry], expanded: impl Fn(usize) -> bool) -> Vec<Block> {
        super::blocks(entries, expanded, &BTreeMap::new())
    }

    fn reasoning(text: &str, streaming: bool, clipped: bool) -> Entry {
        Entry::Reasoning {
            text: text.into(),
            live: if streaming {
                text.into()
            } else {
                String::new()
            },
            streaming,
            clipped,
            ended: !streaming,
        }
    }

    fn numbered(prefix: &str, rows: usize) -> String {
        (1..=rows)
            .map(|i| format!("{prefix} {i}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn tool(args: &str, status: ToolStatus, output: Option<(&str, bool)>) -> Entry {
        Entry::Tool {
            id: String::new(),
            tool: "bash".into(),
            summary: "ls".into(),
            call: "ls".into(),
            args: args.into(),
            status,
            ordinal: 0,
            output: output.map(|(text, clipped)| ToolOutput {
                text: text.into(),
                clipped,
            }),
            diff: None,
        }
    }

    #[test]
    fn an_assistant_message_splits_into_paragraphs_and_a_fenced_block() {
        let entries = [assistant(
            "first\nstill first\n\n```rust\nlet a = 1;\n```\n\nlast",
        )];
        let found = blocks(&entries, none_expanded);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].copy, "first\nstill first");
        assert_eq!(found[1].copy, "let a = 1;");
        assert_eq!(found[1].parts[0].text, "```rust\nlet a = 1;\n```");
        assert_eq!(found[2].copy, "last");
    }

    #[test]
    fn a_blank_line_inside_a_fence_does_not_split_it() {
        let found = blocks(&[assistant("```\na\n\nb\n```")], none_expanded);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].copy, "a\n\nb");
    }

    #[test]
    fn an_unterminated_fence_is_one_block() {
        let found = blocks(
            &[assistant("intro\n\n```\nfn main() {\n\n    x")],
            none_expanded,
        );
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].copy, "fn main() {\n\n    x");
    }

    #[test]
    fn entries_that_draw_nothing_yield_no_block() {
        let entries = [Entry::Other("Hologram".into()), assistant("")];
        assert!(blocks(&entries, none_expanded).is_empty());
    }

    #[test]
    fn a_folded_reasoning_card_shows_its_first_five_rows_and_a_marker_with_no_header() {
        let entries = [
            Entry::User("hi".into()),
            reasoning(&numbered("think", 8), false, false),
        ];
        let found = blocks(&entries, none_expanded);
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].entry, 1);
        assert_eq!(found[1].parts.len(), 1);
        assert_eq!(found[1].parts[0].color, ColorTag::Dim);
        let expected = format!("{}\n… +3 rows", numbered("think", 5));
        assert_eq!(found[1].parts[0].text, expected);
        assert_eq!(found[1].copy, expected);
        assert!(found[1].toggles);
    }

    #[test]
    fn an_expanded_reasoning_card_shows_every_row_and_notes_a_clipped_one() {
        let entries = [reasoning(&numbered("think", 8), false, false)];
        let opened = blocks(&entries, |_| true);
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].parts[0].text, numbered("think", 8));
        assert_eq!(opened[0].copy, numbered("think", 8));
        assert!(opened[0].toggles);

        let clipped = [reasoning(&numbered("think", 8), false, true)];
        let opened = blocks(&clipped, |_| true);
        assert_eq!(
            opened[0].parts[0].text,
            format!(
                "{}\n… clipped: only the first and last 32 KiB of the reasoning are kept",
                numbered("think", 8)
            )
        );
        assert_eq!(opened[0].copy, opened[0].parts[0].text);
        assert!(opened[0].toggles);
    }

    #[test]
    fn a_folded_streaming_reasoning_card_shows_its_last_five_rows_without_a_marker() {
        let entries = [reasoning(&numbered("think", 8), true, false)];
        let folded = blocks(&entries, none_expanded);
        assert_eq!(folded.len(), 1);
        let last_five = (4..=8)
            .map(|i| format!("think {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(folded[0].parts[0].text, last_five);
        assert_eq!(folded[0].copy, folded[0].parts[0].text);
        assert!(folded[0].toggles);

        let opened = blocks(&entries, |_| true);
        assert_eq!(opened[0].parts[0].text, numbered("think", 8));
        assert!(opened[0].toggles);
    }

    #[test]
    fn a_reasoning_card_toggles_only_when_it_hides_rows_or_is_clipped() {
        let short = [reasoning(&numbered("think", 5), false, false)];
        assert!(!blocks(&short, none_expanded)[0].toggles);
        let six = [reasoning(&numbered("think", 6), false, false)];
        assert!(blocks(&six, none_expanded)[0].toggles);
        let streaming = [reasoning(&numbered("think", 6), true, false)];
        assert!(blocks(&streaming, none_expanded)[0].toggles);
        let clipped = [reasoning("one row", false, true)];
        let found = blocks(&clipped, none_expanded);
        assert!(found[0].toggles);
        assert_eq!(found[0].parts[0].text, "one row");
        let opened = blocks(&clipped, |_| true);
        assert_eq!(
            opened[0].copy,
            "one row\n… clipped: only the first and last 32 KiB of the reasoning are kept"
        );

        let clipped_output = [tool("", ToolStatus::Done, Some(("one line", true)))];
        let found = blocks(&clipped_output, none_expanded);
        assert!(found[0].toggles);
        let opened = blocks(&clipped_output, |_| true);
        assert_eq!(
            opened[0].copy,
            "[bash] ls - ok\none line\n… clipped: only the first and last 32 KiB of the output are kept"
        );
    }

    #[test]
    fn an_empty_reasoning_entry_yields_no_block_streaming_or_settled() {
        for streaming in [false, true] {
            let entries = [Entry::User("hi".into()), reasoning("", streaming, false)];
            assert_eq!(blocks(&entries, none_expanded).len(), 1);
            assert_eq!(blocks(&entries, |_| true).len(), 1);
        }
    }

    #[test]
    fn a_tool_tail_is_drawn_dim_but_not_copied_and_shifts_no_block() {
        let entries = [
            Entry::Tool {
                id: String::new(),
                tool: "job_output".into(),
                summary: "worker".into(),
                call: "worker".into(),
                args: String::new(),
                status: ToolStatus::Pending,
                ordinal: 0,
                output: None,
                diff: None,
            },
            Entry::User("next".into()),
        ];
        let bare = blocks(&entries, none_expanded);
        let tails = BTreeMap::from([(0, vec!["  : a".to_string(), "  : b".to_string()])]);
        let with = super::blocks(&entries, none_expanded, &tails);
        assert_eq!(with.len(), bare.len());
        let last = with[0].parts.last().expect("a part");
        assert_eq!(last.color, ColorTag::Dim);
        assert_eq!(last.text, "  : a\n  : b");
        assert_eq!(with[0].copy, bare[0].copy);
        assert!(!with[0].copy.contains(": a"));
    }

    #[test]
    fn a_tool_block_holds_the_summary_the_reason_and_six_output_lines() {
        let output: Vec<String> = (1..=9).map(|i| format!("line {i}")).collect();
        let entries = [Entry::Tool {
            id: String::new(),
            tool: "bash".into(),
            summary: "ls".into(),
            call: "ls".into(),
            args: String::new(),
            status: ToolStatus::Failed("exit 1".into()),
            ordinal: 0,
            output: Some(ToolOutput {
                text: output.join("\n"),
                clipped: false,
            }),
            diff: None,
        }];
        let found = blocks(&entries, none_expanded);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].parts.len(), 3);
        assert_eq!(
            found[0].copy,
            "[bash] ls - failed\nexit 1\nline 1\nline 2\nline 3\nline 4\nline 5\nline 6\n… +3 rows"
        );
        assert!(found[0].toggles);
        let opened = blocks(&entries, |_| true);
        assert_eq!(
            opened[0].copy,
            format!(
                "[bash] ls - failed\nexit 1\n{}",
                (1..=9)
                    .map(|i| format!("line {i}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        );
        assert_eq!(opened[0].parts.len(), 3);
    }

    #[test]
    fn a_tool_block_adds_the_first_six_argument_rows_dimmed_and_copied() {
        let args: Vec<String> = (1..=8).map(|i| format!("key{i}: value")).collect();
        let entries = [Entry::Tool {
            id: String::new(),
            tool: "ls".into(),
            summary: "ls".into(),
            call: "ls".into(),
            args: args.join("\n"),
            status: ToolStatus::Done,
            ordinal: 0,
            output: None,
            diff: None,
        }];
        let found = blocks(&entries, none_expanded);
        assert_eq!(found[0].parts.len(), 2);
        assert_eq!(found[0].parts[1].color, ColorTag::Dim);
        assert_eq!(
            found[0].parts[1].text,
            [
                "key1: value",
                "key2: value",
                "key3: value",
                "key4: value",
                "key5: value",
                "key6: value",
                "… +2 rows",
            ]
            .join("\n")
        );
        assert_eq!(
            found[0].copy,
            format!("[ls] ls - ok\n{}", found[0].parts[1].text)
        );
        assert!(found[0].toggles);
        let opened = blocks(&entries, |_| true);
        assert_eq!(opened[0].parts[1].text, args.join("\n"));
        assert!(opened[0].copy.contains("key8: value"));
    }

    #[test]
    fn a_tool_block_without_argument_rows_draws_none() {
        let entries = [Entry::Tool {
            id: String::new(),
            tool: "ls".into(),
            summary: "ls".into(),
            call: "ls".into(),
            args: String::new(),
            status: ToolStatus::Done,
            ordinal: 0,
            output: None,
            diff: None,
        }];
        let found = blocks(&entries, none_expanded);
        assert_eq!(found[0].parts.len(), 1);
        assert_eq!(found[0].copy, "[ls] ls - ok");
        assert!(!found[0].toggles);
    }

    #[test]
    fn a_tool_card_is_foldable_only_when_rows_are_hidden_or_its_output_is_clipped() {
        let six_args = [tool(&numbered("key", 6), ToolStatus::Done, None)];
        assert!(!blocks(&six_args, none_expanded)[0].toggles);
        let six_output = [tool(
            "",
            ToolStatus::Done,
            Some((&numbered("line", 6), false)),
        )];
        assert!(!blocks(&six_output, none_expanded)[0].toggles);
        let seven_args = [tool(&numbered("key", 7), ToolStatus::Done, None)];
        assert!(blocks(&seven_args, none_expanded)[0].toggles);
        let seven_output = [tool(
            "",
            ToolStatus::Done,
            Some((&numbered("line", 7), false)),
        )];
        assert!(blocks(&seven_output, none_expanded)[0].toggles);
    }

    #[test]
    fn a_tool_tail_is_drawn_folded_and_expanded_but_never_copied() {
        let entries = [tool(
            &numbered("key", 8),
            ToolStatus::Done,
            Some((&numbered("line", 8), false)),
        )];
        let tails = BTreeMap::from([(0, vec!["  : a".to_string(), "  : b".to_string()])]);
        for opened in [false, true] {
            let found = super::blocks(&entries, |_| opened, &tails);
            let last = found[0].parts.last().expect("a part");
            assert_eq!(last.text, "  : a\n  : b");
            assert_eq!(last.color, ColorTag::Dim);
            assert!(!found[0].copy.contains(": a"));
        }
    }

    #[test]
    fn a_shell_block_holds_the_command_and_its_output() {
        let entries = [Entry::Shell {
            command: "ls".into(),
            output: "a\n[exit 0]".into(),
            exit_code: Some(0),
        }];
        let found = blocks(&entries, none_expanded);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].copy, "$ ls\na\n[exit 0]");
        assert!(!found[0].toggles);
    }

    #[test]
    fn a_folded_shell_card_keeps_five_rows_and_expands_to_its_whole_output() {
        let output = numbered("line", 8);
        let entries = [Entry::Shell {
            command: "ls".into(),
            output: output.clone(),
            exit_code: Some(0),
        }];
        let folded = blocks(&entries, none_expanded);
        assert_eq!(folded[0].parts.len(), 2);
        assert_eq!(
            folded[0].copy,
            format!("$ ls\n{}\n… +3 rows", numbered("line", 5))
        );
        assert!(folded[0].toggles);
        let opened = blocks(&entries, |_| true);
        assert_eq!(opened[0].copy, format!("$ ls\n{output}"));
        assert!(opened[0].toggles);
        let five = [Entry::Shell {
            command: "ls".into(),
            output: numbered("line", 5),
            exit_code: Some(0),
        }];
        assert!(!blocks(&five, none_expanded)[0].toggles);
    }

    #[test]
    fn every_card_yields_the_same_blocks_folded_and_expanded() {
        let entries = [
            Entry::User("hi".into()),
            reasoning(&numbered("think", 8), false, false),
            tool(
                &numbered("key", 8),
                ToolStatus::Done,
                Some((&numbered("line", 8), false)),
            ),
            Entry::Shell {
                command: "ls".into(),
                output: numbered("line", 8),
                exit_code: Some(0),
            },
        ];
        let folded = blocks(&entries, none_expanded);
        let opened = blocks(&entries, |_| true);
        assert_eq!(folded.len(), 4);
        assert_eq!(opened.len(), 4);
        let entries_of = |found: &[Block]| found.iter().map(|b| b.entry).collect::<Vec<_>>();
        assert_eq!(entries_of(&folded), [0, 1, 2, 3]);
        assert_eq!(entries_of(&opened), [0, 1, 2, 3]);
    }

    #[test]
    fn what_is_drawn_differs_from_what_is_copied_where_it_is_decorated() {
        let entries = [
            Entry::User("hi".into()),
            Entry::Error("bad".into()),
            Entry::Attachment("notes.txt".into()),
        ];
        let found = blocks(&entries, none_expanded);
        assert_eq!(found[0].parts[0].text, "> hi");
        assert_eq!(found[0].copy, "hi");
        assert_eq!(found[1].parts[0].text, "! bad");
        assert_eq!(found[1].copy, "bad");
        assert_eq!(found[2].copy, "notes.txt");
    }

    #[test]
    fn copy_text_joins_blocks_with_a_blank_line_in_document_order() {
        let found = blocks(
            &[assistant("one\n\n```\ncode\n```\n\nthree")],
            none_expanded,
        );
        let mut selection = BlockSelection::new(2);
        selection.extend_to(0);
        assert_eq!(copy_text(&found, &selection), "one\n\ncode\n\nthree");
        assert_eq!(copy_text(&found, &BlockSelection::new(1)), "code");
        assert_eq!(copy_text(&[], &BlockSelection::new(0)), "");
    }

    #[test]
    fn extending_and_dragging_a_handle_keep_the_range_ordered() {
        let mut selection = BlockSelection::new(3);
        selection.extend_to(5);
        assert_eq!(selection.range(), 3..=5);
        selection.extend_to(1);
        assert_eq!(selection.range(), 1..=3);

        let mut selection = BlockSelection::new(2);
        selection.extend_to(4);
        assert!(selection.move_handle(true, 3));
        assert_eq!(selection.range(), 3..=4);
        // The start handle dragged past the end becomes the end.
        assert!(!selection.move_handle(true, 6));
        assert_eq!(selection.range(), 4..=6);
        assert!(selection.move_handle(false, 1));
        assert_eq!(selection.range(), 1..=4);
    }

    #[test]
    fn clamp_shrinks_to_the_new_length_and_reports_empty() {
        let mut selection = BlockSelection::new(2);
        selection.extend_to(7);
        assert!(selection.clamp(4));
        assert_eq!(selection.range(), 2..=3);
        assert!(!selection.clamp(0));
    }

    #[test]
    fn block_at_resolves_inside_in_gaps_and_past_the_ends() {
        let spans = [(10.0, 20.0), (30.0, 50.0), (60.0, 70.0)];
        assert_eq!(block_at(&spans, 40.0), Some(1));
        assert_eq!(block_at(&spans, 22.0), Some(0));
        assert_eq!(block_at(&spans, 27.0), Some(1));
        assert_eq!(block_at(&spans, 0.0), Some(0));
        assert_eq!(block_at(&spans, 500.0), Some(2));
        assert_eq!(block_at(&[], 5.0), None);
    }
}
