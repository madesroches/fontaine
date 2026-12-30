//! An inline terminal whose live area always ends on the terminal's bottom row. Settled transcript
//! lines are written once into the terminal's own scrollback; only the live area is redrawn. Rows
//! the content does not need are padding between the transcript tail and the input box, and later
//! commits consume them before anything scrolls.

use std::io::{self, Write};
use std::mem;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use ratatui::Terminal;
use ratatui::TerminalOptions;
use ratatui::Viewport;
use ratatui::backend::{Backend, ClearType, CrosstermBackend, TestBackend, WindowSize};
use ratatui::buffer::{Buffer, Cell};
use ratatui::crossterm::Command;
use ratatui::crossterm::cursor::MoveTo;
use ratatui::crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType as CrosstermClear, EndSynchronizedUpdate,
};
use ratatui::layout::{Position, Rect, Size};
use ratatui::style::Modifier;
use ratatui::widgets::{Paragraph, Widget};

use crate::app::App;
use crate::notify::Notifier;
use crate::transcript::link_style;
use crate::view;
use fontaine_sdk::core::config::NotifyMethod;

/// Rows handed to `insert_before` at a time, so the count always fits a `u16`.
const INSERT_CHUNK: usize = 512;

/// Where a frame's bytes end up.
pub struct Tty(TtyKind);

enum TtyKind {
    /// A second handle on the stdout descriptor: std's `Stdout` is a `LineWriter`, which would
    /// split a frame at every newline it holds.
    #[cfg(unix)]
    Fd(std::fs::File),
    Std(io::Stdout),
}

impl Tty {
    pub fn stdout() -> Self {
        #[cfg(unix)]
        {
            use std::os::fd::AsFd;
            if let Ok(fd) = io::stdout().as_fd().try_clone_to_owned() {
                return Tty(TtyKind::Fd(fd.into()));
            }
        }
        Tty(TtyKind::Std(io::stdout()))
    }

    /// Without the second descriptor, for a writer that never writes.
    pub fn std() -> Self {
        Tty(TtyKind::Std(io::stdout()))
    }
}

impl Write for Tty {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match &mut self.0 {
            #[cfg(unix)]
            TtyKind::Fd(file) => file.write(bytes),
            TtyKind::Std(out) => out.write(bytes),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.0 {
            #[cfg(unix)]
            TtyKind::Fd(file) => file.flush(),
            TtyKind::Std(out) => out.flush(),
        }
    }
}

/// Collects everything written into one buffer and hands it to `W` in a single write when the
/// frame ends, so a frame reaches the terminal as one chunk. `CrosstermBackend` flushes its
/// writer at several points inside a frame; those flushes do nothing while a frame is open.
pub struct FrameWriter<W: Write = Tty> {
    out: W,
    frame: Vec<u8>,
    open: bool,
    discard: bool,
    /// Written after the frame's closing marker, in the same write, so a terminal does not hold
    /// it back with the synchronized update.
    trailer: Vec<u8>,
}

impl<W: Write> FrameWriter<W> {
    pub fn new(out: W) -> Self {
        FrameWriter {
            out,
            frame: Vec::new(),
            open: false,
            discard: false,
            trailer: Vec::new(),
        }
    }

    /// For the stand-in backend left in a terminal that is about to drop: its cleanup writes
    /// must not reach the real terminal.
    pub fn discarding(out: W) -> Self {
        FrameWriter {
            discard: true,
            ..Self::new(out)
        }
    }

    fn queue(&mut self, command: impl Command) {
        let mut ansi = String::new();
        command
            .write_ansi(&mut ansi)
            .expect("writing to a String cannot fail");
        self.frame.extend_from_slice(ansi.as_bytes());
    }

    fn begin(&mut self) {
        self.open = true;
        self.queue(BeginSynchronizedUpdate);
    }

    fn end(&mut self) -> io::Result<()> {
        self.queue(EndSynchronizedUpdate);
        let trailer = mem::take(&mut self.trailer);
        self.frame.extend_from_slice(&trailer);
        self.open = false;
        self.drain()
    }

    fn drain(&mut self) -> io::Result<()> {
        let frame = mem::take(&mut self.frame);
        if self.discard {
            return Ok(());
        }
        if !frame.is_empty() {
            self.out.write_all(&frame)?;
        }
        self.out.flush()
    }
}

impl FrameWriter<Tty> {
    pub fn stdout() -> Self {
        Self::new(Tty::stdout())
    }
}

impl<W: Write> Write for FrameWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.frame.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.open { Ok(()) } else { self.drain() }
    }
}

/// A backend that frames its output, so one frame is one write.
pub trait Framed: Backend {
    /// Starts collecting output, opening with the synchronized-update marker.
    fn begin_frame(&mut self);

    /// Closes the synchronized update and writes everything collected since `begin_frame`.
    fn end_frame(&mut self) -> Result<(), Self::Error>;

    /// Adds `bytes` to the end of this frame's write, outside the synchronized update.
    fn notify(&mut self, bytes: &[u8]);

    /// Erases the screen and then the scrollback, and homes the cursor.
    fn purge(&mut self) -> Result<(), Self::Error>;

    /// Limits scrolling to `rows`, or lifts the limit with `None`. Homes the cursor.
    fn margins(&mut self, rows: Option<std::ops::Range<u16>>) -> Result<(), Self::Error>;
}

impl<W: Write> Framed for CrosstermBackend<FrameWriter<W>> {
    fn margins(&mut self, rows: Option<std::ops::Range<u16>>) -> io::Result<()> {
        let bytes = match rows {
            Some(rows) => format!("\x1b[{};{}r", rows.start + 1, rows.end),
            None => "\x1b[r".to_string(),
        };
        self.writer_mut().frame.extend_from_slice(bytes.as_bytes());
        Ok(())
    }

    fn begin_frame(&mut self) {
        self.writer_mut().begin();
    }

    fn end_frame(&mut self) -> io::Result<()> {
        self.writer_mut().end()
    }

    fn notify(&mut self, bytes: &[u8]) {
        self.writer_mut().trailer.extend_from_slice(bytes);
    }

    fn purge(&mut self) -> io::Result<()> {
        let writer = self.writer_mut();
        // The scrollback goes second: clearing the screen is what makes tmux move its rows into
        // history, and clearing history first would leave those behind.
        writer.queue(Clear(CrosstermClear::All));
        writer.queue(Clear(CrosstermClear::Purge));
        writer.queue(MoveTo(0, 0));
        Ok(())
    }
}

impl Framed for TestBackend {
    // Nothing is written anywhere, so there is nothing to collect.
    fn begin_frame(&mut self) {}

    fn end_frame(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn notify(&mut self, _bytes: &[u8]) {}

    // `TestBackend` scrolls through its own `scroll_region_up`, never through margins.
    fn margins(&mut self, _rows: Option<std::ops::Range<u16>>) -> Result<(), Self::Error> {
        Ok(())
    }

    fn purge(&mut self) -> Result<(), Self::Error> {
        // The backend keeps its scrollback to itself, so a fresh one stands for the cleared one.
        let size = self.size()?;
        *self = TestBackend::new(size.width, size.height);
        Ok(())
    }
}

/// A backend that can be told where the cursor is, so a rebuilt terminal does not have to ask.
pub trait Anchor: Backend {
    /// Answers the next cursor-position query with `at`.
    fn arm(&mut self, at: Position);

    fn begin_frame(&mut self) {}

    fn end_frame(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Adds `bytes` to the end of this frame's write; a backend that writes nothing ignores it.
    fn notify(&mut self, _bytes: &[u8]) {}

    /// Erases the screen and then the scrollback, and homes the cursor.
    fn purge(&mut self) -> Result<(), Self::Error>;
}

impl Anchor for TestBackend {
    // A test backend answers from its own cursor.
    fn arm(&mut self, _at: Position) {}

    fn purge(&mut self) -> Result<(), Self::Error> {
        Framed::purge(self)
    }
}

/// Wraps a backend so exactly one cursor-position query can be answered locally. On a real
/// terminal that query is a round trip through stdin, which is slow over ssh and times out on
/// terminals that do not answer.
pub struct Anchored<B> {
    inner: B,
    anchor: Option<Position>,
}

impl<B> Anchored<B> {
    pub fn new(inner: B) -> Self {
        Anchored {
            inner,
            anchor: None,
        }
    }
}

impl<B: Framed> Anchor for Anchored<B> {
    fn arm(&mut self, at: Position) {
        self.anchor = Some(at);
    }

    fn begin_frame(&mut self) {
        self.inner.begin_frame();
    }

    fn end_frame(&mut self) -> Result<(), Self::Error> {
        self.inner.end_frame()
    }

    fn notify(&mut self, bytes: &[u8]) {
        self.inner.notify(bytes);
    }

    fn purge(&mut self) -> Result<(), Self::Error> {
        self.inner.purge()
    }
}

impl<B: Framed> Backend for Anchored<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.inner.draw(content)
    }

    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        match self.anchor.take() {
            Some(at) => Ok(at),
            None => self.inner.get_cursor_position(),
        }
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> Result<Size, Self::Error> {
        self.inner.size()
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.inner.flush()
    }

    fn scroll_region_up(
        &mut self,
        region: std::ops::Range<u16>,
        line_count: u16,
    ) -> Result<(), Self::Error> {
        // Rows reach the terminal's scrollback only by line feeds: Windows Terminal and conhost
        // (whose ConPTY passes the bytes through) drop the rows a scroll-up (SU) moves off the
        // top, whatever the margins, where xterm and tmux keep them. A line feed at the bottom of
        // margins that start on the top row keeps them on all of these. A one-row region is
        // invalid as margins, so it scrolls the whole screen, as an ignored SU margin did.
        if region.start != 0 {
            return self.inner.scroll_region_up(region, line_count);
        }
        let bounded = region.end >= 2;
        let bottom = if bounded {
            self.inner.margins(Some(region.clone()))?;
            region.end - 1
        } else {
            self.inner.size()?.height.saturating_sub(1)
        };
        self.inner.set_cursor_position(Position::new(0, bottom))?;
        self.inner.append_lines(line_count)?;
        if bounded {
            self.inner.margins(None)?;
        }
        Ok(())
    }

    fn scroll_region_down(
        &mut self,
        region: std::ops::Range<u16>,
        line_count: u16,
    ) -> Result<(), Self::Error> {
        self.inner.scroll_region_down(region, line_count)
    }
}

/// Blanks the rows from `top` down to `height` one at a time, none when `top` is at or below
/// `height`. Erasing from the top row to the end of the screen in one go makes tmux move
/// everything visible into its scrollback, which is where the prompt box and live rows would
/// otherwise pile up.
fn erase_rows<B: Backend>(backend: &mut B, top: u16, height: u16) -> Result<(), B::Error> {
    for row in top..height {
        backend.set_cursor_position(Position::new(0, row))?;
        backend.clear_region(ClearType::CurrentLine)?;
    }
    Ok(())
}

/// Writes one command's escape sequence to `out`.
fn write_command(out: &mut impl Write, command: impl Command) -> io::Result<()> {
    let mut ansi = String::new();
    command
        .write_ansi(&mut ansi)
        .expect("writing to a String cannot fail");
    out.write_all(ansi.as_bytes())
}

/// The rows [`erase_rows`] blanks, written to `out` rather than to a backend: one move and one
/// line erase per row from `top` to `height`, then the cursor parked on the last row.
fn erase_rows_to<W: Write>(out: &mut W, top: u16, height: u16) -> io::Result<()> {
    for row in top..height {
        write_command(out, MoveTo(0, row))?;
        write_command(out, Clear(CrosstermClear::CurrentLine))?;
    }
    write_command(out, MoveTo(0, height.saturating_sub(1)))?;
    out.flush()
}

/// Blanks the rows from `top` down and parks the cursor on the terminal's last row, straight on
/// stdout. The exit watchdog uses this because its thread cannot touch the screen or its
/// backend: a render that never returns may hold them. It must run before raw mode is left,
/// since crossterm restores the console's output mode there and conhost would print these
/// escapes as text.
pub fn erase_live_on_stdout(top: u16) {
    let Ok((_, height)) = ratatui::crossterm::terminal::size() else {
        return;
    };
    // Best effort: the process is leaving and there is nobody left to report a failure to.
    let _ = erase_rows_to(&mut io::stdout(), top, height);
}

/// The row the interface's own rows start on, below whatever the transcript holds, published
/// after every frame. The exit paths erase from it down, so the transcript that stayed on
/// screen is kept; the exit watchdog reads it from its own thread, which may take no screen
/// lock.
#[derive(Clone, Debug)]
pub struct ChromeTop(Arc<AtomicU16>);

impl ChromeTop {
    /// No frame has been drawn yet, so nothing of the interface's is on the screen to erase.
    fn new() -> Self {
        ChromeTop(Arc::new(AtomicU16::new(u16::MAX)))
    }

    /// The first row of the interface's own rows, or `u16::MAX` before the first frame.
    pub fn row(&self) -> u16 {
        self.0.load(Ordering::Acquire)
    }

    fn publish(&self, row: u16) {
        self.0.store(row, Ordering::Release);
    }
}

pub struct Screen<B: Backend + Anchor> {
    terminal: Terminal<B>,
    height: u16,
    /// A stand-in left in the old `Terminal` while its backend moves to the new one.
    placeholder: fn() -> B,
    /// The next draw must write every cell of the viewport, blanks included.
    repaint: bool,
    /// The terminal's size when the live area was last laid out.
    size: Size,
    notifier: Notifier,
    /// An overlay covered the live area when the previous frame was drawn.
    overlay_was_open: bool,
    /// Where the interface's own rows start, published after every frame.
    chrome_top: ChromeTop,
}

impl<B: Backend + Anchor> Screen<B> {
    /// The live area starts as the whole screen: earlier output above the cursor scrolls into the
    /// terminal's history.
    pub fn new(backend: B, placeholder: fn() -> B) -> Result<Self, B::Error> {
        let size = backend.size()?;
        let height = size.height;
        let terminal = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Inline(height),
            },
        )?;
        Ok(Screen {
            terminal,
            height,
            placeholder,
            repaint: false,
            size,
            notifier: Notifier::new(NotifyMethod::Off),
            overlay_was_open: false,
            chrome_top: ChromeTop::new(),
        })
    }

    /// Signals a prompt that waits for an answer with `method`.
    pub fn with_notify(mut self, method: NotifyMethod) -> Self {
        self.notifier = Notifier::new(method);
        self
    }

    /// Commits the transcript rows that no longer fit above the input, sizes the live area to
    /// reach the bottom row, and draws it. A transcript that fits stays in the live area, so a
    /// short one sits directly above the input instead of at the top of the screen.
    pub fn render(&mut self, app: &mut App) -> Result<(), B::Error> {
        self.framed(app, false)
    }

    /// Writes everything still held back to scrollback, for exit: the live area is about to be
    /// cleared.
    pub fn commit_all(&mut self, app: &mut App) -> Result<(), B::Error> {
        self.framed(app, true)
    }

    /// The end of the frame is written even when drawing failed, so no synchronized update is
    /// left open on the terminal; the drawing error is the one reported.
    fn framed(&mut self, app: &mut App, all: bool) -> Result<(), B::Error> {
        self.terminal.backend_mut().begin_frame();
        let drawn = self.draw_frame(app, all);
        if let Some(bytes) = self.notifier.observe(app.pending_prompt()) {
            self.terminal.backend_mut().notify(&bytes);
        }
        let ended = self.terminal.backend_mut().end_frame();
        drawn.and(ended)
    }

    fn draw_frame(&mut self, app: &mut App, all: bool) -> Result<(), B::Error> {
        // Rows committed under a tall one-off overlay leave the last messages out of sight above
        // the screen once it closes, so the transcript is written again. Set directly rather
        // than through `App::view`, which would also unfocus the agent list.
        let overlay_open = app.overlay_open();
        if mem::replace(&mut self.overlay_was_open, overlay_open)
            && !overlay_open
            && mem::take(&mut app.committed_under_overlay)
        {
            app.reprint = true;
        }
        // ratatui's own resize of an inline viewport erases from the viewport's top (the whole
        // screen when it narrows), and tmux moves what is erased into its history, where the old
        // live area stays as a copy above the new one; the terminal's reflow scrambles the old
        // rows besides. So a resize reprints the transcript at the new size instead, and the
        // rebuilt terminal leaves ratatui nothing to resize.
        let size = self.terminal.size()?;
        if size != self.size {
            self.size = size;
            app.reprint = true;
        }
        if mem::take(&mut app.reprint) {
            app.shown_mut().recommit();
            self.reprint()?;
        }
        self.terminal.autoresize()?;
        let width = self.terminal.get_frame().area().width;
        let terminal_height = self.terminal.size()?.height;
        let columns = usize::from(width).max(1);
        let lines = if all {
            let (shown, theme) = app.shown_with_theme();
            shown.commit_all(columns, theme)
        } else {
            let (shown, theme) = app.shown_with_theme();
            let mut lines = shown.take_retired(columns, theme);
            let chrome = view::chrome(app, width, terminal_height);
            let held = app
                .shown()
                .live_lines_with(columns, &app.theme, &|entry| app.live_tail(entry, columns))
                .len();
            let over = (held + chrome).saturating_sub(usize::from(terminal_height));
            let (shown, theme) = app.shown_with_theme();
            let released = shown.commit_within(columns, theme, over);
            if !released.is_empty() && app.overlay_open() {
                app.committed_under_overlay = true;
            }
            lines.extend(released);
            lines
        };
        let content = view::height(app, width, terminal_height);
        let top = self.terminal.get_frame().area().y;
        let free = usize::from(terminal_height.saturating_sub(top)).saturating_sub(lines.len());
        let wanted = usize::from(content)
            .max(free)
            .min(usize::from(terminal_height)) as u16;
        if wanted != self.height {
            self.rebuild(wanted)?;
        }
        // ratatui scrolls the rows above the viewport as a region, and a one-row region is
        // invalid DECSTBM that terminals ignore, so the whole screen scrolls with the viewport
        // still in it. The viewport is repainted from scratch to undo that. Each settled line
        // after the first is drawn over a row ratatui assumes is clear, and its diff skips blank
        // cells, so the row would keep its live text wherever the line is blank. Marking the
        // blanks as concealed makes them differ from an empty cell and be written as spaces,
        // which overwrites the text without first blanking the row.
        let one_row_region = self.terminal.get_frame().area().y <= 1 && !lines.is_empty();
        if one_row_region {
            // When the viewport fills the screen, ratatui puts back its top row after each
            // insert, from the buffer it last drew. Blank, that row is a no-op, where the stale
            // row would overwrite a line that has just scrolled up into it.
            self.set_previous(Cell::EMPTY);
        }
        let link = link_style(&app.theme);
        let links = &app.links;
        for chunk in lines.chunks(INSERT_CHUNK) {
            let rows = chunk.to_vec();
            self.terminal.insert_before(chunk.len() as u16, |buf| {
                Paragraph::new(rows).render(buf.area, buf);
                links.apply(buf, buf.area, link);
                if one_row_region {
                    for cell in buf.content.iter_mut().filter(|c| **c == Cell::EMPTY) {
                        cell.modifier.insert(Modifier::HIDDEN);
                    }
                }
            })?;
        }
        if one_row_region {
            self.rebuild(self.height)?;
        }
        if mem::take(&mut self.repaint) {
            // Installed this late because `insert_before` reads the buffers. Diffing
            // against a private-use glyph makes the draw write every cell, so the old rows are
            // overwritten in place instead of being blanked first. Accepted limitation: a literal
            // U+E000 in default style (rare, e.g. in model text) could stay stale for one frame.
            // "\u{1}" is not usable: ratatui panics in `cell_width` on it.
            self.set_previous(Cell::new("\u{E000}"));
        }
        let mut top = self.chrome_top.row();
        self.terminal
            .draw(|frame| top = view::draw(frame, app, terminal_height))?;
        self.chrome_top.publish(top);
        Ok(())
    }

    /// Makes ratatui believe the viewport holds `cell` everywhere, so the next draw writes every
    /// cell that differs from it.
    fn set_previous(&mut self, cell: Cell) {
        let area = self.terminal.get_frame().area();
        *self.terminal.current_buffer_mut() = Buffer::filled(area, cell);
        self.terminal.swap_buffers();
    }

    /// Erases the screen and the scrollback, and starts the live area over at the top row, as the
    /// whole screen. The caller writes the transcript again from its first row.
    pub fn reprint(&mut self) -> Result<(), B::Error> {
        self.terminal.backend_mut().purge()?;
        let height = self.terminal.size()?.height;
        self.rebuild_at(0, height)
    }

    /// ratatui cannot resize an inline viewport, so the terminal is rebuilt at the same top row.
    fn rebuild(&mut self, height: u16) -> Result<(), B::Error> {
        let top = self.terminal.get_frame().area().y;
        self.rebuild_at(top, height)
    }

    fn rebuild_at(&mut self, top: u16, height: u16) -> Result<(), B::Error> {
        let top = Position::new(0, top);
        let backend = self.terminal.backend_mut();
        backend.set_cursor_position(top)?;
        let mut real = mem::replace(backend, (self.placeholder)());
        real.arm(top);
        let terminal = Terminal::with_options(
            real,
            TerminalOptions {
                viewport: Viewport::Inline(height),
            },
        )?;
        // A freshly built Terminal leaves the cursor shown, so hide it after the swap.
        self.terminal = terminal;
        self.terminal.hide_cursor()?;
        self.height = height;
        self.repaint = true;
        Ok(())
    }

    /// Erases the rows the interface drew below the transcript and leaves the cursor on the
    /// terminal's last row, where the shell's prompt appears, for exit.
    pub fn clear_live(&mut self) -> Result<(), B::Error> {
        let top = self.chrome_top.row();
        let backend = self.terminal.backend_mut();
        let height = backend.size()?.height;
        erase_rows(backend, top, height)?;
        backend.set_cursor_position(Position::new(0, height.saturating_sub(1)))?;
        backend.flush()
    }

    /// Clears the whole live area and leaves the cursor at its top, for a child process that
    /// writes to the terminal: the held transcript rows stay above the cursor and out of the
    /// terminal's history.
    pub fn clear_for_child(&mut self) -> Result<(), B::Error> {
        let top = self.terminal.get_frame().area().y;
        let backend = self.terminal.backend_mut();
        let height = backend.size()?.height;
        erase_rows(backend, top, height)?;
        backend.set_cursor_position(Position::new(0, top))?;
        backend.flush()
    }

    /// Rebuilds the live area at its previous top and marks it for a full repaint on the next
    /// render, after a child process has had the terminal.
    pub fn resume(&mut self) -> Result<(), B::Error> {
        self.rebuild(self.height)
    }

    pub fn backend(&self) -> &B {
        self.terminal.backend()
    }

    /// Where the interface's own rows start, for an exit path that erases them without the
    /// screen.
    pub fn chrome_top(&self) -> ChromeTop {
        self.chrome_top.clone()
    }

    /// The viewport rect.
    pub fn area(&mut self) -> Rect {
        self.terminal.get_frame().area()
    }
}

#[cfg(test)]
mod tests;
