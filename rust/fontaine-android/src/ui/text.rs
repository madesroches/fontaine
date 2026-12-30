//! The wrapped layout ImGui gives text at one width, and the maps between byte offsets and
//! points. Drawing and hit-testing both go through it so they cannot disagree.

use std::ffi::CString;
use std::ops::Range;

use super::imgui::{DrawList, FontPtr, Ui, Vec2, cstr, v2};

/// One visual line of text: the bytes drawn on it, without the blanks the wrap skipped or the
/// newline that ended it.
struct Line {
    start: usize,
    end: usize,
}

/// ImGui's line layout for `text`, wrapped at `wrap` or breaking only at newlines when `None`.
pub(super) struct Layout<'ui> {
    text: String,
    pub(super) body: CString,
    pub(super) font: FontPtr<'ui>,
    pub(super) size: f32,
    pub(super) wrap: Option<f32>,
    lines: Vec<Line>,
}

impl<'ui> Layout<'ui> {
    /// Follows the line loop of `ImFont::RenderText`, which `ImDrawList_AddText_FontPtr` runs, so
    /// the lines are the ones it draws.
    pub(super) fn new(ui: &'ui Ui<'_>, text: &str, wrap: Option<f32>) -> Self {
        let mut layout = Layout {
            text: text.replace('\0', ""),
            body: cstr(text),
            font: ui.font_ptr(),
            size: ui.font_size(),
            wrap,
            lines: Vec::new(),
        };
        layout.wrap_lines(ui);
        layout
    }

    fn wrap_lines(&mut self, ui: &Ui<'_>) {
        let len = self.text.len();
        let mut line_start = 0;
        let Some(wrap) = self.wrap else {
            for (at, c) in self.text.char_indices() {
                if c == '\n' {
                    self.lines.push(Line {
                        start: line_start,
                        end: at,
                    });
                    line_start = at + c.len_utf8();
                }
            }
            self.lines.push(Line {
                start: line_start,
                end: len,
            });
            return;
        };
        let mut s = 0;
        let mut wrap_end: Option<usize> = None;
        while s < len {
            let end = *wrap_end.get_or_insert_with(|| {
                self.font
                    .calc_word_wrap_position(self.size, &self.body, s, len, wrap)
            });
            if s >= end {
                self.lines.push(Line {
                    start: line_start,
                    end: s,
                });
                let next = ui.word_wrap_next_line_start(&self.body, s, len);
                // A wrap on a character that does not fit starts the next line on that
                // character; a newline or blanks are skipped by `next`. Only a line that ended
                // where it began and skipped nothing takes one character, so a wrap narrower
                // than one character still advances.
                s = if next > s {
                    next
                } else if s > line_start {
                    s
                } else {
                    let c = self.text[s..].chars().next().expect("s is inside the text");
                    s + c.len_utf8()
                }
                .min(len);
                line_start = s;
                wrap_end = None;
                continue;
            }
            let c = self.text[s..].chars().next().expect("s is inside the text");
            s += c.len_utf8();
            if c == '\n' {
                self.lines.push(Line {
                    start: line_start,
                    end: s - 1,
                });
                line_start = s;
            }
        }
        if line_start < len || self.lines.is_empty() || self.text.ends_with('\n') {
            self.lines.push(Line {
                start: line_start,
                end: len,
            });
        }
    }

    pub(super) fn height(&self) -> f32 {
        self.lines.len() as f32 * self.size
    }

    /// The widest line's width.
    pub(super) fn max_width(&self) -> f32 {
        self.lines
            .iter()
            .map(|line| self.width(line.start, line.end))
            .fold(0.0, f32::max)
    }

    /// Unrounded, as the draw uses.
    fn width(&self, from: usize, to: usize) -> f32 {
        self.font.calc_text_size(self.size, &self.body, from, to).x
    }

    fn line_of(&self, idx: usize) -> usize {
        self.lines
            .iter()
            .rposition(|line| line.start <= idx)
            .unwrap_or(0)
    }

    /// Offset from the text origin of the top of the caret at byte `idx`.
    pub(super) fn caret(&self, idx: usize) -> (f32, f32) {
        let row = self.line_of(idx);
        let line = &self.lines[row];
        (
            self.width(line.start, idx.min(line.end)),
            row as f32 * self.size,
        )
    }

    /// The boxes behind `range`, as offsets from the text origin.
    pub(super) fn range_boxes(&self, range: Range<usize>) -> Vec<(f32, f32, f32, f32)> {
        let mut boxes = Vec::new();
        for (row, line) in self.lines.iter().enumerate() {
            let limit = self
                .lines
                .get(row + 1)
                .map_or(self.text.len(), |next| next.start);
            if range.start >= limit.max(line.end) || range.end <= line.start {
                continue;
            }
            let from = range.start.max(line.start);
            let to = range.end.min(line.end).max(from);
            let left = self.width(line.start, from);
            let mut right = self.width(line.start, to);
            if range.end > line.end && line.end < limit {
                // Text between this line's end and the next line's start is a newline or skipped
                // blank; a soft wrap has none, so it gets no sliver.
                right += self.size * 0.25;
            }
            let top = row as f32 * self.size;
            boxes.push((left, top, right, top + self.size));
        }
        boxes
    }

    /// The byte offset nearest the point, given as an offset from the text origin.
    pub(super) fn hit(&self, dx: f32, dy: f32) -> usize {
        let row = ((dy / self.size).floor().max(0.0) as usize).min(self.lines.len() - 1);
        let line = &self.lines[row];
        let mut previous = 0.0;
        for (at, c) in self.text[line.start..line.end].char_indices() {
            let next = self.width(line.start, line.start + at + c.len_utf8());
            if dx < (previous + next) * 0.5 {
                return line.start + at;
            }
            previous = next;
        }
        line.end
    }

    /// The byte range of each visual line, in order.
    pub(super) fn line_ranges(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.lines.iter().map(|line| line.start..line.end)
    }

    /// Draws `from..to` of line `row` at the place the layout puts it.
    pub(super) fn draw_run(
        &self,
        list: &DrawList<'_>,
        origin: Vec2,
        row: usize,
        from: usize,
        to: usize,
        color: u32,
    ) {
        let line = &self.lines[row];
        let x = self.width(line.start, from);
        let run = cstr(&self.text[from..to]);
        list.add_text_font(
            self.font,
            self.size,
            v2(origin.x + x, origin.y + row as f32 * self.size),
            color,
            &run,
            0.0,
        );
    }
}
