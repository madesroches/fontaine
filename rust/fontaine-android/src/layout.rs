//! Where the UI may draw: the display minus the system bars, cutout and keyboard. Portable so the
//! arithmetic is tested on the host; the Android layer reads the raw numbers.

/// Space the system takes on each edge of the display, in physical pixels (the unit of ImGui
/// coordinates here).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub top: f32,
    pub left: f32,
    pub right: f32,
    pub bottom: f32,
    /// The soft keyboard is showing; its height is part of `bottom`.
    pub ime_visible: bool,
}

/// Largest share of an axis one inset may take.
const MAX_EDGE: f32 = 0.4;
/// Largest share of an axis both insets together may take.
const MAX_AXIS: f32 = 0.8;

impl Insets {
    pub const ZERO: Insets = Insets {
        top: 0.0,
        left: 0.0,
        right: 0.0,
        bottom: 0.0,
        ime_visible: false,
    };

    /// Bounds a value from the platform so the window never collapses: a `SetNextWindowSize` of
    /// zero means auto-fit, so `safe_rect` must keep a positive size.
    pub fn clamped(self, display: (f32, f32)) -> Insets {
        let (width, height) = display;
        let top = self.top.max(0.0).min(height * MAX_EDGE);
        let left = self.left.max(0.0).min(width * MAX_EDGE);
        // Only the axis total caps the bottom: a soft keyboard in landscape can cover most of the
        // height and the prompt must stay above it.
        let bottom = self.bottom.max(0.0).min((height * MAX_AXIS - top).max(0.0));
        let right = self
            .right
            .max(0.0)
            .min(width * MAX_EDGE)
            .min((width * MAX_AXIS - left).max(0.0));
        Insets {
            top,
            left,
            right,
            bottom,
            ime_visible: self.ime_visible,
        }
    }

    /// Converts the content rectangle the activity reports (the part of the display not covered
    /// by the system) into insets. An all-zero rect is what `android-activity` reports before the
    /// first content rect change, so a zero right or bottom means "unknown", not "empty".
    pub fn from_content_rect(
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        display: (f32, f32),
    ) -> Insets {
        if right == 0 || bottom == 0 {
            return Insets::ZERO;
        }
        Insets {
            top: top as f32,
            left: left as f32,
            right: display.0 - right as f32,
            bottom: display.1 - bottom as f32,
            ime_visible: false,
        }
    }
}

/// What the window insets API reports, in whole pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowInsets {
    pub top: i32,
    pub left: i32,
    pub right: i32,
    pub bottom: i32,
    /// The soft keyboard is part of the values; before API 30 only the content rect knows it.
    pub includes_keyboard: bool,
    /// The keyboard is showing. Only read when `includes_keyboard`; before API 30 the content rect
    /// says.
    pub ime_visible: bool,
}

/// The insets for a frame. The window insets are primary; the content rect covers the time before
/// the first read and, before API 30, the keyboard.
pub fn resolve_insets(
    window: Option<WindowInsets>,
    content_rect: (i32, i32, i32, i32),
    display: (f32, f32),
) -> Insets {
    let (left, top, right, bottom) = content_rect;
    let from_rect = Insets::from_content_rect(left, top, right, bottom, display);
    let insets = match window {
        Some(w) => Insets {
            top: w.top as f32,
            left: w.left as f32,
            right: w.right as f32,
            bottom: if w.includes_keyboard {
                w.bottom as f32
            } else {
                (w.bottom as f32).max(from_rect.bottom)
            },
            // Before API 30 the keyboard is visible when the content rect stops above the
            // bottom bar.
            ime_visible: if w.includes_keyboard {
                w.ime_visible
            } else {
                from_rect.bottom > w.bottom as f32
            },
        },
        None => from_rect,
    };
    insets.clamped(display)
}

/// The window rectangle to draw into, as position and size.
pub fn safe_rect(display: (f32, f32), insets: Insets) -> ((f32, f32), (f32, f32)) {
    (
        (insets.left, insets.top),
        (
            display.0 - insets.left - insets.right,
            display.1 - insets.top - insets.bottom,
        ),
    )
}

/// A rectangle in screen pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// Where the session screen's floating parts go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChromeRects {
    /// The status pill, centered at the top.
    pub pill: Rect,
    /// The message button, bottom right.
    pub message: Rect,
    /// The stop button, left of the message button.
    pub stop: Rect,
    /// The composer, docked on the keyboard; no height while it is closed.
    pub composer: Rect,
    /// The most the drawer may cover: the full safe width from the safe top.
    pub drawer_max: Rect,
    /// Screen y where the transcript ends: above the floating buttons, or the docked dialog.
    pub transcript_bottom: f32,
    /// Distance from the safe top to the pill's bottom, which the transcript's first line clears.
    pub pad_top: f32,
}

/// Share of the safe height the drawer may take.
const DRAWER_MAX_SHARE: f32 = 0.85;

/// Lays out the floating parts in the safe rect. `composer_h` is the open composer's height (zero
/// while closed) and `dock_h` the docked dialog card's, as measured the frame before. The safe
/// rect already stops above the keyboard, so the composer sits on its bottom edge; a card stacks
/// directly above the composer, and the buttons above the card.
pub fn chrome_rects(safe: Rect, scale: f32, composer_h: f32, dock_h: f32) -> ChromeRects {
    let gap = 12.0 * scale;
    let button = (52.0 * scale).min(safe.w * 0.5);
    let pill_h = 36.0 * scale;
    let pill_w = (260.0 * scale).min((safe.w - 2.0 * gap).max(0.0));
    let pill = Rect {
        x: safe.x + (safe.w - pill_w) * 0.5,
        y: safe.y + 8.0 * scale,
        w: pill_w,
        h: pill_h,
    };
    let composer_h = composer_h.max(0.0).min(safe.h * 0.5);
    let composer = Rect {
        x: safe.x + gap,
        y: safe.bottom() - composer_h,
        w: (safe.w - 2.0 * gap).max(0.0),
        h: composer_h,
    };
    let dock_h = dock_h.max(0.0);
    let floor = (composer.y - dock_h).max(pill.bottom());
    let message = Rect {
        x: safe.right() - gap - button,
        y: (floor - gap - button).max(pill.bottom()),
        w: button,
        h: button,
    };
    let stop = Rect {
        x: message.x - gap - button,
        ..message
    };
    // The buttons give way to the composer, so the transcript runs to the composer or card.
    let transcript_bottom = if composer_h > 0.0 { floor } else { message.y }.max(pill.bottom());
    ChromeRects {
        pill,
        message,
        stop,
        composer,
        drawer_max: Rect {
            x: safe.x,
            y: safe.y,
            w: safe.w,
            h: safe.h * DRAWER_MAX_SHARE,
        },
        transcript_bottom,
        pad_top: pill.bottom() - safe.y,
    }
}

/// How many command suggestions fit above the prompt field: as many as match, up to `max`, and
/// no more than `room_h` holds at `row_h` each. Zero when not even one row fits.
pub fn suggestion_rows(room_h: f32, row_h: f32, wanted: usize, max: usize) -> usize {
    if row_h <= 0.0 || room_h < row_h {
        return 0;
    }
    // Truncation is the point: only whole rows count.
    let fit = (room_h / row_h) as usize;
    fit.min(wanted).min(max)
}

/// The outer content margin.
pub fn margin(scale: f32) -> f32 {
    16.0 * scale
}

/// Whether the agent dropdown shows: only once the session has an agent besides main, and main is
/// always in the host's list, so one entry is main alone.
pub fn agents_bar_visible(listed: usize) -> bool {
    listed > 1
}

/// The text of an agent in the combo box, collapsed or listed. `waiting` marks a pending dialog
/// the reader could otherwise miss; an empty `status` (the viewed agent left the list, so only its
/// id is known) leaves the bare name.
pub fn agent_combo_preview(name: &str, status: &str, waiting: bool) -> String {
    let mark = if waiting { "! " } else { "" };
    if status.is_empty() {
        format!("{mark}{name}")
    } else {
        format!("{mark}{name} {status}")
    }
}

/// Side of the square scan card: as wide as the window allows, shrunk so the paste section below
/// stays on screen, but never under `min_side`.
pub fn card_side(avail_width: f32, avail_height: f32, below_px: f32, min_side: f32) -> f32 {
    avail_width
        .min(min_side.max(avail_height - below_px))
        .max(0.0)
}

/// Degrees clockwise the camera's frame must turn to look upright on a display turned
/// `display_quadrant` quarter turns (`Display.getRotation()`); the formulas Android documents for
/// back- and front-facing cameras, which differ by 180 degrees in landscape.
pub fn preview_rotation(sensor: i32, front_facing: bool, display_quadrant: i32) -> u16 {
    let quadrant = if (0..=3).contains(&display_quadrant) {
        display_quadrant
    } else {
        0
    };
    let turn = if front_facing {
        90 * quadrant
    } else {
        -90 * quadrant
    };
    (sensor + turn).rem_euclid(360) as u16
}

/// UV corners, in the order top-left, top-right, bottom-right, bottom-left of a square card, that
/// show the frame turned `rotation` degrees clockwise and centre-cropped to fill the card, so the
/// card stays full whatever the frame's shape. A rotation that is not a right angle counts as 0.
pub fn fit_cover(src: (u32, u32), rotation: u16) -> [(f32, f32); 4] {
    let (width, height) = (src.0 as f32, src.1 as f32);
    // A frame with no area has nothing to crop; show the whole frame rather than divide by zero.
    let (u0, u1, v0, v1) = if width > 0.0 && height > 0.0 {
        let side = width.min(height);
        let u = (width - side) * 0.5 / width;
        let v = (height - side) * 0.5 / height;
        (u, 1.0 - u, v, 1.0 - v)
    } else {
        (0.0, 1.0, 0.0, 1.0)
    };
    let corners = [(u0, v0), (u1, v0), (u1, v1), (u0, v1)];
    let turns = match rotation {
        90 => 1,
        180 => 2,
        270 => 3,
        _ => 0,
    };
    // Turning the image clockwise moves each source corner one screen corner along.
    std::array::from_fn(|screen| corners[(screen + 4 - turns) % 4])
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: (f32, f32) = (1080.0, 2400.0);

    fn insets(top: f32, left: f32, right: f32, bottom: f32) -> Insets {
        Insets {
            top,
            left,
            right,
            bottom,
            ime_visible: false,
        }
    }

    #[test]
    fn negative_insets_clamp_to_zero() {
        assert_eq!(
            insets(-5.0, -1.0, -20.0, -300.0).clamped(DISPLAY),
            Insets::ZERO
        );
    }

    #[test]
    fn oversize_insets_are_capped_per_edge() {
        let c = insets(2000.0, 2000.0, 2000.0, 2000.0).clamped(DISPLAY);
        assert_eq!(c.top, 960.0);
        assert_eq!(c.left, 432.0);
        assert_eq!(c.right, 432.0);
        // 80 % of the height minus the top inset leaves the bottom 960.
        assert_eq!(c.bottom, 960.0);
    }

    #[test]
    fn a_keyboard_height_bottom_inset_survives() {
        let c = insets(120.0, 0.0, 0.0, 1300.0).clamped(DISPLAY);
        assert_eq!(c.bottom, 1300.0);
    }

    #[test]
    fn a_landscape_keyboard_bottom_inset_survives() {
        let landscape = (2400.0, 1080.0);
        let c = insets(48.0, 0.0, 0.0, 700.0).clamped(landscape);
        assert_eq!(c.bottom, 700.0);
    }

    fn window(bottom: i32, includes_keyboard: bool) -> Option<WindowInsets> {
        Some(WindowInsets {
            top: 100,
            left: 0,
            right: 0,
            bottom,
            includes_keyboard,
            ime_visible: false,
        })
    }

    #[test]
    fn pre_api_30_bottom_is_the_larger_of_bars_and_content_rect() {
        // The content rect stops 800 px above the display bottom: the keyboard.
        let rect = (0, 100, 1080, 1600);
        let i = resolve_insets(window(48, false), rect, DISPLAY);
        assert_eq!(i.bottom, 800.0);
        let i = resolve_insets(window(900, false), rect, DISPLAY);
        assert_eq!(i.bottom, 900.0);
    }

    #[test]
    fn a_keyboard_inclusive_bottom_ignores_the_content_rect() {
        let i = resolve_insets(window(48, true), (0, 100, 1080, 1600), DISPLAY);
        assert_eq!(i.bottom, 48.0);
        assert_eq!(i.top, 100.0);
    }

    #[test]
    fn without_window_insets_the_content_rect_is_used() {
        let i = resolve_insets(None, (0, 100, 1080, 2300), DISPLAY);
        assert_eq!(i, insets(100.0, 0.0, 0.0, 100.0));
        assert_eq!(resolve_insets(None, (0, 0, 0, 0), DISPLAY), Insets::ZERO);
    }

    #[test]
    fn opposing_insets_leave_a_positive_window() {
        for (display, i) in [
            (DISPLAY, insets(0.4 * 2400.0, 0.0, 0.0, 0.6 * 2400.0)),
            (DISPLAY, insets(0.0, 0.4 * 1080.0, 0.6 * 1080.0, 0.0)),
            (DISPLAY, insets(1e9, 1e9, 1e9, 1e9)),
            ((100.0, 50.0), insets(40.0, 40.0, 60.0, 30.0)),
        ] {
            let (_, size) = safe_rect(display, i.clamped(display));
            assert!(size.0 >= display.0 * 0.2 - 0.01, "{size:?}");
            assert!(size.1 >= display.1 * 0.2 - 0.01, "{size:?}");
        }
    }

    #[test]
    fn zero_insets_are_the_whole_display() {
        assert_eq!(safe_rect(DISPLAY, Insets::ZERO), ((0.0, 0.0), DISPLAY));
    }

    #[test]
    fn safe_rect_skips_the_bars() {
        let (pos, size) = safe_rect(DISPLAY, insets(120.0, 0.0, 0.0, 48.0));
        assert_eq!(pos, (0.0, 120.0));
        assert_eq!(size, (1080.0, 2232.0));
    }

    #[test]
    fn an_empty_content_rect_is_no_insets() {
        assert_eq!(Insets::from_content_rect(0, 0, 0, 0, DISPLAY), Insets::ZERO);
        assert_eq!(
            Insets::from_content_rect(0, 0, 1080, 0, DISPLAY),
            Insets::ZERO
        );
    }

    #[test]
    fn a_content_rect_gives_the_uncovered_edges() {
        let i = Insets::from_content_rect(10, 120, 1060, 2352, DISPLAY);
        assert_eq!(i, insets(120.0, 10.0, 20.0, 48.0));
    }

    #[test]
    fn the_agents_bar_hides_while_only_main_exists() {
        assert!(!agents_bar_visible(0));
        assert!(!agents_bar_visible(1));
        assert!(agents_bar_visible(2));
    }

    #[test]
    fn the_combo_preview_names_the_agent_and_its_status() {
        assert_eq!(agent_combo_preview("main", "idle", false), "main idle");
        assert_eq!(
            agent_combo_preview("reviewer", "running", false),
            "reviewer running"
        );
    }

    #[test]
    fn the_combo_preview_marks_a_waiting_dialog() {
        assert_eq!(agent_combo_preview("main", "idle", true), "! main idle");
    }

    #[test]
    fn the_combo_preview_falls_back_to_the_bare_id() {
        assert_eq!(agent_combo_preview("agent-7", "", false), "agent-7");
        assert_eq!(agent_combo_preview("agent-7", "", true), "! agent-7");
    }

    #[test]
    fn card_is_width_limited_on_a_tall_screen() {
        assert_eq!(card_side(900.0, 2000.0, 500.0, 160.0), 900.0);
    }

    #[test]
    fn card_shrinks_to_keep_the_paste_section_visible() {
        assert_eq!(card_side(900.0, 1000.0, 500.0, 160.0), 500.0);
    }

    #[test]
    fn card_keeps_its_minimum_in_landscape() {
        assert_eq!(card_side(1800.0, 400.0, 500.0, 160.0), 160.0);
    }

    #[test]
    fn card_never_goes_negative() {
        assert_eq!(card_side(-5.0, 10.0, 500.0, 160.0), 0.0);
        assert_eq!(card_side(0.0, 0.0, 0.0, 0.0), 0.0);
    }

    fn close(a: [(f32, f32); 4], b: [(f32, f32); 4]) {
        for (p, q) in a.iter().zip(b) {
            assert!(
                (p.0 - q.0).abs() < 1e-6 && (p.1 - q.1).abs() < 1e-6,
                "{a:?} {b:?}"
            );
        }
    }

    #[test]
    fn a_landscape_frame_is_cropped_to_a_centred_square() {
        // 720 of 1280 columns are kept: 280 px cut from each side.
        close(
            fit_cover((1280, 720), 0),
            [
                (0.21875, 0.0),
                (0.78125, 0.0),
                (0.78125, 1.0),
                (0.21875, 1.0),
            ],
        );
    }

    #[test]
    fn a_square_frame_is_shown_whole() {
        close(
            fit_cover((600, 600), 0),
            [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)],
        );
    }

    #[test]
    fn a_quarter_turn_moves_each_corner_along() {
        let (a, b) = (0.21875, 0.78125);
        close(
            fit_cover((1280, 720), 90),
            [(a, 1.0), (a, 0.0), (b, 0.0), (b, 1.0)],
        );
        close(
            fit_cover((1280, 720), 180),
            [(b, 1.0), (a, 1.0), (a, 0.0), (b, 0.0)],
        );
        close(
            fit_cover((1280, 720), 270),
            [(b, 0.0), (b, 1.0), (a, 1.0), (a, 0.0)],
        );
    }

    #[test]
    fn a_bad_rotation_counts_as_none() {
        let upright = fit_cover((1280, 720), 0);
        for bad in [1, 45, 91, 360, 450] {
            close(fit_cover((1280, 720), bad), upright);
        }
    }

    #[test]
    fn an_empty_frame_shows_the_whole_frame() {
        let whole = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        close(fit_cover((0, 720), 0), whole);
    }

    #[test]
    fn preview_rotation_is_sensor_minus_display() {
        for (sensor, expected) in [(90, [90, 0, 270, 180]), (270, [270, 180, 90, 0])] {
            for (quadrant, want) in expected.into_iter().enumerate() {
                assert_eq!(preview_rotation(sensor, false, quadrant as i32), want);
            }
        }
    }

    #[test]
    fn a_front_camera_turns_the_other_way() {
        for (sensor, expected) in [(270, [270, 0, 90, 180]), (90, [90, 180, 270, 0])] {
            for (quadrant, want) in expected.into_iter().enumerate() {
                assert_eq!(preview_rotation(sensor, true, quadrant as i32), want);
            }
        }
    }

    #[test]
    fn preview_rotation_ignores_an_unknown_display_rotation() {
        assert_eq!(preview_rotation(90, false, -1), 90);
        assert_eq!(preview_rotation(90, true, 4), 90);
        assert_eq!(preview_rotation(270, false, i32::MAX), 270);
    }

    const SAFE: Rect = Rect {
        x: 0.0,
        y: 100.0,
        w: 1080.0,
        h: 2200.0,
    };

    fn inside(inner: Rect, outer: Rect) -> bool {
        inner.x >= outer.x - 0.01
            && inner.y >= outer.y - 0.01
            && inner.right() <= outer.right() + 0.01
            && inner.bottom() <= outer.bottom() + 0.01
    }

    #[test]
    fn the_floating_parts_stay_inside_the_safe_rect_with_the_keyboard_up_or_down() {
        for (composer_h, dock_h) in [(0.0, 0.0), (160.0, 0.0), (0.0, 400.0), (160.0, 400.0)] {
            let r = chrome_rects(SAFE, 3.0, composer_h, dock_h);
            for part in [r.pill, r.message, r.stop, r.composer, r.drawer_max] {
                assert!(inside(part, SAFE), "{part:?} with {composer_h} {dock_h}");
            }
            assert!(r.transcript_bottom <= SAFE.bottom());
            assert!(r.transcript_bottom >= r.pill.bottom());
        }
    }

    #[test]
    fn suggestion_rows_are_capped_by_the_match_count_the_maximum_and_the_room() {
        assert_eq!(suggestion_rows(1000.0, 50.0, 3, 6), 3);
        assert_eq!(suggestion_rows(1000.0, 50.0, 20, 6), 6);
        assert_eq!(suggestion_rows(120.0, 50.0, 20, 6), 2);
        assert_eq!(suggestion_rows(200.0, 50.0, 20, 6), 4);
    }

    #[test]
    fn no_suggestion_rows_when_not_even_one_fits() {
        assert_eq!(suggestion_rows(49.0, 50.0, 5, 6), 0);
        assert_eq!(suggestion_rows(-10.0, 50.0, 5, 6), 0);
        assert_eq!(suggestion_rows(100.0, 0.0, 5, 6), 0);
        assert_eq!(suggestion_rows(100.0, 50.0, 0, 6), 0);
    }

    #[test]
    fn the_pill_is_centered_at_the_top_and_the_transcript_clears_it() {
        let r = chrome_rects(SAFE, 3.0, 0.0, 0.0);
        assert!((r.pill.x + r.pill.w * 0.5 - (SAFE.x + SAFE.w * 0.5)).abs() < 0.01);
        assert!(r.pill.y >= SAFE.y);
        assert_eq!(r.pad_top, r.pill.bottom() - SAFE.y);
        assert!(r.pad_top >= r.pill.h);
    }

    #[test]
    fn the_transcript_ends_at_the_top_of_the_buttons_when_nothing_is_docked() {
        let r = chrome_rects(SAFE, 3.0, 0.0, 0.0);
        assert_eq!(r.transcript_bottom, r.message.y);
        assert_eq!(r.stop.y, r.message.y);
        assert!(r.stop.right() < r.message.x);
        assert!(r.message.bottom() < SAFE.bottom());
    }

    #[test]
    fn the_buttons_move_above_a_docked_dialog() {
        let plain = chrome_rects(SAFE, 3.0, 0.0, 0.0);
        let docked = chrome_rects(SAFE, 3.0, 0.0, 500.0);
        assert!(docked.message.bottom() <= SAFE.bottom() - 500.0);
        assert!(docked.message.y < plain.message.y);
        assert!(docked.transcript_bottom < plain.transcript_bottom);
    }

    #[test]
    fn a_card_docked_while_composing_sits_directly_above_the_composer() {
        let r = chrome_rects(SAFE, 3.0, 160.0, 500.0);
        assert_eq!(r.composer.bottom(), SAFE.bottom());
        assert_eq!(r.composer.h, 160.0);
        let card_top = r.composer.y - 500.0;
        assert_eq!(r.transcript_bottom, card_top);
    }

    #[test]
    fn a_card_too_tall_for_the_transcript_never_pushes_it_above_the_pill() {
        let r = chrome_rects(SAFE, 3.0, 160.0, 5000.0);
        assert!(r.transcript_bottom >= r.pill.bottom());
    }

    #[test]
    fn the_drawer_may_take_the_full_width_from_the_safe_top_up_to_85_percent() {
        let r = chrome_rects(SAFE, 3.0, 0.0, 0.0);
        assert_eq!(r.drawer_max.x, SAFE.x);
        assert_eq!(r.drawer_max.y, SAFE.y);
        assert_eq!(r.drawer_max.w, SAFE.w);
        assert!((r.drawer_max.h - SAFE.h * 0.85).abs() < 0.01);
    }

    #[test]
    fn insets_carry_the_keyboard_from_the_window_insets_on_api_30() {
        let shown = Some(WindowInsets {
            top: 100,
            left: 0,
            right: 0,
            bottom: 900,
            includes_keyboard: true,
            ime_visible: true,
        });
        assert!(resolve_insets(shown, (0, 0, 0, 0), DISPLAY).ime_visible);
        let hidden = shown.map(|w| WindowInsets {
            ime_visible: false,
            bottom: 48,
            ..w
        });
        assert!(!resolve_insets(hidden, (0, 0, 0, 0), DISPLAY).ime_visible);
    }

    #[test]
    fn before_api_30_the_keyboard_shows_when_the_content_rect_stops_above_the_bars() {
        // The content rect stops 800 px above the display bottom; the bars take 48.
        let rect = (0, 100, 1080, 1600);
        assert!(resolve_insets(window(48, false), rect, DISPLAY).ime_visible);
        // The content rect only clears the bars: no keyboard.
        let rect = (0, 100, 1080, 2352);
        assert!(!resolve_insets(window(48, false), rect, DISPLAY).ime_visible);
        assert!(!resolve_insets(None, (0, 100, 1080, 1600), DISPLAY).ime_visible);
    }
}
