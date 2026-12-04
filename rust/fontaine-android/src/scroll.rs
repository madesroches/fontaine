//! Touch-drag scrolling with fling momentum. It holds no ImGui types: the caller feeds it the
//! pointer's position and the time, and applies the whole-pixel deltas it returns. `DragScroll`
//! follows one axis; `Pan` pairs two of them with a per-drag axis lock.

/// Friction of a fling: its speed decays as `exp(-FRICTION * t)`.
pub const FRICTION: f32 = 4.0;
/// Slowest release speed that still starts a fling, in dp/s.
pub const MIN_FLING_DP: f32 = 50.0;
/// A fling slower than this stops, in dp/s.
pub const STOP_SPEED_DP: f32 = 20.0;
/// Fastest fling, in dp/s.
pub const MAX_SPEED_DP: f32 = 8000.0;
/// The release velocity comes from the movement within this long before lift-off.
pub(crate) const VELOCITY_WINDOW: f32 = 0.1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Dragging,
    Flinging,
}

#[derive(Debug, Default)]
pub struct DragScroll {
    phase: Phase,
    /// A touch that began over the transcript is still held, whether or not it passed the slop.
    pressed: bool,
    start_y: f32,
    last_y: f32,
    /// Pointer samples `(time, y)` within the velocity window.
    samples: Vec<(f32, f32)>,
    /// Fling speed in scroll pixels per second; positive scrolls down.
    velocity: f32,
    /// The part of a delta below one pixel, carried to the next call because ImGui rounds the
    /// scroll offset to whole pixels.
    carry: f32,
}

impl DragScroll {
    /// A press began over the transcript. Returns true when it interrupted a running fling, so
    /// that touch must not activate a row.
    pub fn press(&mut self, y: f32, now: f32) -> bool {
        let interrupted = self.phase == Phase::Flinging;
        self.phase = Phase::Idle;
        self.pressed = true;
        self.start_y = y;
        self.last_y = y;
        self.velocity = 0.0;
        self.carry = 0.0;
        self.samples.clear();
        self.samples.push((now, y));
        interrupted
    }

    /// A press the transcript did not take: drops a touch left held by a release that was never
    /// delivered, so it cannot drive a later drag.
    pub fn abandon_press(&mut self) {
        self.pressed = false;
        self.samples.clear();
        if self.phase == Phase::Dragging {
            self.stop();
        }
    }

    /// The pointer moved while held. Returns the pixels to scroll by: nothing until the movement
    /// passes `slop`, then everything accumulated so far so the content does not jump.
    pub fn drag(&mut self, y: f32, now: f32, slop: f32) -> f32 {
        if !self.pressed {
            return 0.0;
        }
        self.samples.push((now, y));
        self.samples.retain(|&(t, _)| now - t <= VELOCITY_WINDOW);
        if self.phase != Phase::Dragging {
            if (y - self.start_y).abs() <= slop {
                return 0.0;
            }
            self.phase = Phase::Dragging;
        }
        // The content follows the finger, so the scroll offset moves the opposite way.
        let moved = -(y - self.last_y);
        self.last_y = y;
        self.whole_pixels(moved)
    }

    /// The finger lifted. Starts a fling when it was moving fast enough just before.
    pub fn release(&mut self, now: f32, scale: f32) {
        if !self.pressed {
            return;
        }
        self.pressed = false;
        if self.phase != Phase::Dragging {
            self.phase = Phase::Idle;
            return;
        }
        self.samples.retain(|&(t, _)| now - t <= VELOCITY_WINDOW);
        let speed = match (self.samples.first(), self.samples.last()) {
            (Some(&(t0, y0)), Some(&(t1, y1))) if t1 > t0 => -(y1 - y0) / (t1 - t0),
            _ => 0.0,
        };
        self.samples.clear();
        let max = MAX_SPEED_DP * scale;
        if speed.abs() >= MIN_FLING_DP * scale {
            self.velocity = speed.clamp(-max, max);
            self.phase = Phase::Flinging;
        } else {
            self.stop();
        }
    }

    /// Advances a fling by `dt` seconds and returns the whole pixels to scroll by.
    pub fn step(&mut self, dt: f32, scale: f32) -> f32 {
        if self.phase != Phase::Flinging {
            return 0.0;
        }
        let decay = (-FRICTION * dt).exp();
        let moved = self.velocity / FRICTION * (1.0 - decay);
        self.velocity *= decay;
        let whole = self.whole_pixels(moved);
        if self.velocity.abs() < STOP_SPEED_DP * scale {
            self.stop();
        }
        whole
    }

    /// The view is at an edge in the direction the fling moves: stops it.
    pub fn hit_edge(&mut self) {
        self.cancel();
    }

    /// Stops a fling.
    pub fn cancel(&mut self) {
        if self.phase == Phase::Flinging {
            self.stop();
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.phase == Phase::Dragging
    }

    /// True while dragging or flinging.
    pub fn is_active(&self) -> bool {
        self.phase != Phase::Idle
    }

    pub fn is_flinging(&self) -> bool {
        self.phase == Phase::Flinging
    }

    /// The fling's speed in scroll pixels per second; positive scrolls down, zero when not
    /// flinging.
    pub fn velocity(&self) -> f32 {
        if self.phase == Phase::Flinging {
            self.velocity
        } else {
            0.0
        }
    }

    fn stop(&mut self) {
        self.phase = Phase::Idle;
        self.velocity = 0.0;
        self.carry = 0.0;
    }

    fn whole_pixels(&mut self, delta: f32) -> f32 {
        let total = self.carry + delta;
        let whole = total.trunc();
        self.carry = total - whole;
        whole
    }
}

/// How much further one axis of a drag must go than the other for the drag to keep to it.
const AXIS_LOCK_RATIO: f32 = 2.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Lock {
    /// The finger has not left the slop yet.
    #[default]
    Undecided,
    Vertical,
    Horizontal,
    Both,
}

/// Two-axis touch panning: a `DragScroll` for each axis and a lock, decided once per drag when
/// the finger leaves the slop, that keeps a mostly vertical drag from drifting sideways and a
/// mostly horizontal one from jumping vertically. A fling continues only on the locked axes.
#[derive(Debug, Default)]
pub struct Pan {
    x: DragScroll,
    y: DragScroll,
    lock: Lock,
    pressed: bool,
    start: (f32, f32),
}

impl Pan {
    /// A press began over the transcript. Returns true when it interrupted a running fling.
    pub fn press(&mut self, x: f32, y: f32, now: f32) -> bool {
        self.lock = Lock::Undecided;
        self.pressed = true;
        self.start = (x, y);
        let across = self.x.press(x, now);
        let down = self.y.press(y, now);
        across || down
    }

    pub fn abandon_press(&mut self) {
        self.pressed = false;
        self.x.abandon_press();
        self.y.abandon_press();
    }

    /// The pointer moved while held. Returns the pixels to scroll by on each axis, `(x, y)`.
    pub fn drag(&mut self, x: f32, y: f32, now: f32, slop: f32) -> (f32, f32) {
        if !self.pressed {
            return (0.0, 0.0);
        }
        if self.lock == Lock::Undecided {
            let (dx, dy) = ((x - self.start.0).abs(), (y - self.start.1).abs());
            if dx.hypot(dy) <= slop {
                return (0.0, 0.0);
            }
            self.lock = if dy >= AXIS_LOCK_RATIO * dx {
                Lock::Vertical
            } else if dx >= AXIS_LOCK_RATIO * dy {
                Lock::Horizontal
            } else {
                Lock::Both
            };
        }
        let across = if self.moves_x() {
            self.x.drag(x, now, slop)
        } else {
            0.0
        };
        let down = if self.moves_y() {
            self.y.drag(y, now, slop)
        } else {
            0.0
        };
        (across, down)
    }

    /// The finger lifted: each locked axis may start its fling.
    pub fn release(&mut self, now: f32, scale: f32) {
        if !self.pressed {
            return;
        }
        self.pressed = false;
        if self.moves_x() {
            self.x.release(now, scale);
        } else {
            self.x.abandon_press();
        }
        if self.moves_y() {
            self.y.release(now, scale);
        } else {
            self.y.abandon_press();
        }
    }

    /// Advances the flings by `dt` seconds and returns the whole pixels to scroll by, `(x, y)`.
    pub fn step(&mut self, dt: f32, scale: f32) -> (f32, f32) {
        (self.x.step(dt, scale), self.y.step(dt, scale))
    }

    /// Stops both flings.
    pub fn cancel(&mut self) {
        self.x.cancel();
        self.y.cancel();
    }

    /// The horizontal view is at an edge in the direction its fling moves.
    pub fn hit_edge_x(&mut self) {
        self.x.hit_edge();
    }

    /// The vertical view is at an edge in the direction its fling moves.
    pub fn hit_edge_y(&mut self) {
        self.y.hit_edge();
    }

    pub fn is_dragging(&self) -> bool {
        self.x.is_dragging() || self.y.is_dragging()
    }

    /// True while dragging or flinging on either axis.
    pub fn is_active(&self) -> bool {
        self.x.is_active() || self.y.is_active()
    }

    /// The drag's axis lock is horizontal: mostly sideways, not diagonal.
    pub fn is_horizontal(&self) -> bool {
        self.lock == Lock::Horizontal
    }

    pub fn is_flinging_x(&self) -> bool {
        self.x.is_flinging()
    }

    pub fn is_flinging_y(&self) -> bool {
        self.y.is_flinging()
    }

    pub fn velocity_x(&self) -> f32 {
        self.x.velocity()
    }

    pub fn velocity_y(&self) -> f32 {
        self.y.velocity()
    }

    fn moves_x(&self) -> bool {
        matches!(self.lock, Lock::Horizontal | Lock::Both)
    }

    fn moves_y(&self) -> bool {
        matches!(self.lock, Lock::Vertical | Lock::Both)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOP: f32 = 10.0;

    fn flick(scroll: &mut DragScroll) {
        scroll.press(500.0, 0.0);
        scroll.drag(450.0, 0.016, SLOP);
        scroll.drag(400.0, 0.032, SLOP);
        scroll.drag(350.0, 0.048, SLOP);
        scroll.release(0.05, 1.0);
    }

    #[test]
    fn drag_below_slop_scrolls_nothing() {
        let mut scroll = DragScroll::default();
        scroll.press(100.0, 0.0);
        assert_eq!(scroll.drag(95.0, 0.01, SLOP), 0.0);
        assert_eq!(scroll.drag(91.0, 0.02, SLOP), 0.0);
        assert!(!scroll.is_dragging());
        assert!(!scroll.is_active());
    }

    #[test]
    fn crossing_slop_returns_everything_once_then_deltas() {
        let mut scroll = DragScroll::default();
        scroll.press(100.0, 0.0);
        assert_eq!(scroll.drag(95.0, 0.01, SLOP), 0.0);
        // Finger up 20 px scrolls the content down by 20.
        assert_eq!(scroll.drag(80.0, 0.02, SLOP), 20.0);
        assert!(scroll.is_dragging());
        assert_eq!(scroll.drag(70.0, 0.03, SLOP), 10.0);
        assert_eq!(scroll.drag(75.0, 0.04, SLOP), -5.0);
    }

    #[test]
    fn drag_without_press_is_ignored() {
        let mut scroll = DragScroll::default();
        assert_eq!(scroll.drag(0.0, 0.0, SLOP), 0.0);
        assert_eq!(scroll.drag(500.0, 0.1, SLOP), 0.0);
        assert!(!scroll.is_active());
    }

    #[test]
    fn fast_flick_flings_with_decaying_travel_until_idle() {
        let mut scroll = DragScroll::default();
        flick(&mut scroll);
        assert!(scroll.is_flinging());
        assert!(scroll.velocity() > 0.0);
        let mut steps = 0;
        let mut previous = f32::MAX;
        let mut travelled = 0.0;
        while scroll.is_active() {
            let delta = scroll.step(0.016, 1.0);
            assert!(delta >= 0.0);
            // Whole-pixel rounding lets a step differ by one pixel from the exact decay.
            assert!(delta <= previous + 1.0);
            previous = delta;
            travelled += delta;
            steps += 1;
            assert!(steps < 1000, "the fling never stopped");
        }
        assert!(travelled > 0.0);
        assert_eq!(scroll.step(0.016, 1.0), 0.0);
        assert_eq!(scroll.phase, Phase::Idle);
    }

    #[test]
    fn upward_scroll_flings_negative() {
        let mut scroll = DragScroll::default();
        scroll.press(100.0, 0.0);
        scroll.drag(150.0, 0.016, SLOP);
        scroll.drag(200.0, 0.032, SLOP);
        scroll.release(0.033, 1.0);
        assert!(scroll.velocity() < 0.0);
        assert!(scroll.step(0.016, 1.0) < 0.0);
    }

    #[test]
    fn pause_before_lift_off_starts_no_fling() {
        let mut scroll = DragScroll::default();
        scroll.press(500.0, 0.0);
        scroll.drag(450.0, 0.016, SLOP);
        scroll.drag(400.0, 0.032, SLOP);
        scroll.release(0.2, 1.0);
        assert!(!scroll.is_active());
        assert_eq!(scroll.step(0.016, 1.0), 0.0);
    }

    #[test]
    fn slow_release_starts_no_fling() {
        let mut scroll = DragScroll::default();
        scroll.press(500.0, 0.0);
        scroll.drag(498.0, 0.05, 1.0);
        scroll.drag(497.0, 0.1, 1.0);
        scroll.release(0.1, 1.0);
        assert!(!scroll.is_active());
    }

    #[test]
    fn velocity_is_clamped() {
        let mut scroll = DragScroll::default();
        scroll.press(100_000.0, 0.0);
        scroll.drag(0.0, 0.001, SLOP);
        scroll.release(0.002, 1.0);
        assert_eq!(scroll.velocity(), MAX_SPEED_DP);
        let mut scaled = DragScroll::default();
        scaled.press(100_000.0, 0.0);
        scaled.drag(0.0, 0.001, SLOP);
        scaled.release(0.002, 3.0);
        assert_eq!(scaled.velocity(), MAX_SPEED_DP * 3.0);
    }

    #[test]
    fn press_stops_a_fling_and_reports_it() {
        let mut scroll = DragScroll::default();
        flick(&mut scroll);
        assert!(scroll.press(300.0, 1.0));
        assert!(!scroll.is_active());
        assert_eq!(scroll.step(0.016, 1.0), 0.0);
    }

    #[test]
    fn press_when_idle_reports_no_interruption() {
        let mut scroll = DragScroll::default();
        assert!(!scroll.press(300.0, 0.0));
        scroll.release(0.01, 1.0);
        assert!(!scroll.press(300.0, 1.0));
    }

    #[test]
    fn sub_pixel_drags_carry_and_sum_to_whole_pixels() {
        let mut scroll = DragScroll::default();
        scroll.press(1000.0, 0.0);
        // Get past the slop, then move 0.3 px per call.
        let first = scroll.drag(985.0, 0.001, SLOP);
        assert_eq!(first, 15.0);
        let mut total = 0.0;
        let mut y = 985.0;
        for i in 0..100 {
            y -= 0.3;
            let delta = scroll.drag(y, 0.002 + i as f32 * 0.001, SLOP);
            assert_eq!(delta, delta.trunc());
            total += delta;
        }
        // 30 px of movement, less the remainder still carried.
        assert!((29.0..=30.0).contains(&total), "total {total}");
    }

    #[test]
    fn sub_pixel_steps_carry_and_return_whole_numbers() {
        let mut scroll = DragScroll::default();
        // 60 dp/s is just above the fling minimum: about 0.9 px per 16 ms step at first.
        scroll.press(100.0, 0.0);
        scroll.drag(94.0, 0.05, 1.0);
        scroll.drag(88.0, 0.1, 1.0);
        scroll.release(0.1, 1.0);
        assert!(scroll.is_flinging());
        let mut total = 0.0;
        let mut zero_steps = 0;
        while scroll.is_active() {
            let delta = scroll.step(0.016, 1.0);
            assert_eq!(delta, delta.trunc());
            if delta == 0.0 {
                zero_steps += 1;
            }
            total += delta;
        }
        assert!(zero_steps > 0, "expected some steps under one pixel");
        assert!(total > 0.0);
    }

    #[test]
    fn abandoned_press_no_longer_drags_or_releases() {
        let mut scroll = DragScroll::default();
        scroll.press(500.0, 0.0);
        scroll.drag(450.0, 0.016, SLOP);
        scroll.abandon_press();
        assert!(!scroll.is_active());
        assert_eq!(scroll.drag(300.0, 0.032, SLOP), 0.0);
        scroll.release(0.033, 1.0);
        assert!(!scroll.is_active());
    }

    #[test]
    fn hit_edge_stops_a_fling() {
        let mut scroll = DragScroll::default();
        flick(&mut scroll);
        scroll.hit_edge();
        assert!(!scroll.is_active());
        assert_eq!(scroll.step(0.016, 1.0), 0.0);
    }

    #[test]
    fn a_tiny_step_does_not_stop_a_fling() {
        let mut scroll = DragScroll::default();
        flick(&mut scroll);
        assert_eq!(scroll.step(0.000_01, 1.0), 0.0);
        assert!(scroll.is_flinging());
    }

    #[test]
    fn constants_are_pinned() {
        assert_eq!(FRICTION, 4.0);
        assert_eq!(MIN_FLING_DP, 50.0);
        assert_eq!(STOP_SPEED_DP, 20.0);
        assert_eq!(MAX_SPEED_DP, 8000.0);
    }

    #[test]
    fn scale_scales_the_thresholds() {
        // 80 px/s: a fling at scale 1 (min 50), none at scale 2 (min 100).
        let release_at = |scale: f32| {
            let mut scroll = DragScroll::default();
            scroll.press(100.0, 0.0);
            scroll.drag(96.0, 0.05, 1.0);
            scroll.drag(92.0, 0.1, 1.0);
            scroll.release(0.1, scale);
            scroll.is_flinging()
        };
        assert!(release_at(1.0));
        assert!(!release_at(2.0));

        // A fling below stop speed at scale 2 but above it at scale 1.
        let mut slow = DragScroll::default();
        slow.press(100.0, 0.0);
        slow.drag(95.0, 0.05, 1.0);
        slow.drag(90.0, 0.1, 1.0);
        slow.release(0.1, 1.0);
        assert!(slow.is_flinging());
        slow.step(0.1, 4.0);
        assert!(
            !slow.is_active(),
            "stop speed 20 dp/s is 80 px/s at scale 4"
        );
    }

    #[test]
    fn is_active_follows_the_phase() {
        let mut scroll = DragScroll::default();
        assert!(!scroll.is_active());
        scroll.press(500.0, 0.0);
        assert!(!scroll.is_active());
        scroll.drag(450.0, 0.016, SLOP);
        assert!(scroll.is_active());
        scroll.drag(400.0, 0.032, SLOP);
        scroll.drag(350.0, 0.048, SLOP);
        scroll.release(0.05, 1.0);
        assert!(scroll.is_active());
        assert!(!scroll.is_dragging());
        scroll.cancel();
        assert!(!scroll.is_active());
    }

    #[test]
    fn step_size_does_not_change_the_travel() {
        let travel = |steps: u32, dt: f32| {
            let mut scroll = DragScroll::default();
            flick(&mut scroll);
            (0..steps).map(|_| scroll.step(dt, 1.0)).sum::<f32>()
        };
        let fine = travel(60, 0.016);
        let coarse = travel(30, 0.032);
        assert!(fine > 100.0);
        assert!((fine - coarse).abs() <= 2.0, "{fine} vs {coarse}");
    }

    fn pan_flick(pan: &mut Pan, to: (f32, f32)) {
        pan.press(500.0, 500.0, 0.0);
        for step in 1..=3 {
            let t = step as f32 / 3.0;
            pan.drag(
                500.0 + (to.0 - 500.0) * t,
                500.0 + (to.1 - 500.0) * t,
                0.016 * step as f32,
                SLOP,
            );
        }
        pan.release(0.05, 1.0);
    }

    #[test]
    fn a_vertical_pan_locks_to_y_even_with_sideways_jitter() {
        let mut pan = Pan::default();
        pan.press(300.0, 500.0, 0.0);
        let mut across = 0.0;
        let mut down = 0.0;
        for (i, (x, y)) in [
            (305.0, 470.0),
            (296.0, 440.0),
            (310.0, 410.0),
            (290.0, 380.0),
        ]
        .into_iter()
        .enumerate()
        {
            let (dx, dy) = pan.drag(x, y, 0.01 * (i + 1) as f32, SLOP);
            across += dx;
            down += dy;
        }
        assert_eq!(across, 0.0);
        assert!(down > 100.0, "{down}");
    }

    #[test]
    fn a_horizontal_pan_locks_to_x() {
        let mut pan = Pan::default();
        pan.press(300.0, 500.0, 0.0);
        let mut across = 0.0;
        let mut down = 0.0;
        for (i, (x, y)) in [(270.0, 505.0), (240.0, 494.0), (210.0, 510.0)]
            .into_iter()
            .enumerate()
        {
            let (dx, dy) = pan.drag(x, y, 0.01 * (i + 1) as f32, SLOP);
            across += dx;
            down += dy;
        }
        assert_eq!(down, 0.0);
        assert!(across > 60.0, "{across}");
    }

    #[test]
    fn a_diagonal_pan_moves_both_axes() {
        let mut pan = Pan::default();
        pan.press(300.0, 500.0, 0.0);
        let (mut across, mut down) = (0.0, 0.0);
        for i in 1..=3 {
            let (dx, dy) = pan.drag(
                300.0 - 30.0 * i as f32,
                500.0 - 30.0 * i as f32,
                0.01 * i as f32,
                SLOP,
            );
            across += dx;
            down += dy;
        }
        assert!(across > 0.0 && down > 0.0, "{across} {down}");
    }

    #[test]
    fn the_lock_holds_for_the_whole_drag_and_its_fling() {
        let mut pan = Pan::default();
        pan.press(300.0, 500.0, 0.0);
        pan.drag(300.0, 450.0, 0.016, SLOP);
        // Later the finger wanders sideways; the vertical lock stays.
        let (dx, _) = pan.drag(100.0, 400.0, 0.032, SLOP);
        assert_eq!(dx, 0.0);
        pan.drag(100.0, 350.0, 0.048, SLOP);
        pan.release(0.05, 1.0);
        assert!(pan.is_flinging_y());
        assert!(!pan.is_flinging_x());
        let (dx, dy) = pan.step(0.016, 1.0);
        assert_eq!(dx, 0.0);
        assert!(dy > 0.0);
    }

    #[test]
    fn a_fling_stops_at_one_axis_edge_without_stopping_the_other() {
        let mut pan = Pan::default();
        pan_flick(&mut pan, (200.0, 200.0));
        assert!(pan.is_flinging_x() && pan.is_flinging_y());
        pan.hit_edge_y();
        assert!(pan.is_flinging_x() && !pan.is_flinging_y());
        assert!(pan.velocity_x() > 0.0);
        let (dx, dy) = pan.step(0.016, 1.0);
        assert!(dx > 0.0);
        assert_eq!(dy, 0.0);
        pan.hit_edge_x();
        assert!(!pan.is_active());
    }

    #[test]
    fn a_press_after_a_fling_resets_the_lock_and_reports_the_interruption() {
        let mut pan = Pan::default();
        pan_flick(&mut pan, (500.0, 200.0));
        assert!(pan.is_flinging_y());
        assert!(pan.press(300.0, 500.0, 1.0), "the fling was interrupted");
        assert!(!pan.is_active());
        // The new drag is horizontal: it is not held to the earlier vertical lock.
        let (dx, dy) = pan.drag(240.0, 500.0, 1.016, SLOP);
        assert_eq!(dy, 0.0);
        assert!(dx > 0.0);
    }

    #[test]
    fn only_a_horizontal_lock_is_horizontal() {
        let mut pan = Pan::default();
        pan.press(300.0, 500.0, 0.0);
        assert!(!pan.is_horizontal(), "undecided");
        pan.drag(240.0, 502.0, 0.01, SLOP);
        assert!(pan.is_horizontal());
        pan.press(300.0, 500.0, 1.0);
        pan.drag(300.0, 440.0, 1.01, SLOP);
        assert!(!pan.is_horizontal(), "vertical");
        pan.press(300.0, 500.0, 2.0);
        pan.drag(260.0, 460.0, 2.01, SLOP);
        assert!(!pan.is_horizontal(), "diagonal");
    }

    #[test]
    fn a_pan_below_the_slop_scrolls_nothing_and_a_stray_drag_is_ignored() {
        let mut pan = Pan::default();
        assert_eq!(pan.drag(0.0, 0.0, 0.0, SLOP), (0.0, 0.0));
        pan.press(100.0, 100.0, 0.0);
        assert_eq!(pan.drag(104.0, 96.0, 0.01, SLOP), (0.0, 0.0));
        assert!(!pan.is_active());
    }
}
