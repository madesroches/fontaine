//! The transcript view: every entry of the shown conversation in its full form, scrolled in the
//! live area. Settled lines are in the terminal's scrollback and cannot be redrawn, so the view
//! renders from the in-memory entries and leaves scrollback alone.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use fontaine_sdk::core::keybindings::TuiAction;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use crate::theme::Theme;
use crate::transcript::{Transcript, VerboseRender};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranscriptKey {
    None,
    Close,
}

/// What the cached lines were rendered from. A change in any part makes them stale.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheKey {
    width: usize,
    viewing: Option<String>,
    changes: u64,
    entries: usize,
    /// Streaming text grows without an event of its own on the counter's other paths.
    last_len: usize,
    show_reasoning: bool,
    folded_changes: u64,
    theme: Theme,
}

/// A scroll position the next `window` call works out against the fresh render, since drawing
/// cannot write the plain `scroll`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pending {
    #[default]
    None,
    /// One page above the end.
    PageBack,
    /// The focused card's first row, and its whole span when it fits.
    Reveal,
    /// The card keeps its first row this many rows below the top, as before a fold.
    Anchor(usize, isize),
}

#[derive(Default)]
pub struct TranscriptView {
    /// First visible row while not following.
    scroll: Cell<usize>,
    /// How far the lines can scroll, as last drawn.
    max_scroll: Cell<usize>,
    /// Rows the body had at the last draw, for the page keys.
    page: Cell<usize>,
    /// Pinned to the last row: content that grows keeps the tail in view. Drawing cannot write
    /// `scroll`, so the pin is a flag that the window computation resolves.
    follow: Cell<bool>,
    pending: Cell<Pending>,
    /// The card the card keys act on, by card number; clamped when the transcript shrinks.
    focus: Cell<Option<usize>>,
    /// Cards shown in their folded form; empty at open, so every card starts whole.
    folded: RefCell<HashSet<usize>>,
    /// Bumped by every fold or unfold, so the cache can tell its lines are stale.
    folded_changes: u64,
    /// Opened by `scroll_back`: PgDn at the bottom closes the view again.
    close_at_bottom: bool,
    cache: RefCell<Option<(CacheKey, VerboseRender)>>,
    #[cfg(test)]
    renders: Cell<usize>,
}

impl TranscriptView {
    /// Opens pinned to the tail, where the conversation currently is.
    pub fn new() -> TranscriptView {
        TranscriptView {
            follow: Cell::new(true),
            ..TranscriptView::default()
        }
    }

    /// Opens with card number `card` focused and in view.
    pub fn focus_latest(card: usize) -> TranscriptView {
        let view = TranscriptView::new();
        view.focus.set(Some(card));
        view.pending.set(Pending::Reveal);
        view
    }

    /// Opens one page above the end, which PgDn closes again once it is back at the bottom.
    pub fn page_back() -> TranscriptView {
        let mut view = TranscriptView::new();
        view.pending.set(Pending::PageBack);
        view.close_at_bottom = true;
        view
    }

    pub fn following(&self) -> bool {
        self.follow.get()
    }

    /// The row the window starts at, as last drawn.
    fn top(&self) -> usize {
        if self.follow.get() {
            self.max_scroll.get()
        } else {
            self.scroll.get().min(self.max_scroll.get())
        }
    }

    fn card_count(&self) -> usize {
        self.cache
            .borrow()
            .as_ref()
            .map_or(0, |(_, render)| render.cards.len())
    }

    /// The focused card, clamped to the cards as last drawn.
    fn focused(&self) -> Option<usize> {
        let last = self.card_count().checked_sub(1)?;
        self.focus.get().map(|focus| focus.min(last))
    }

    /// `mapped` is the action the keymap gives the key, so a rebound `transcript` key closes
    /// the view. Ctrl-C is routed by the app before it gets here.
    pub fn handle_key(&mut self, key: KeyEvent, mapped: Option<TuiAction>) -> TranscriptKey {
        if mapped == Some(TuiAction::Transcript) {
            return TranscriptKey::Close;
        }
        // Before the key code: Alt+PgUp is a PgUp to the arms below, and must move focus, not page.
        match mapped {
            Some(TuiAction::CardPrevious) => {
                self.move_focus(false);
                return TranscriptKey::None;
            }
            Some(TuiAction::CardNext) => {
                self.move_focus(true);
                return TranscriptKey::None;
            }
            _ => {}
        }
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let page = self.page.get().saturating_sub(1).max(1);
        match key.code {
            KeyCode::Esc => return TranscriptKey::Close,
            KeyCode::Char('q') if plain => return TranscriptKey::Close,
            KeyCode::Char('[') if plain => self.move_focus(false),
            KeyCode::Char(']') if plain => self.move_focus(true),
            KeyCode::Enter | KeyCode::Char(' ') if plain => self.toggle_fold(),
            KeyCode::Up => self.scroll_to(self.top().saturating_sub(1)),
            KeyCode::Down => self.scroll_to(self.top() + 1),
            KeyCode::PageUp => self.scroll_to(self.top().saturating_sub(page)),
            KeyCode::PageDown => {
                if self.close_at_bottom && self.top() >= self.max_scroll.get() {
                    return TranscriptKey::Close;
                }
                self.scroll_to(self.top() + page);
            }
            KeyCode::Home => self.scroll_to(0),
            KeyCode::End => self.scroll_to(usize::MAX),
            _ => {}
        }
        TranscriptKey::None
    }

    /// Focuses the next or previous card; with no focus, either starts from the last one.
    fn move_focus(&mut self, forward: bool) {
        let Some(last) = self.card_count().checked_sub(1) else {
            return;
        };
        let to = match self.focused() {
            None => last,
            Some(at) if forward => (at + 1).min(last),
            Some(at) => at.saturating_sub(1),
        };
        self.focus.set(Some(to));
        self.pending.set(Pending::Reveal);
    }

    /// Folds the focused card, or unfolds it, keeping its first row where it was.
    fn toggle_fold(&mut self) {
        let Some(card) = self.focused() else {
            return;
        };
        let Some(start) = self
            .cache
            .borrow()
            .as_ref()
            .and_then(|(_, render)| render.cards.get(card).map(|span| span.start))
        else {
            return;
        };
        let offset = start as isize - self.top() as isize;
        let mut folded = self.folded.borrow_mut();
        if !folded.remove(&card) {
            folded.insert(card);
        }
        drop(folded);
        self.folded_changes += 1;
        self.pending.set(Pending::Anchor(card, offset));
    }

    /// Moves the window to row `top`, clamped; reaching the bottom resumes following, and
    /// anything above it stops.
    fn scroll_to(&mut self, top: usize) {
        self.place(top);
    }

    fn place(&self, top: usize) {
        let max = self.max_scroll.get();
        self.scroll.set(top.min(max));
        self.follow.set(top >= max);
    }

    /// The rows to draw in a body of `rows`: the cached full rendering, rebuilt when what it
    /// was rendered from changed, sliced to the window.
    pub fn window(
        &self,
        transcript: &Transcript,
        viewing: Option<&str>,
        width: usize,
        theme: &Theme,
        rows: usize,
    ) -> Vec<Line<'static>> {
        let key = CacheKey {
            width,
            viewing: viewing.map(str::to_string),
            changes: transcript.changes(),
            entries: transcript.entries.len(),
            last_len: transcript.last_len(),
            show_reasoning: transcript.show_reasoning,
            folded_changes: self.folded_changes,
            theme: *theme,
        };
        let mut cache = self.cache.borrow_mut();
        if cache.as_ref().is_none_or(|(cached, _)| *cached != key) {
            #[cfg(test)]
            self.renders.set(self.renders.get() + 1);
            let render = transcript.verbose_render(width, theme, &self.folded.borrow());
            *cache = Some((key, render));
        }
        let render = &cache.as_ref().expect("filled above").1;
        let count = render.cards.len();
        // `/clear` can leave fewer cards than the view remembers.
        if let Some(focus) = self.focus.get()
            && focus >= count
        {
            self.focus.set(count.checked_sub(1));
        }
        self.folded.borrow_mut().retain(|card| *card < count);
        let lines = &render.lines;
        let max = lines.len().saturating_sub(rows);
        self.max_scroll.set(max);
        self.page.set(rows);
        let span = |card: usize| render.cards.get(card).copied();
        match self.pending.take() {
            Pending::None => {}
            Pending::PageBack => self.place(max.saturating_sub(rows)),
            Pending::Reveal => {
                if let Some(span) = self.focus.get().and_then(span) {
                    let top = self.top();
                    let end = span.start + span.len;
                    let to = if span.start < top || span.len > rows {
                        span.start
                    } else if end > top + rows {
                        end - rows
                    } else {
                        top
                    };
                    self.place(to);
                }
            }
            Pending::Anchor(card, offset) => {
                if let Some(span) = span(card) {
                    let to = span.start as isize - offset;
                    self.place(usize::try_from(to).unwrap_or(0));
                }
            }
        }
        let top = self.top();
        let mut shown = lines[top..lines.len().min(top + rows)].to_vec();
        if let Some(span) = self.focus.get().and_then(span)
            && let Some(line) = span.start.checked_sub(top).and_then(|at| shown.get_mut(at))
        {
            line.style = line.style.add_modifier(Modifier::REVERSED);
        }
        shown
    }

    /// `card_keys` are the keys bound to the card actions, as the keymap spells them.
    pub fn footer(&self, card_keys: &str) -> Vec<Line<'static>> {
        vec![Line::styled(
            format!("↑↓ PgUp/PgDn scroll · {card_keys} card · enter fold · esc close"),
            Style::default().add_modifier(Modifier::DIM),
        )]
    }

    #[cfg(test)]
    fn renders(&self) -> usize {
        self.renders.get()
    }
}

#[cfg(test)]
mod tests {
    use fontaine_sdk::core::turn::SessionEvent;

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn filled(n: usize) -> Transcript {
        let mut t = Transcript::default();
        for i in 0..n {
            t.user(format!("message {i}"));
        }
        t
    }

    fn first_text(lines: &[Line<'static>]) -> String {
        lines[0].spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn the_cache_is_reused_until_something_changes() {
        let theme = Theme::default();
        let mut t = filled(3);
        let view = TranscriptView::new();
        view.window(&t, None, 40, &theme, 5);
        view.window(&t, None, 40, &theme, 5);
        assert_eq!(view.renders(), 1);
        view.window(&t, None, 30, &theme, 5);
        assert_eq!(view.renders(), 2, "a new width");
        view.window(&t, Some("agent-1"), 30, &theme, 5);
        assert_eq!(view.renders(), 3, "another agent");
        t.user("more".into());
        view.window(&t, Some("agent-1"), 30, &theme, 5);
        assert_eq!(view.renders(), 4, "a new entry");
        t.on_event(SessionEvent::AssistantDelta("hel".into()));
        view.window(&t, Some("agent-1"), 30, &theme, 5);
        let streamed = view.renders();
        t.on_event(SessionEvent::AssistantDelta("lo".into()));
        view.window(&t, Some("agent-1"), 30, &theme, 5);
        assert_eq!(view.renders(), streamed + 1, "streaming growth");
    }

    #[test]
    fn it_opens_pinned_to_the_tail() {
        let theme = Theme::default();
        let t = filled(10);
        let view = TranscriptView::new();
        assert!(view.following());
        let window = view.window(&t, None, 40, &theme, 4);
        // Each message is a line and a blank row: 20 rows, the last 4 shown.
        assert_eq!(first_text(&window), "> message 8");
    }

    #[test]
    fn scrolling_clamps_at_both_ends() {
        let theme = Theme::default();
        let t = filled(10);
        let mut view = TranscriptView::new();
        view.window(&t, None, 40, &theme, 4);
        view.handle_key(key(KeyCode::Home), None);
        assert_eq!(
            first_text(&view.window(&t, None, 40, &theme, 4)),
            "> message 0"
        );
        view.handle_key(key(KeyCode::Up), None);
        assert_eq!(
            first_text(&view.window(&t, None, 40, &theme, 4)),
            "> message 0"
        );
        view.handle_key(key(KeyCode::PageDown), None);
        assert_eq!(first_text(&view.window(&t, None, 40, &theme, 4)), "");
        view.handle_key(key(KeyCode::End), None);
        view.handle_key(key(KeyCode::Down), None);
        assert_eq!(
            first_text(&view.window(&t, None, 40, &theme, 4)),
            "> message 8"
        );
    }

    #[test]
    fn following_keeps_the_tail_in_view_as_entries_grow() {
        let theme = Theme::default();
        let mut t = filled(10);
        let view = TranscriptView::new();
        view.window(&t, None, 40, &theme, 4);
        t.user("last".into());
        let window = view.window(&t, None, 40, &theme, 4);
        assert_eq!(first_text(&window), "> message 9");
        assert_eq!(first_text(&window[2..]), "> last");
    }

    #[test]
    fn scrolling_up_stops_following_until_the_bottom_is_reached_again() {
        let theme = Theme::default();
        let mut t = filled(10);
        let mut view = TranscriptView::new();
        view.window(&t, None, 40, &theme, 4);
        view.handle_key(key(KeyCode::Up), None);
        assert!(!view.following());
        let held = first_text(&view.window(&t, None, 40, &theme, 4));
        t.user("appended".into());
        t.user("appended again".into());
        assert_eq!(first_text(&view.window(&t, None, 40, &theme, 4)), held);
        view.handle_key(key(KeyCode::End), None);
        assert!(view.following());
        let at_end = view.window(&t, None, 40, &theme, 4);
        t.user("and one more".into());
        let after = view.window(&t, None, 40, &theme, 4);
        assert_ne!(first_text(&at_end), first_text(&after));
    }

    #[test]
    fn the_transcript_key_esc_and_q_close_and_other_keys_do_not() {
        let mut view = TranscriptView::new();
        assert_eq!(
            view.handle_key(key(KeyCode::Char('x')), None),
            TranscriptKey::None
        );
        for closing in [
            (key(KeyCode::Esc), None),
            (key(KeyCode::Char('q')), None),
            (
                KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
                Some(TuiAction::Transcript),
            ),
        ] {
            assert_eq!(view.handle_key(closing.0, closing.1), TranscriptKey::Close);
        }
    }

    fn with_cards(n: usize) -> Transcript {
        let mut t = Transcript::default();
        for i in 0..n {
            let id = format!("c{i}");
            t.on_event(SessionEvent::ToolCall {
                id: id.clone(),
                tool: "shell".into(),
                args: serde_json::json!({ "command": format!("run {i}") }),
            });
            t.on_event(SessionEvent::ToolResult {
                id,
                tool: "shell".into(),
                success: true,
                text: (0..6)
                    .map(|r| format!("o{i}r{r}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            });
        }
        t
    }

    fn alt(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::ALT)
    }

    fn top_text(view: &TranscriptView, t: &Transcript, rows: usize) -> String {
        first_text(&view.window(t, None, 40, &Theme::default(), rows))
    }

    #[test]
    fn focus_latest_scrolls_the_last_card_into_view_with_a_reversed_header() {
        let theme = Theme::default();
        let t = with_cards(5);
        let view = TranscriptView::focus_latest(4);
        let window = view.window(&t, None, 40, &theme, 7);
        let header = window
            .iter()
            .find(|l| l.style.add_modifier.contains(Modifier::REVERSED))
            .expect("a focused header");
        assert_eq!(header.spans[0].content.as_ref(), "• shell run 4");
        assert!(
            window
                .iter()
                .any(|l| l.spans.iter().any(|s| s.content.contains("o4r5")))
        );
    }

    #[test]
    fn the_card_keys_and_brackets_move_focus_and_clamp_at_the_ends() {
        let theme = Theme::default();
        let t = with_cards(3);
        let mut view = TranscriptView::new();
        view.window(&t, None, 40, &theme, 5);
        let focused = |view: &TranscriptView| {
            view.window(&t, None, 40, &theme, 5)
                .iter()
                .find(|l| l.style.add_modifier.contains(Modifier::REVERSED))
                .map(|l| l.spans[0].content.to_string())
        };
        assert_eq!(focused(&view), None);
        view.handle_key(alt(KeyCode::PageUp), Some(TuiAction::CardPrevious));
        assert_eq!(focused(&view).as_deref(), Some("• shell run 2"));
        view.handle_key(key(KeyCode::Char('[')), None);
        assert_eq!(focused(&view).as_deref(), Some("• shell run 1"));
        view.handle_key(key(KeyCode::Char('[')), None);
        view.handle_key(key(KeyCode::Char('[')), None);
        assert_eq!(focused(&view).as_deref(), Some("• shell run 0"));
        view.handle_key(alt(KeyCode::PageDown), Some(TuiAction::CardNext));
        assert_eq!(focused(&view).as_deref(), Some("• shell run 1"));
        view.handle_key(key(KeyCode::Char(']')), None);
        view.handle_key(key(KeyCode::Char(']')), None);
        assert_eq!(focused(&view).as_deref(), Some("• shell run 2"));
    }

    #[test]
    fn alt_pageup_moves_focus_and_does_not_page() {
        let theme = Theme::default();
        let t = with_cards(6);
        let mut view = TranscriptView::new();
        view.window(&t, None, 40, &theme, 4);
        view.handle_key(alt(KeyCode::PageUp), Some(TuiAction::CardPrevious));
        let after_alt = top_text(&view, &t, 4);
        let mut paged = TranscriptView::new();
        paged.window(&t, None, 40, &theme, 4);
        paged.handle_key(key(KeyCode::PageUp), Some(TuiAction::ScrollBack));
        let focused = |view: &TranscriptView| {
            view.window(&t, None, 40, &theme, 4)
                .iter()
                .any(|l| l.style.add_modifier.contains(Modifier::REVERSED))
        };
        assert!(focused(&view));
        assert!(!focused(&paged));
        assert!(after_alt.contains("run 5"), "{after_alt}");
    }

    #[test]
    fn enter_folds_and_unfolds_and_keeps_the_cards_first_row_in_place() {
        let theme = Theme::default();
        let t = with_cards(4);
        let mut view = TranscriptView::new();
        view.window(&t, None, 40, &theme, 9);
        view.handle_key(key(KeyCode::Char('[')), None);
        let before = view.window(&t, None, 40, &theme, 9);
        let at = before
            .iter()
            .position(|l| l.style.add_modifier.contains(Modifier::REVERSED))
            .expect("focus drawn");
        let rows_before = view.cache.borrow().as_ref().unwrap().1.lines.len();
        view.handle_key(key(KeyCode::Enter), None);
        let after = view.window(&t, None, 40, &theme, 9);
        let rows_after = view.cache.borrow().as_ref().unwrap().1.lines.len();
        assert_eq!(rows_after, rows_before, "six output rows fit the fold");
        view.handle_key(key(KeyCode::Char(' ')), None);
        assert_eq!(view.folded.borrow().len(), 0);
        let again = view.window(&t, None, 40, &theme, 9);
        let reversed = |w: &[Line<'static>]| {
            w.iter()
                .position(|l| l.style.add_modifier.contains(Modifier::REVERSED))
        };
        assert_eq!(reversed(&after), Some(at));
        assert_eq!(reversed(&again), Some(at));
    }

    #[test]
    fn folding_a_long_card_shortens_the_listing() {
        let theme = Theme::default();
        let mut t = Transcript::default();
        t.on_event(SessionEvent::ToolCall {
            id: "a".into(),
            tool: "shell".into(),
            args: serde_json::json!({ "command": "go" }),
        });
        t.on_event(SessionEvent::ToolResult {
            id: "a".into(),
            tool: "shell".into(),
            success: true,
            text: (0..30)
                .map(|r| format!("row {r}"))
                .collect::<Vec<_>>()
                .join("\n"),
        });
        let mut view = TranscriptView::focus_latest(0);
        view.window(&t, None, 40, &theme, 5);
        let whole = view.cache.borrow().as_ref().unwrap().1.lines.len();
        view.handle_key(key(KeyCode::Enter), None);
        view.window(&t, None, 40, &theme, 5);
        let folded = view.cache.borrow().as_ref().unwrap().1.lines.len();
        assert!(folded < whole, "{folded} < {whole}");
    }

    #[test]
    fn focusing_up_stops_following_and_focusing_the_last_card_resumes_it() {
        let theme = Theme::default();
        let t = with_cards(6);
        let mut view = TranscriptView::new();
        view.window(&t, None, 40, &theme, 8);
        assert!(view.following());
        for _ in 0..3 {
            view.handle_key(key(KeyCode::Char('[')), None);
            view.window(&t, None, 40, &theme, 8);
        }
        assert!(!view.following());
        for _ in 0..3 {
            view.handle_key(key(KeyCode::Char(']')), None);
            view.window(&t, None, 40, &theme, 8);
        }
        assert!(view.following());
    }

    #[test]
    fn pagedown_at_the_bottom_closes_a_page_back_view_only() {
        let theme = Theme::default();
        let t = filled(10);
        let mut back = TranscriptView::page_back();
        back.window(&t, None, 40, &theme, 4);
        assert!(!back.following());
        assert_eq!(
            back.handle_key(key(KeyCode::PageDown), None),
            TranscriptKey::None
        );
        back.window(&t, None, 40, &theme, 4);
        while !back.following() {
            assert_eq!(
                back.handle_key(key(KeyCode::PageDown), None),
                TranscriptKey::None
            );
            back.window(&t, None, 40, &theme, 4);
        }
        assert_eq!(
            back.handle_key(key(KeyCode::PageDown), None),
            TranscriptKey::Close
        );
        let mut plain = TranscriptView::new();
        plain.window(&t, None, 40, &theme, 4);
        assert_eq!(
            plain.handle_key(key(KeyCode::PageDown), None),
            TranscriptKey::None
        );
    }

    #[test]
    fn a_cleared_transcript_clamps_focus_and_drops_folds() {
        let theme = Theme::default();
        let mut t = with_cards(4);
        let mut view = TranscriptView::focus_latest(3);
        view.window(&t, None, 40, &theme, 6);
        view.handle_key(key(KeyCode::Enter), None);
        view.window(&t, None, 40, &theme, 6);
        t.clear();
        t.user("fresh".into());
        let shown = view.window(&t, None, 40, &theme, 6);
        assert!(view.folded.borrow().is_empty());
        assert_eq!(view.focus.get(), None);
        assert!(
            !shown
                .iter()
                .any(|l| l.style.add_modifier.contains(Modifier::REVERSED))
        );
    }
}
