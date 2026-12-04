//! Recognises a leftward swipe on the transcript that leaves the session. It holds no ImGui
//! types: the caller feeds it the pointer's x and the time, and decides at the press whether a
//! swipe may start, so it never competes with sideways scrolling.

use crate::scroll::VELOCITY_WINDOW;

/// Leftward travel, as a fraction of the transcript's width, that leaves on release.
pub const SWIPE_FRACTION: f32 = 0.3;
/// A leftward release at least this fast leaves after a shorter travel, in dp/s.
pub const SWIPE_FLING_DP: f32 = 1000.0;
/// The shortest travel a fast release still leaves on, in dp.
pub const SWIPE_MIN_DP: f32 = 48.0;

#[derive(Debug, Default)]
pub struct SwipeBack {
    armed: bool,
    start_x: f32,
    last_x: f32,
    /// Pointer samples `(time, x)` within the velocity window.
    samples: Vec<(f32, f32)>,
}

impl SwipeBack {
    /// A press the transcript owns began. `armed` is whether a swipe may leave from it.
    pub fn press(&mut self, x: f32, now: f32, armed: bool) {
        self.armed = armed;
        self.start_x = x;
        self.last_x = x;
        self.samples.clear();
        self.samples.push((now, x));
    }

    /// The pointer moved while held.
    pub fn drag(&mut self, x: f32, now: f32) {
        if !self.armed {
            return;
        }
        self.last_x = x;
        self.samples.push((now, x));
        self.samples.retain(|&(t, _)| now - t <= VELOCITY_WINDOW);
    }

    /// The finger lifted. Returns true when the touch was a swipe back: armed, `horizontal`
    /// (the pan locked to the x axis), moving left, and either `travel >= SWIPE_FRACTION * width`
    /// or a release velocity of at least `SWIPE_FLING_DP * scale` with
    /// `travel >= SWIPE_MIN_DP * scale`. Disarms in every case.
    pub fn release(&mut self, now: f32, horizontal: bool, width: f32, scale: f32) -> bool {
        let armed = std::mem::take(&mut self.armed);
        if !armed || !horizontal {
            self.samples.clear();
            return false;
        }
        self.samples.retain(|&(t, _)| now - t <= VELOCITY_WINDOW);
        let leftward_speed = match (self.samples.first(), self.samples.last()) {
            (Some(&(t0, x0)), Some(&(t1, x1))) if t1 > t0 => -(x1 - x0) / (t1 - t0),
            _ => 0.0,
        };
        self.samples.clear();
        let travel = self.start_x - self.last_x;
        travel >= SWIPE_FRACTION * width
            || (leftward_speed >= SWIPE_FLING_DP * scale && travel >= SWIPE_MIN_DP * scale)
    }

    /// The press was taken by something else (long press, handle, pinch): never leaves.
    pub fn disarm(&mut self) {
        self.armed = false;
        self.samples.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: f32 = 1000.0;

    fn swipe(
        armed: bool,
        xs: &[(f32, f32)],
        release_at: f32,
        horizontal: bool,
        scale: f32,
    ) -> bool {
        let mut swipe = SwipeBack::default();
        swipe.press(800.0, 0.0, armed);
        for &(t, x) in xs {
            swipe.drag(x, t);
        }
        swipe.release(release_at, horizontal, WIDTH, scale)
    }

    // Slow drags: 0.5 s over the travel, so the release velocity stays under the fling speed.
    fn slow_to(x: f32) -> Vec<(f32, f32)> {
        let travel = 800.0 - x;
        (1..=10)
            .map(|i| (0.1 * i as f32, 800.0 - travel * i as f32 / 10.0))
            .collect()
    }

    #[test]
    fn a_leftward_drag_past_the_fraction_leaves() {
        let to = 800.0 - SWIPE_FRACTION * WIDTH;
        assert!(swipe(true, &slow_to(to), 1.0, true, 1.0));
    }

    #[test]
    fn a_leftward_drag_just_under_the_fraction_does_not() {
        let to = 800.0 - SWIPE_FRACTION * WIDTH + 1.0;
        assert!(!swipe(true, &slow_to(to), 1.0, true, 1.0));
    }

    #[test]
    fn a_fast_flick_past_the_minimum_leaves() {
        // 100 px in 50 ms: 2000 px/s.
        assert!(swipe(
            true,
            &[(0.025, 750.0), (0.05, 700.0)],
            0.05,
            true,
            1.0
        ));
    }

    #[test]
    fn the_same_travel_released_slowly_does_not() {
        assert!(!swipe(true, &slow_to(700.0), 1.0, true, 1.0));
    }

    #[test]
    fn a_pause_before_lift_off_is_not_a_flick() {
        assert!(!swipe(
            true,
            &[(0.025, 750.0), (0.05, 700.0)],
            0.3,
            true,
            1.0
        ));
    }

    #[test]
    fn a_fast_flick_under_the_minimum_does_not() {
        // 40 px in 20 ms: 2000 px/s but under 48 px.
        assert!(!swipe(
            true,
            &[(0.01, 780.0), (0.02, 760.0)],
            0.02,
            true,
            1.0
        ));
    }

    #[test]
    fn an_unarmed_press_never_leaves() {
        let to = 800.0 - SWIPE_FRACTION * WIDTH - 100.0;
        assert!(!swipe(false, &slow_to(to), 1.0, true, 1.0));
    }

    #[test]
    fn disarming_mid_drag_never_leaves() {
        let mut swipe = SwipeBack::default();
        swipe.press(800.0, 0.0, true);
        swipe.drag(400.0, 0.5);
        swipe.disarm();
        swipe.drag(100.0, 0.6);
        assert!(!swipe.release(0.6, true, WIDTH, 1.0));
    }

    #[test]
    fn a_drag_that_is_not_horizontal_never_leaves() {
        let to = 800.0 - SWIPE_FRACTION * WIDTH - 100.0;
        assert!(!swipe(true, &slow_to(to), 1.0, false, 1.0));
    }

    #[test]
    fn a_rightward_drag_never_leaves() {
        let mut swipe = SwipeBack::default();
        swipe.press(200.0, 0.0, true);
        swipe.drag(250.0, 0.025);
        swipe.drag(300.0, 0.05);
        assert!(!swipe.release(0.05, true, WIDTH, 1.0));
        swipe.press(100.0, 1.0, true);
        swipe.drag(900.0, 1.5);
        assert!(!swipe.release(1.5, true, WIDTH, 1.0));
    }

    #[test]
    fn going_left_and_coming_back_under_the_threshold_does_not_leave() {
        let mut xs = slow_to(800.0 - SWIPE_FRACTION * WIDTH - 50.0);
        xs.push((1.1, 700.0));
        assert!(!swipe(true, &xs, 1.1, true, 1.0));
    }

    #[test]
    fn release_disarms() {
        let mut swipe = SwipeBack::default();
        swipe.press(800.0, 0.0, true);
        swipe.drag(100.0, 0.5);
        assert!(swipe.release(0.5, true, WIDTH, 1.0));
        assert!(!swipe.release(0.5, true, WIDTH, 1.0));
    }

    #[test]
    fn scale_scales_the_fling_thresholds() {
        // 100 px in 50 ms: 2000 px/s, which is 1000 dp/s at scale 2 (just enough) but 100 px
        // is under 48 dp * 3.
        let xs = [(0.025, 750.0), (0.05, 700.0)];
        assert!(swipe(true, &xs, 0.05, true, 2.0));
        assert!(!swipe(true, &xs, 0.05, true, 2.5), "needs 2500 px/s");
        assert!(!swipe(true, &xs, 0.05, true, 3.0), "needs 144 px of travel");
    }

    #[test]
    fn constants_are_pinned() {
        assert_eq!(SWIPE_FRACTION, 0.3);
        assert_eq!(SWIPE_FLING_DP, 1000.0);
        assert_eq!(SWIPE_MIN_DP, 48.0);
    }
}
