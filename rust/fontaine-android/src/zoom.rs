//! Pinch-to-zoom of the transcript text: the gesture math, the clamp, the scroll anchoring and the
//! multi-touch routing. It holds no ImGui or Android types: the caller feeds it pointer positions
//! and applies what it returns.

use crate::select;

/// Smallest transcript text scale, as a factor of the 18 dp base (about 11 dp).
pub const MIN_TEXT_SCALE: f32 = 0.6;
/// Largest transcript text scale (45 dp).
pub const MAX_TEXT_SCALE: f32 = 2.5;
pub const DEFAULT_TEXT_SCALE: f32 = 1.0;

/// Clamps to the bounds; a non-finite value (a corrupt file, a zero-distance pinch) is the default.
pub fn clamp_text_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(MIN_TEXT_SCALE, MAX_TEXT_SCALE)
    } else {
        DEFAULT_TEXT_SCALE
    }
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn midpoint(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5)
}

/// A two-finger pinch: the scale follows the ratio of the finger distance to the distance when
/// the second finger landed.
#[derive(Debug, Default)]
pub struct Pinch {
    start_distance: f32,
    start_scale: f32,
    active: bool,
}

impl Pinch {
    /// Records the finger distance and the scale when the second finger lands. `slop` is the
    /// touch slop in pixels; fingers closer than that start nothing, so the ratio never divides by
    /// a near-zero distance. Returns whether a pinch started.
    pub fn start(&mut self, a: (f32, f32), b: (f32, f32), scale: f32, slop: f32) -> bool {
        let d = distance(a, b);
        self.active = d.is_finite() && d >= slop && d > 0.0;
        if self.active {
            self.start_distance = d;
            self.start_scale = scale;
        }
        self.active
    }

    /// The new clamped scale, or `None` when no pinch is active.
    pub fn update(&mut self, a: (f32, f32), b: (f32, f32)) -> Option<f32> {
        self.active
            .then(|| clamp_text_scale(self.start_scale * distance(a, b) / self.start_distance))
    }

    /// Returns whether a pinch was active.
    pub fn end(&mut self) -> bool {
        std::mem::take(&mut self.active)
    }

    pub fn is_active(&self) -> bool {
        self.active
    }
}

/// Horizontal only: the scroll offset that keeps the content under `focus` (a distance from the
/// view's left edge, in pixels) in place when the text widens by `ratio`.
pub fn anchored_scroll(scroll: f32, focus: f32, ratio: f32) -> f32 {
    ((scroll + focus) * ratio - focus).max(0.0)
}

/// The block under `focus` in `spans` (block spans in content coordinates) and how far down that
/// block the focus sits, clamped to 0..=1; a focus in a gap takes the nearest block. `None` when
/// there are no blocks.
pub fn anchor(spans: &[(f32, f32)], focus: f32) -> Option<(usize, f32)> {
    let at = select::block_at(spans, focus)?;
    let (top, bottom) = spans[at];
    let height = bottom - top;
    let fraction = if height > 0.0 {
        ((focus - top) / height).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Some((at, fraction))
}

/// Where the point `fraction` down block `at` of `spans` (content coordinates) lands once the
/// text is `ratio` times as tall. The gaps between blocks are item spacing and do not scale, so
/// only the blocks do; scaling whole coordinates would drift by the gaps times the ratio.
pub fn scaled_anchor_y(spans: &[(f32, f32)], at: usize, fraction: f32, ratio: f32) -> f32 {
    let mut y = spans.first().map_or(0.0, |s| s.0);
    for (i, &(top, bottom)) in spans.iter().enumerate().take(at + 1) {
        let height = (bottom - top) * ratio;
        if i == at {
            return y + fraction * height;
        }
        let next_top = spans[i + 1].0;
        y += height + (next_top - bottom);
    }
    y
}

/// The scroll offset that puts `fraction` of `span` (content coordinates, as drawn at the new
/// size) `focus` pixels below the view's top.
pub fn anchored_scroll_y(span: (f32, f32), fraction: f32, focus: f32) -> f32 {
    (span.0 + fraction * (span.1 - span.0) - focus).max(0.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchAction {
    Down,
    PointerDown,
    Move,
    PointerUp,
    Up,
    Cancel,
}

/// What to do with one touch event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Route {
    /// Give it to ImGui as before.
    Forward,
    /// Drop it.
    Suppress,
    /// A pinch began: cancel the first finger's press. The scale to draw.
    StartPinch(f32),
    /// The pinch moved: the new scale.
    Pinch(f32),
    /// A finger lifted or the gesture was cancelled: save the scale.
    EndPinch,
}

/// Multi-touch routing: tracks the first two pointers by id and owns the `Pinch`. After a pinch
/// ends the remaining finger is suppressed until every finger is up, so ending a pinch never turns
/// into a drag or a tap.
#[derive(Debug, Default)]
pub struct TouchRouter {
    pinch: Pinch,
    first: Option<i32>,
    second: Option<i32>,
    suppressing: bool,
    centre: Option<(f32, f32)>,
}

impl TouchRouter {
    /// `pointers` are the (id, position) of every finger down in the event and `pointer` is the
    /// id the action is for. `may_start` is whether a pinch may begin now.
    pub fn route(
        &mut self,
        action: TouchAction,
        pointer: i32,
        pointers: &[(i32, (f32, f32))],
        scale: f32,
        slop: f32,
        may_start: bool,
    ) -> Route {
        let position = |id: i32| {
            pointers
                .iter()
                .find(|(other, _)| *other == id)
                .map(|&(_, at)| at)
        };
        match action {
            TouchAction::Down => {
                self.reset();
                self.first = Some(pointer);
                Route::Forward
            }
            TouchAction::PointerDown => {
                if self.suppressing || self.pinch.is_active() {
                    return Route::Suppress;
                }
                if may_start
                    && pointers.len() == 2
                    && let Some(first) = self.first.filter(|&first| first != pointer)
                    && let (Some(a), Some(b)) = (position(first), position(pointer))
                    && self.pinch.start(a, b, scale, slop)
                {
                    self.second = Some(pointer);
                    self.centre = Some(midpoint(a, b));
                    return Route::StartPinch(scale);
                }
                Route::Forward
            }
            TouchAction::Move => {
                if self.pinch.is_active() {
                    let fingers = self.first.zip(self.second);
                    let at = fingers.and_then(|(a, b)| position(a).zip(position(b)));
                    return match at {
                        Some((a, b)) => match self.pinch.update(a, b) {
                            Some(scale) => {
                                self.centre = Some(midpoint(a, b));
                                Route::Pinch(scale)
                            }
                            None => Route::Suppress,
                        },
                        None => Route::Suppress,
                    };
                }
                if self.suppressing {
                    Route::Suppress
                } else {
                    Route::Forward
                }
            }
            TouchAction::PointerUp => {
                if self.pinch.is_active()
                    && (Some(pointer) == self.first || Some(pointer) == self.second)
                {
                    self.pinch.end();
                    self.suppressing = true;
                    self.centre = None;
                    Route::EndPinch
                } else if self.suppressing || self.pinch.is_active() {
                    Route::Suppress
                } else {
                    Route::Forward
                }
            }
            TouchAction::Up | TouchAction::Cancel => {
                let pinching = self.pinch.is_active();
                let suppressed = self.suppressing;
                self.reset();
                if pinching {
                    Route::EndPinch
                } else if suppressed {
                    Route::Suppress
                } else {
                    Route::Forward
                }
            }
        }
    }

    pub fn is_pinching(&self) -> bool {
        self.pinch.is_active()
    }

    /// The midpoint of the two fingers as of the last event of the pinch.
    pub fn centre(&self) -> Option<(f32, f32)> {
        self.centre
    }

    fn reset(&mut self) {
        self.pinch.end();
        self.first = None;
        self.second = None;
        self.suppressing = false;
        self.centre = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOP: f32 = 8.0;

    fn pinch_at(distance: f32) -> Pinch {
        let mut pinch = Pinch::default();
        assert!(pinch.start((0.0, 0.0), (distance, 0.0), 1.0, SLOP));
        pinch
    }

    #[test]
    fn spreading_to_twice_the_distance_doubles_the_scale() {
        let mut pinch = pinch_at(100.0);
        assert_eq!(pinch.update((0.0, 0.0), (200.0, 0.0)), Some(2.0));
    }

    #[test]
    fn pinching_to_half_halves_the_scale() {
        let mut pinch = pinch_at(100.0);
        assert_eq!(pinch.update((0.0, 0.0), (50.0, 0.0)), Some(0.6));
        let mut from_larger = Pinch::default();
        from_larger.start((0.0, 0.0), (0.0, 100.0), 1.5, SLOP);
        assert_eq!(from_larger.update((0.0, 0.0), (0.0, 50.0)), Some(0.75));
    }

    #[test]
    fn the_scale_clamps_at_both_bounds() {
        let mut pinch = pinch_at(100.0);
        assert_eq!(
            pinch.update((0.0, 0.0), (1000.0, 0.0)),
            Some(MAX_TEXT_SCALE)
        );
        assert_eq!(pinch.update((0.0, 0.0), (1.0, 0.0)), Some(MIN_TEXT_SCALE));
        assert_eq!(pinch.update((0.0, 0.0), (0.0, 0.0)), Some(MIN_TEXT_SCALE));
    }

    #[test]
    fn update_is_none_before_start_and_after_end() {
        let mut pinch = Pinch::default();
        assert_eq!(pinch.update((0.0, 0.0), (10.0, 0.0)), None);
        assert!(!pinch.end());
        let mut pinch = pinch_at(100.0);
        assert!(pinch.is_active());
        assert!(pinch.end());
        assert!(!pinch.is_active());
        assert_eq!(pinch.update((0.0, 0.0), (10.0, 0.0)), None);
    }

    #[test]
    fn fingers_closer_than_the_slop_start_nothing() {
        let mut pinch = Pinch::default();
        assert!(!pinch.start((0.0, 0.0), (3.0, 4.0), 1.0, SLOP));
        assert!(!pinch.is_active());
        assert!(!pinch.start((5.0, 5.0), (5.0, 5.0), 1.0, 0.0));
        assert!(pinch.start((0.0, 0.0), (6.0, 8.0), 1.0, SLOP));
    }

    #[test]
    fn a_failed_start_ends_a_pinch_that_was_running() {
        let mut pinch = pinch_at(100.0);
        assert!(!pinch.start((0.0, 0.0), (1.0, 0.0), 1.0, SLOP));
        assert!(!pinch.is_active());
    }

    #[test]
    fn clamp_maps_non_finite_to_the_default() {
        assert_eq!(clamp_text_scale(f32::NAN), DEFAULT_TEXT_SCALE);
        assert_eq!(clamp_text_scale(f32::INFINITY), DEFAULT_TEXT_SCALE);
        assert_eq!(clamp_text_scale(f32::NEG_INFINITY), DEFAULT_TEXT_SCALE);
        assert_eq!(clamp_text_scale(0.0), MIN_TEXT_SCALE);
        assert_eq!(clamp_text_scale(9.0), MAX_TEXT_SCALE);
        assert_eq!(clamp_text_scale(1.25), 1.25);
    }

    #[test]
    fn anchored_scroll_keeps_the_focus_point_fixed() {
        let (scroll, focus, ratio) = (120.0_f32, 80.0, 1.5);
        let after = anchored_scroll(scroll, focus, ratio);
        let before_offset = scroll + focus;
        let after_offset = after + focus;
        assert!((before_offset - after_offset / ratio).abs() < 1e-4);
    }

    #[test]
    fn anchored_scroll_never_goes_negative() {
        assert_eq!(anchored_scroll(0.0, 100.0, 0.5), 0.0);
        assert_eq!(anchored_scroll(10.0, 0.0, 0.1), 1.0);
        assert_eq!(anchored_scroll(0.0, 10.0, 0.1), 0.0);
    }

    #[test]
    fn anchor_finds_the_block_and_fraction_under_the_focus() {
        let spans = [(0.0, 20.0), (30.0, 70.0), (80.0, 100.0)];
        assert_eq!(anchor(&spans, 50.0), Some((1, 0.5)));
        assert_eq!(anchor(&spans, 0.0), Some((0, 0.0)));
        // A gap takes the nearest block and clamps the fraction.
        assert_eq!(anchor(&spans, 22.0), Some((0, 1.0)));
        assert_eq!(anchor(&spans, 28.0), Some((1, 0.0)));
        assert_eq!(anchor(&spans, 500.0), Some((2, 1.0)));
        assert_eq!(anchor(&[], 10.0), None);
        assert_eq!(anchor(&[(5.0, 5.0)], 5.0), Some((0, 0.0)));
    }

    #[test]
    fn anchored_scroll_y_puts_the_fraction_at_the_focus() {
        let scroll = anchored_scroll_y((300.0, 340.0), 0.25, 100.0);
        assert_eq!(scroll, 210.0);
        // The point is 300 + 10 - scroll = 100 below the top.
        assert_eq!(300.0 + 0.25 * 40.0 - scroll, 100.0);
        assert_eq!(anchored_scroll_y((10.0, 30.0), 0.5, 500.0), 0.0);
    }

    fn two(a: (f32, f32), b: (f32, f32)) -> [(i32, (f32, f32)); 2] {
        [(7, a), (9, b)]
    }

    fn started() -> TouchRouter {
        let mut router = TouchRouter::default();
        let first = [(7, (100.0, 100.0))];
        assert_eq!(
            router.route(TouchAction::Down, 7, &first, 1.0, SLOP, true),
            Route::Forward
        );
        let both = two((100.0, 100.0), (200.0, 100.0));
        assert_eq!(
            router.route(TouchAction::PointerDown, 9, &both, 1.0, SLOP, true),
            Route::StartPinch(1.0)
        );
        router
    }

    #[test]
    fn a_second_finger_starts_a_pinch_and_moves_update_it() {
        let mut router = started();
        assert!(router.is_pinching());
        assert_eq!(router.centre(), Some((150.0, 100.0)));
        let wider = two((100.0, 100.0), (300.0, 100.0));
        assert_eq!(
            router.route(TouchAction::Move, 7, &wider, 1.0, SLOP, true),
            Route::Pinch(2.0)
        );
        assert_eq!(router.centre(), Some((200.0, 100.0)));
    }

    #[test]
    fn a_second_finger_is_forwarded_when_a_pinch_may_not_start() {
        let mut router = TouchRouter::default();
        router.route(TouchAction::Down, 7, &[(7, (1.0, 1.0))], 1.0, SLOP, false);
        let both = two((1.0, 1.0), (200.0, 1.0));
        assert_eq!(
            router.route(TouchAction::PointerDown, 9, &both, 1.0, SLOP, false),
            Route::Forward
        );
        assert!(!router.is_pinching());
        assert_eq!(
            router.route(TouchAction::Move, 7, &both, 1.0, SLOP, false),
            Route::Forward
        );
        assert_eq!(
            router.route(TouchAction::PointerUp, 9, &both, 1.0, SLOP, false),
            Route::Forward
        );
        assert_eq!(
            router.route(TouchAction::Up, 7, &[(7, (1.0, 1.0))], 1.0, SLOP, false),
            Route::Forward
        );
    }

    #[test]
    fn lifting_a_finger_ends_the_pinch_and_the_other_is_suppressed_until_all_are_up() {
        let mut router = started();
        let both = two((100.0, 100.0), (300.0, 100.0));
        assert_eq!(
            router.route(TouchAction::PointerUp, 9, &both, 1.0, SLOP, true),
            Route::EndPinch
        );
        assert!(!router.is_pinching());
        let rest = [(7, (120.0, 100.0))];
        assert_eq!(
            router.route(TouchAction::Move, 7, &rest, 1.0, SLOP, true),
            Route::Suppress
        );
        assert_eq!(
            router.route(TouchAction::Up, 7, &rest, 1.0, SLOP, true),
            Route::Suppress
        );
        // The next touch is a fresh one.
        assert_eq!(
            router.route(TouchAction::Down, 7, &rest, 1.0, SLOP, true),
            Route::Forward
        );
        assert_eq!(
            router.route(TouchAction::Move, 7, &rest, 1.0, SLOP, true),
            Route::Forward
        );
    }

    #[test]
    fn a_cancel_ends_the_pinch() {
        let mut router = started();
        let both = two((100.0, 100.0), (200.0, 100.0));
        assert_eq!(
            router.route(TouchAction::Cancel, 7, &both, 1.0, SLOP, true),
            Route::EndPinch
        );
        assert!(!router.is_pinching());
        assert_eq!(
            router.route(TouchAction::Move, 7, &both, 1.0, SLOP, true),
            Route::Forward
        );
    }

    #[test]
    fn fingers_landing_closer_than_the_slop_start_nothing() {
        let mut router = TouchRouter::default();
        router.route(TouchAction::Down, 7, &[(7, (1.0, 1.0))], 1.0, SLOP, true);
        let both = two((1.0, 1.0), (4.0, 1.0));
        assert_eq!(
            router.route(TouchAction::PointerDown, 9, &both, 1.0, SLOP, true),
            Route::Forward
        );
        assert!(!router.is_pinching());
    }

    #[test]
    fn down_and_pointer_down_in_one_batch_start_a_pinch() {
        // Both fingers are in the event list of the second action, as when they land together.
        let mut router = TouchRouter::default();
        let both = two((100.0, 100.0), (200.0, 100.0));
        assert_eq!(
            router.route(TouchAction::Down, 7, &both[..1], 1.0, SLOP, true),
            Route::Forward
        );
        assert_eq!(
            router.route(TouchAction::PointerDown, 9, &both, 1.0, SLOP, true),
            Route::StartPinch(1.0)
        );
    }

    #[test]
    fn a_third_finger_is_ignored_during_a_pinch() {
        let mut router = started();
        let three = [(7, (100.0, 100.0)), (9, (200.0, 100.0)), (11, (50.0, 50.0))];
        assert_eq!(
            router.route(TouchAction::PointerDown, 11, &three, 1.0, SLOP, true),
            Route::Suppress
        );
        assert_eq!(
            router.route(TouchAction::PointerUp, 11, &three, 1.0, SLOP, true),
            Route::Suppress
        );
        assert!(router.is_pinching());
    }

    #[test]
    fn a_third_finger_does_not_start_a_pinch_by_itself() {
        let mut router = TouchRouter::default();
        router.route(TouchAction::Down, 7, &[(7, (1.0, 1.0))], 1.0, SLOP, false);
        let three = [(7, (1.0, 1.0)), (9, (100.0, 1.0)), (11, (200.0, 1.0))];
        assert_eq!(
            router.route(TouchAction::PointerDown, 11, &three, 1.0, SLOP, true),
            Route::Forward
        );
    }
}
