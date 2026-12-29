//! The change an `edit`, `write`, `notebook_edit` or `memory` call would make, as the approval
//! prompt shows it. Display only: nothing here reaches a decision, the guardian, a hook or the
//! ledger.

use std::path::Path;

use crate::tools::scope::Scope;
use rig_core::redact;
use rig_core::tool::{FileChange, HunkLine};
use rig_tools::Replacement;
use rig_tools::edit::apply;
use rig_tools::fs::file_change;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::memory;
use crate::core::memory_tool;

/// Files larger than this get no preview, far below what the tools themselves read.
pub const PREVIEW_MAX_BYTES: u64 = 1024 * 1024;

/// Most diff rows a preview carries; the rest is counted in `hidden`.
pub const PREVIEW_MAX_LINES: usize = 200;

/// Most bytes of a call's argument rows kept, like a tool result.
pub const ARG_KEEP_BYTES: usize = 64 * 1024;

const ARG_CLIPPED_ROW: &str = "… clipped: only the start and end of the arguments are kept";

const TAB_WIDTH: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffKind {
    Context,
    Added,
    Removed,
    /// Where lines between two hunks are left out.
    Gap,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub old_no: Option<usize>,
    pub new_no: Option<usize>,
    /// One line, safe to paint: no control characters, credential-shaped text redacted.
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffPreview {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<DiffLine>,
    /// Changed lines left out of `lines` by the cap.
    pub hidden: usize,
}

/// The diff `tool` would make with `args`, or `None` when there is nothing to show: another
/// tool, a file that cannot be read as UTF-8 within the limit, or edits the tool itself
/// would refuse. `memory_root` locates the note a `memory` call would write; a path outside
/// every root resolves the way the tool opens it, so an approved external write keeps its
/// review surface.
pub fn preview(
    tool: &str,
    args: &Value,
    scope: &Scope,
    memory_root: Option<&Path>,
) -> Option<DiffPreview> {
    if tool == "memory" {
        return memory_preview(args, memory_root);
    }
    if !matches!(tool, "edit" | "write" | "notebook_edit") {
        return None;
    }
    let path = args.get("path")?.as_str()?;
    let (_, resolved) = match scope.find(path) {
        Ok(found) => found,
        Err(_) => (0, scope.resolved(path)),
    };
    let before = read_text(&resolved);
    let change = match tool {
        "edit" => {
            let edits: Vec<Replacement> =
                serde_json::from_value(args.get("edits")?.clone()).ok()?;
            let applied = apply(path, &before.ok()??, &edits).ok()?;
            applied.change
        }
        "notebook_edit" => {
            let cell = crate::tools::notebook::cell_change(&before.ok()??, args)?;
            file_change(
                path,
                Some(cell.before.as_deref().unwrap_or("")),
                Some(cell.after.as_deref().unwrap_or("")),
            )
        }
        _ => {
            let content = args.get("content")?.as_str()?;
            if content.len() as u64 > PREVIEW_MAX_BYTES {
                return None;
            }
            file_change(path, before.ok()?.as_deref(), Some(content))
        }
    };
    from_change(path, &change)
}

/// The diff a `memory` call makes to its note's topic file, or `None` when there is nothing
/// to show: no memory root, a missing argument, or arguments the save itself would refuse.
/// The topic file already on disk is the `before`; a first save has no file, so the whole
/// note renders as added lines, `args.content` standing in for the file the call will write.
fn memory_preview(args: &Value, memory_root: Option<&Path>) -> Option<DiffPreview> {
    let root = memory_root?;
    let topic = args.get("topic")?.as_str()?;
    let content = args.get("content")?.as_str()?;
    if content.len() as u64 > PREVIEW_MAX_BYTES {
        return None;
    }
    // The checks the save itself runs first, so a call execution would refuse shows no
    // preview: the tool's argument validation (blank, multiline or overlong topic,
    // oversized content) and the store's topic validation in `memory::validate_topic`
    // (unsluggable, reserved names, Markdown link delimiters).
    memory_tool::validate(&memory_tool::MemoryArgs {
        topic: topic.to_string(),
        content: content.to_string(),
    })
    .ok()?;
    memory::validate_topic(topic).ok()?;
    let file = memory::slug(topic)?;
    let before = read_text(&root.join(&file)).ok()?;
    let change = file_change(&file, before.as_deref(), Some(content));
    from_change(&file, &change)
}

/// `Ok(None)` for a file that does not exist; `Err` for one that cannot be shown.
fn read_text(path: &std::path::Path) -> Result<Option<String>, ()> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    if !meta.is_file() || meta.len() > PREVIEW_MAX_BYTES {
        return Err(());
    }
    let bytes = std::fs::read(path).map_err(|_| ())?;
    String::from_utf8(bytes).map(Some).map_err(|_| ())
}

fn from_change(path: &str, change: &FileChange) -> Option<DiffPreview> {
    if change.hunks.is_empty() {
        return None;
    }
    let mut lines = Vec::new();
    let mut hidden = 0;
    for (i, hunk) in change.hunks.iter().enumerate() {
        let mut rows = Vec::new();
        if i > 0 {
            rows.push(DiffLine {
                kind: DiffKind::Gap,
                old_no: None,
                new_no: None,
                text: "⋯".to_string(),
            });
        }
        let (mut old, mut new) = (hunk.old.start, hunk.new.start);
        for line in &hunk.lines {
            let text = sanitize(line.text());
            rows.push(match line {
                HunkLine::Same(_) => {
                    let row = DiffLine {
                        kind: DiffKind::Context,
                        old_no: Some(old),
                        new_no: Some(new),
                        text,
                    };
                    old += 1;
                    new += 1;
                    row
                }
                HunkLine::Removed(_) => {
                    old += 1;
                    DiffLine {
                        kind: DiffKind::Removed,
                        old_no: Some(old - 1),
                        new_no: None,
                        text,
                    }
                }
                HunkLine::Added(_) => {
                    new += 1;
                    DiffLine {
                        kind: DiffKind::Added,
                        old_no: None,
                        new_no: Some(new - 1),
                        text,
                    }
                }
            });
        }
        for row in rows {
            if lines.len() < PREVIEW_MAX_LINES {
                lines.push(row);
            } else if matches!(row.kind, DiffKind::Added | DiffKind::Removed) {
                hidden += 1;
            }
        }
    }
    Some(DiffPreview {
        path: sanitize(path),
        added: change.added,
        removed: change.removed,
        lines,
        hidden,
    })
}

/// Multi-line text made safe to paint, line by line: of a line redrawn with `\r` (a progress
/// meter) only the last drawing is kept, as a terminal would show it; the rest is as `sanitize`.
/// Line breaks are kept.
pub fn display_text(raw: &str) -> String {
    raw.split('\n')
        .map(|line| {
            let line = line.trim_end_matches('\r');
            sanitize(line.rsplit('\r').next().unwrap_or(line))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The head and tail `clip_middle` keeps of `safe`, or `None` when the whole string fits.
pub fn clip_bounds(safe: &str, keep: usize) -> Option<(usize, usize)> {
    let half = keep / 2;
    if safe.len() <= keep {
        return None;
    }
    let mut head = half;
    while !safe.is_char_boundary(head) {
        head -= 1;
    }
    head = safe[..head].rfind('\n').unwrap_or(head);
    let mut tail = safe.len() - half;
    while !safe.is_char_boundary(tail) {
        tail += 1;
    }
    tail = safe[tail..].find('\n').map_or(tail, |i| tail + i + 1);
    Some((head, tail))
}

/// `safe` clipped to its head and tail at `keep` bytes, on line boundaries; `clipped` says
/// whether anything was dropped. `safe` must already be redacted: a cut can leave a credential
/// prefix nothing recognises.
pub fn clip_middle(safe: String, keep: usize) -> (String, bool) {
    let Some((head, tail)) = clip_bounds(&safe, keep) else {
        return (safe, false);
    };
    (format!("{}\n{}", &safe[..head], &safe[tail..]), true)
}

/// The arguments of a call as `key: value` rows, one per top-level entry whose key `shown` does
/// not name: a string value printed raw (so a Windows path stays readable), any other value as
/// compact JSON. Every row is made safe to paint with `display_text` (control characters blanked,
/// credential-shaped text redacted); the joined rows are clipped with `clip_middle` at
/// `ARG_KEEP_BYTES`, and a clipped result ends with the row
/// `… clipped: only the start and end of the arguments are kept`. Empty for a non-object.
pub fn arg_rows(args: &Value, shown: &[&str]) -> String {
    let Value::Object(map) = args else {
        return String::new();
    };
    let rows: Vec<String> = map
        .iter()
        .filter(|(key, _)| !shown.contains(&key.as_str()))
        .map(|(key, value)| {
            let value = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            display_text(&format!("{key}: {value}"))
        })
        .collect();
    let (rows, clipped) = clip_middle(rows.join("\n"), ARG_KEEP_BYTES);
    if clipped {
        format!("{rows}\n{ARG_CLIPPED_ROW}")
    } else {
        rows
    }
}

/// One line with its ending dropped, tabs expanded and every other control character blanked, so
/// file content cannot drive the terminal; credential-shaped text is redacted.
fn sanitize(raw: &str) -> String {
    let raw = raw.trim_end_matches(['\n', '\r']);
    let mut out = String::with_capacity(raw.len());
    let mut column = 0;
    for c in raw.chars() {
        match c {
            '\t' => {
                let fill = TAB_WIDTH - column % TAB_WIDTH;
                out.extend(std::iter::repeat_n(' ', fill));
                column += fill;
            }
            c if c.is_control() => {
                out.push(' ');
                column += 1;
            }
            c => {
                out.push(c);
                column += 1;
            }
        }
    }
    redact::text(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn setup() -> (tempfile::TempDir, Scope) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        (dir, Scope::new(root, []))
    }

    fn put(dir: &tempfile::TempDir, name: &str, content: &[u8]) {
        std::fs::write(dir.path().join(name), content).unwrap();
    }

    fn prev(tool: &str, args: &Value, scope: &Scope) -> Option<DiffPreview> {
        preview(tool, args, scope, None)
    }

    fn kinds(p: &DiffPreview, kind: DiffKind) -> Vec<(Option<usize>, Option<usize>, &str)> {
        p.lines
            .iter()
            .filter(|l| l.kind == kind)
            .map(|l| (l.old_no, l.new_no, l.text.as_str()))
            .collect()
    }

    fn edit(path: &str, pairs: &[(&str, &str)]) -> Value {
        let edits: Vec<Value> = pairs
            .iter()
            .map(|(o, n)| json!({"old_text": o, "new_text": n}))
            .collect();
        json!({"path": path, "edits": edits})
    }

    #[test]
    fn single_edit_has_numbers_and_counts() {
        let (dir, scope) = setup();
        put(&dir, "a.txt", b"one\ntwo\nthree\nfour\n");
        let p = prev("edit", &edit("a.txt", &[("two", "2")]), &scope).unwrap();
        assert_eq!((p.added, p.removed, p.hidden), (1, 1, 0));
        assert_eq!(kinds(&p, DiffKind::Removed), [(Some(2), None, "two")]);
        assert_eq!(kinds(&p, DiffKind::Added), [(None, Some(2), "2")]);
        assert_eq!(p.lines[0].text, "one");
        assert_eq!((p.lines[0].old_no, p.lines[0].new_no), (Some(1), Some(1)));
    }

    #[test]
    fn distant_edits_are_separated_by_a_gap() {
        let (dir, scope) = setup();
        let text: String = (1..=30).map(|n| format!("l{n}\n")).collect();
        put(&dir, "a.txt", text.as_bytes());
        let args = edit("a.txt", &[("l2\n", "L2\n"), ("l28\n", "L28\n")]);
        let p = prev("edit", &args, &scope).unwrap();
        assert_eq!((p.added, p.removed), (2, 2));
        assert_eq!(
            p.lines.iter().filter(|l| l.kind == DiffKind::Gap).count(),
            1
        );
        assert_eq!(kinds(&p, DiffKind::Added)[1], (None, Some(28), "L28"));
    }

    #[test]
    fn replace_all_shows_every_match() {
        let (dir, scope) = setup();
        put(&dir, "a.txt", b"x\nfoo\ny\nfoo\n");
        let args = json!({"path": "a.txt", "edits": [
            {"old_text": "foo", "new_text": "bar", "replace_all": true}]});
        let p = prev("edit", &args, &scope).unwrap();
        assert_eq!((p.added, p.removed), (2, 2));
    }

    #[test]
    fn write_over_an_existing_file() {
        let (dir, scope) = setup();
        put(&dir, "a.txt", b"a\nb\n");
        let args = json!({"path": "a.txt", "content": "a\nc\n"});
        let p = prev("write", &args, &scope).unwrap();
        assert_eq!(kinds(&p, DiffKind::Removed), [(Some(2), None, "b")]);
        assert_eq!(kinds(&p, DiffKind::Added), [(None, Some(2), "c")]);
    }

    #[test]
    fn write_creating_a_file_is_all_added() {
        let (_dir, scope) = setup();
        let args = json!({"path": "new.txt", "content": "a\nb\n"});
        let p = prev("write", &args, &scope).unwrap();
        assert_eq!((p.added, p.removed), (2, 0));
        assert!(p.lines.iter().all(|l| l.kind == DiffKind::Added));
    }

    #[test]
    fn nothing_to_show_gives_none() {
        let (dir, scope) = setup();
        put(&dir, "a.txt", b"one\n");
        put(&dir, "bin.dat", b"a\xff");
        let mut big = vec![b'a'; PREVIEW_MAX_BYTES as usize];
        big.push(b'Z');
        put(&dir, "big.txt", &big);
        let ok = edit("a.txt", &[("one", "1")]);
        assert!(prev("read", &ok, &scope).is_none());
        assert!(prev("edit", &edit("missing.txt", &[("a", "b")]), &scope).is_none());
        assert!(
            prev(
                "edit",
                &edit("/nonexistent-fontaine-eval/hostname", &[("a", "b")]),
                &scope
            )
            .is_none()
        );
        assert!(prev("edit", &edit("bin.dat", &[("a", "b")]), &scope).is_none());
        assert!(prev("edit", &edit("big.txt", &[("Z", "Y")]), &scope).is_none());
        assert!(prev("edit", &edit("a.txt", &[("absent", "b")]), &scope).is_none());
        assert!(prev("edit", &edit("a.txt", &[("one", "one")]), &scope).is_none());
        assert!(prev("edit", &json!({"path": "a.txt"}), &scope).is_none());
        let outside = json!({"path": "/nonexistent-fontaine-eval/hostname", "content": ""});
        assert!(prev("write", &outside, &scope).is_none());
        let huge = "x".repeat(PREVIEW_MAX_BYTES as usize + 1);
        assert!(prev("write", &json!({"path": "a.txt", "content": huge}), &scope).is_none());
    }

    #[test]
    fn escapes_are_blanked_and_secrets_redacted() {
        let (dir, scope) = setup();
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJ";
        put(
            &dir,
            "a.txt",
            format!("\x1b[31mred\x07\nkey {key}\n\tx\n").as_bytes(),
        );
        let p = prev("edit", &edit("a.txt", &[("\tx", "\ty")]), &scope).unwrap();
        for line in &p.lines {
            assert!(!line.text.chars().any(char::is_control), "{:?}", line.text);
            assert!(!line.text.contains("abcdefghijklmnopqrstuvwxyz0123456789"));
        }
        assert_eq!(p.lines[0].text, " [31mred ");
        assert_eq!(p.lines.last().unwrap().text, "    y");
    }

    #[test]
    fn display_text_keeps_lines_and_makes_each_safe() {
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJ";
        let raw = format!("a\tb\n\x1b[2Jx\x07\n10%\r50%\r100%\r\nkey {key}\n");
        let out = display_text(&raw);
        let lines: Vec<&str> = out.split('\n').collect();
        assert_eq!(lines[0], "a   b");
        assert_eq!(lines[1], " [2Jx ");
        assert_eq!(lines[2], "100%");
        assert!(!lines[3].contains("abcdefghijklmnopqrstuvwxyz0123456789"));
        assert_eq!(lines[4], "");
        assert!(!out.chars().any(|c| c.is_control() && c != '\n'));
    }

    #[test]
    fn crlf_cr_and_bom_files_preview() {
        let (dir, scope) = setup();
        put(&dir, "a.txt", b"\xef\xbb\xbfone\r\ntwo\r\nthree\r\n");
        let p = prev("edit", &edit("a.txt", &[("two", "2")]), &scope).unwrap();
        assert_eq!(kinds(&p, DiffKind::Added), [(None, Some(2), "2")]);
        put(&dir, "b.txt", b"x\ry\n");
        let args = json!({"path": "b.txt", "content": "x\rz\n"});
        let p = prev("write", &args, &scope).unwrap();
        assert!(p.lines.iter().all(|l| !l.text.contains('\r')));
    }

    #[test]
    fn long_diffs_are_capped_and_the_rest_counted() {
        let (_dir, scope) = setup();
        let content: String = (0..300).map(|n| format!("line {n}\n")).collect();
        let args = json!({"path": "new.txt", "content": content});
        let p = prev("write", &args, &scope).unwrap();
        assert_eq!(p.lines.len(), PREVIEW_MAX_LINES);
        assert_eq!(p.added, 300);
        assert_eq!(p.hidden, 100);
    }

    #[test]
    fn an_external_edit_previews_the_resolved_targets_diff() {
        let (dir, scope) = setup();
        let ext = tempfile::tempdir().unwrap();
        let outside = ext.path().canonicalize().unwrap().join("x.txt");
        std::fs::write(&outside, "one\ntwo\n").unwrap();
        let p = prev(
            "edit",
            &edit(outside.to_str().unwrap(), &[("two", "2")]),
            &scope,
        )
        .unwrap();
        assert_eq!((p.added, p.removed), (1, 1));
        assert_eq!(kinds(&p, DiffKind::Removed), [(Some(2), None, "two")]);
        // The external file is untouched: the preview only reads.
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "one\ntwo\n");
        drop(ext);
        drop(dir);
    }

    #[test]
    fn notebook_edit_previews_the_cell_source_change() {
        let (dir, scope) = setup();
        let nb = r#"{"cells":[{"cell_type":"code","id":"a","metadata":{},"outputs":[],"execution_count":null,"source":["x = 1\n","y = 2"]}],"metadata":{},"nbformat":4,"nbformat_minor":5}"#;
        put(&dir, "n.ipynb", nb.as_bytes());
        let args = json!({"path": "n.ipynb", "cell_id": "a", "new_source": "x = 1\ny = 3"});
        let p = prev("notebook_edit", &args, &scope).unwrap();
        assert_eq!(kinds(&p, DiffKind::Removed), [(Some(2), None, "y = 2")]);
        assert_eq!(kinds(&p, DiffKind::Added), [(None, Some(2), "y = 3")]);
        let missing = json!({"path": "n.ipynb", "cell_id": "ghost", "new_source": "x"});
        assert!(prev("notebook_edit", &missing, &scope).is_none());
        assert!(prev("notebook_edit", &json!({"path": "a.txt"}), &scope).is_none());
    }

    fn memory(dir: &tempfile::TempDir, args: Value) -> Option<DiffPreview> {
        let scope = Scope::new(dir.path().to_path_buf(), []);
        preview("memory", &args, &scope, Some(dir.path()))
    }

    #[test]
    fn a_first_memory_save_is_all_added_from_the_args_content() {
        let dir = tempfile::tempdir().unwrap();
        let args = json!({"topic": "Commands", "content": "# Commands\n\n- `cargo test`\n"});
        let p = memory(&dir, args).unwrap();
        assert_eq!(p.path, "commands.md");
        assert_eq!((p.added, p.removed, p.hidden), (3, 0, 0));
        assert!(p.lines.iter().all(|l| l.kind == DiffKind::Added));
        // The store is untouched: the preview only reads.
        assert!(!dir.path().join("commands.md").exists());
    }

    #[test]
    fn a_memory_save_over_an_existing_note_previews_the_files_diff() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("commands.md"),
            "# Commands\n\n- `cargo test`\n",
        )
        .unwrap();
        let args = json!({"topic": "Commands", "content": "# Commands\n\n- `cargo clippy`\n"});
        let p = memory(&dir, args).unwrap();
        assert_eq!((p.added, p.removed), (1, 1));
        assert_eq!(
            kinds(&p, DiffKind::Removed),
            [(Some(3), None, "- `cargo test`")]
        );
        assert_eq!(
            kinds(&p, DiffKind::Added),
            [(None, Some(3), "- `cargo clippy`")]
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("commands.md")).unwrap(),
            "# Commands\n\n- `cargo test`\n"
        );
    }

    #[test]
    fn a_long_memory_note_is_capped_and_the_rest_counted() {
        let dir = tempfile::tempdir().unwrap();
        let content: String = (0..300).map(|n| format!("note {n}\n")).collect();
        let p = memory(&dir, json!({"topic": "Log", "content": content})).unwrap();
        assert_eq!(p.lines.len(), PREVIEW_MAX_LINES);
        assert_eq!(p.added, 300);
        assert_eq!(p.hidden, 100);
    }

    #[test]
    fn memory_previews_sanitize_and_refuse_like_the_other_tools() {
        let dir = tempfile::tempdir().unwrap();
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJ";
        let args = json!({"topic": "Keys", "content": format!("\x1b[31mred\nkey {key}\n")});
        let p = memory(&dir, args).unwrap();
        for line in &p.lines {
            assert!(!line.text.chars().any(char::is_control), "{:?}", line.text);
            assert!(!line.text.contains("abcdefghijklmnopqrstuvwxyz0123456789"));
        }
        assert_eq!(p.lines[0].text, " [31mred");
        // Nothing to show: no memory root, missing arguments, a topic the save refuses.
        let args = json!({"topic": "Commands", "content": "x"});
        let scope = Scope::new(dir.path().to_path_buf(), []);
        assert!(preview("memory", &args, &scope, None).is_none());
        assert!(memory(&dir, json!({"topic": "Commands"})).is_none());
        assert!(memory(&dir, json!({"content": "x"})).is_none());
        assert!(memory(&dir, json!({"topic": "!!!", "content": "x"})).is_none());
        assert!(memory(&dir, json!({"topic": "MEMORY", "content": "x"})).is_none());
    }

    #[test]
    fn a_memory_call_the_save_would_refuse_gets_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        // The tool's argument validation: blank, multiline or overlong topic, oversized
        // content (still below the preview's own byte cap).
        assert!(memory(&dir, json!({"topic": "  ", "content": "x"})).is_none());
        assert!(memory(&dir, json!({"topic": "two\nlines", "content": "x"})).is_none());
        assert!(
            memory(&dir, json!({"topic": "x".repeat(crate::core::memory_tool::MAX_TOPIC_CHARS + 1), "content": "x"}))
                .is_none()
        );
        assert!(
            memory(&dir, json!({"topic": "x", "content": "x".repeat(crate::core::memory_tool::MAX_CONTENT_BYTES + 1)}))
                .is_none()
        );
        // The store's topic validation: reserved device names, a trailing backslash, a
        // Markdown link delimiter.
        assert!(memory(&dir, json!({"topic": "CON", "content": "x"})).is_none());
        assert!(memory(&dir, json!({"topic": "Commands\\", "content": "x"})).is_none());
        assert!(memory(&dir, json!({"topic": "a]b", "content": "x"})).is_none());
    }

    #[test]
    fn arg_rows_prints_strings_raw_and_other_values_as_json_in_order() {
        let args = json!({
            "cwd": r"C:\work\proj",
            "timeout_secs": 300,
            "hidden": true,
            "tags": ["a", 2],
            "options": { "nested": [1] },
            "command": "cargo build",
        });
        let rows = arg_rows(&args, &["command"]);
        let expected = [
            r"cwd: C:\work\proj",
            "timeout_secs: 300",
            "hidden: true",
            r#"tags: ["a",2]"#,
            r#"options: {"nested":[1]}"#,
        ]
        .join("\n");
        assert_eq!(rows, expected);
        assert_eq!(
            arg_rows(&args, &["command", "cwd"]),
            [
                "timeout_secs: 300",
                "hidden: true",
                r#"tags: ["a",2]"#,
                r#"options: {"nested":[1]}"#,
            ]
            .join("\n")
        );
    }

    #[test]
    fn arg_rows_keeps_multiline_values_as_continuation_rows() {
        let args = json!({"command": "echo one\necho two", "cwd": "/w"});
        assert_eq!(arg_rows(&args, &[]), "command: echo one\necho two\ncwd: /w");
    }

    #[test]
    fn arg_rows_blanks_control_characters_and_redacts_credentials() {
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJ";
        let args = json!({"note": format!("\x1b[31mred\x07 {key}")});
        let rows = arg_rows(&args, &[]);
        assert!(
            !rows.chars().any(|c| c.is_control() && c != '\n'),
            "{rows:?}"
        );
        assert!(
            !rows.contains("abcdefghijklmnopqrstuvwxyz0123456789"),
            "{rows}"
        );
    }

    #[test]
    fn arg_rows_clips_to_head_and_tail_with_the_notice_row() {
        let body = format!("start\n{}\nend", "x\n".repeat(ARG_KEEP_BYTES));
        let args = json!({"body": body});
        let rows = arg_rows(&args, &[]);
        assert!(rows.starts_with("body: start\n"), "{:?}", &rows[..40]);
        assert!(rows.contains("\nend\n"), "{:?}", &rows[rows.len() - 80..]);
        assert!(
            rows.ends_with("\n… clipped: only the start and end of the arguments are kept"),
            "{:?}",
            &rows[rows.len() - 100..]
        );
        assert!(
            rows.len() <= ARG_KEEP_BYTES + 1 + ARG_CLIPPED_ROW.len() + 1,
            "{}",
            rows.len()
        );
    }

    #[test]
    fn arg_rows_is_empty_for_a_non_object_or_all_keys_shown() {
        assert_eq!(arg_rows(&json!(null), &[]), "");
        assert_eq!(arg_rows(&json!([1, 2]), &[]), "");
        assert_eq!(arg_rows(&json!("text"), &[]), "");
        assert_eq!(arg_rows(&json!({}), &[]), "");
        assert_eq!(arg_rows(&json!({"path": "a"}), &["path"]), "");
    }

    #[test]
    fn clip_middle_keeps_the_head_and_tail_at_the_given_bound() {
        let text = "head\nmid\ntail";
        let (kept, clipped) = clip_middle(text.to_string(), 8);
        assert!(clipped);
        assert!(
            kept.starts_with("head") && kept.ends_with("tail"),
            "{kept:?}"
        );
        assert!(!kept.contains("mid"), "{kept:?}");
        assert_eq!(
            clip_middle(text.to_string(), 100),
            (text.to_string(), false)
        );
    }
}
