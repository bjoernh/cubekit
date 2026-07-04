//! Fixed-timestep accumulation (cubekit#10).
//!
//! [`StepAccumulator`] is the shared shape of the three hand-rolled fixed-step
//! loops in the app catalogue: it soaks up variable real-time `dt` and drains it
//! into a whole number of constant-rate steps, so simulation advances at a fixed
//! rate independent of render fps.
//!
//! The three loops it unifies:
//! - Tron3D `src/app.rs` — `accum += dt.min(0.1); while accum >= step { … }`.
//! - Pongcube `src/main.rs` — `since_tick = (since_tick + dt).min(MAX_CATCHUP)`
//!   with `MAX_CATCHUP = 8 * SIM_PERIOD`, then `while since_tick >= SIM_PERIOD`.
//! - cubeboy `src/main.rs` — tick-debt with a `MAX_FRAME_DT` cap (drop, not
//!   catch-up, after a stall).
//!
//! # Catch-up cap
//!
//! A long stall (or a huge first-frame `dt`) must never fast-forward the sim
//! across dozens of steps at once. Following Pongcube, the accumulator is capped
//! at [`MAX_CATCHUP_STEPS`]` * step` worth of pending time *before* draining, so a
//! single [`drain`](StepAccumulator::drain) runs at most [`MAX_CATCHUP_STEPS`]
//! steps and the excess time is dropped.

use std::time::Duration;

/// The most steps a single [`drain`](StepAccumulator::drain) will run: pending
/// time beyond this many steps is dropped rather than fast-forwarded (Pongcube's
/// `MAX_CATCHUP = 8 * SIM_PERIOD`).
pub const MAX_CATCHUP_STEPS: u32 = 8;

/// A fixed-timestep drain with a catch-up clamp (cubekit#10).
///
/// Feed it real-time `dt` each frame via [`drain`](Self::drain); it invokes your
/// step callback once per elapsed fixed step and returns how many ran, carrying
/// the sub-step remainder into the next frame.
pub struct StepAccumulator {
    hz: f32,
    accum: f32,
}

impl StepAccumulator {
    /// A new accumulator running at `hz` steps per second, starting empty.
    ///
    /// # Panics
    /// Panics if `hz` is not strictly positive.
    #[must_use]
    pub fn new(hz: f32) -> StepAccumulator {
        assert!(hz > 0.0, "step rate must be positive, got {hz}");
        StepAccumulator { hz, accum: 0.0 }
    }

    /// The current step rate, in steps per second.
    #[must_use]
    pub fn hz(&self) -> f32 {
        self.hz
    }

    /// Change the step rate. The carried sub-step remainder is preserved.
    ///
    /// # Panics
    /// Panics if `hz` is not strictly positive.
    pub fn set_hz(&mut self, hz: f32) {
        assert!(hz > 0.0, "step rate must be positive, got {hz}");
        self.hz = hz;
    }

    /// Add `dt` of real time and run `f` once per elapsed fixed step, returning
    /// the number of steps executed.
    ///
    /// Pending time is capped at [`MAX_CATCHUP_STEPS`] steps before draining, so
    /// this runs at most [`MAX_CATCHUP_STEPS`] times per call regardless of how
    /// large `dt` is; any excess is dropped. The sub-step remainder carries into
    /// the next call.
    #[allow(
        clippy::cast_precision_loss,
        reason = "MAX_CATCHUP_STEPS is a tiny constant, exact in f32"
    )]
    pub fn drain(&mut self, dt: Duration, mut f: impl FnMut()) -> u32 {
        let step = 1.0 / self.hz;
        self.accum += dt.as_secs_f32();
        // Cap pending time to MAX_CATCHUP_STEPS steps before draining: a long
        // stall never fast-forwards the sim across dozens of steps at once.
        let cap = MAX_CATCHUP_STEPS as f32 * step;
        if self.accum > cap {
            self.accum = cap;
        }
        let mut steps = 0u32;
        while self.accum >= step {
            self.accum -= step;
            f();
            steps += 1;
        }
        steps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drain and count how many times the callback fired (returned count must
    /// equal the callback count).
    fn drain_count(acc: &mut StepAccumulator, dt: Duration) -> u32 {
        let mut calls = 0u32;
        let steps = acc.drain(dt, || calls += 1);
        assert_eq!(
            steps, calls,
            "returned step count must equal callback count"
        );
        steps
    }

    // hz = 8 → step = 0.125 s, exactly representable in f32, so every boundary
    // below is exact.

    #[test]
    fn zero_dt_runs_no_steps() {
        let mut acc = StepAccumulator::new(8.0);
        assert_eq!(drain_count(&mut acc, Duration::ZERO), 0);
    }

    #[test]
    fn exactly_one_step() {
        let mut acc = StepAccumulator::new(8.0);
        assert_eq!(drain_count(&mut acc, Duration::from_secs_f32(0.125)), 1);
    }

    #[test]
    fn two_steps() {
        let mut acc = StepAccumulator::new(8.0);
        assert_eq!(drain_count(&mut acc, Duration::from_secs_f32(0.25)), 2);
    }

    #[test]
    fn sub_step_remainder_carries_over() {
        let mut acc = StepAccumulator::new(8.0);
        // Half a step, then another half a step: the first drains nothing, the
        // second reaches the boundary and drains one.
        assert_eq!(drain_count(&mut acc, Duration::from_secs_f32(0.0625)), 0);
        assert_eq!(drain_count(&mut acc, Duration::from_secs_f32(0.0625)), 1);
    }

    #[test]
    fn catch_up_is_capped() {
        let mut acc = StepAccumulator::new(8.0);
        // A 10-second stall would be 80 steps uncapped; the cap holds it to 8.
        assert_eq!(
            drain_count(&mut acc, Duration::from_secs(10)),
            MAX_CATCHUP_STEPS
        );
        // ...and the cap drops the excess, so nothing is queued for next frame.
        assert_eq!(drain_count(&mut acc, Duration::ZERO), 0);
    }

    #[test]
    fn cap_boundary_runs_exactly_max_steps() {
        let mut acc = StepAccumulator::new(8.0);
        // Exactly MAX_CATCHUP_STEPS * step = 8 * 0.125 = 1.0 s.
        assert_eq!(
            drain_count(&mut acc, Duration::from_secs_f32(1.0)),
            MAX_CATCHUP_STEPS
        );
    }

    #[test]
    fn hz_reports_construction_rate() {
        let acc = StepAccumulator::new(60.0);
        assert!((acc.hz() - 60.0).abs() < 1e-6);
    }

    #[test]
    fn set_hz_changes_the_step_size() {
        let mut acc = StepAccumulator::new(8.0);
        acc.set_hz(4.0);
        assert!((acc.hz() - 4.0).abs() < 1e-6);
        // step is now 0.25 s: 0.25 s drains exactly one step.
        assert_eq!(drain_count(&mut acc, Duration::from_secs_f32(0.25)), 1);
    }

    #[test]
    #[should_panic(expected = "positive")]
    fn new_rejects_non_positive_hz() {
        let _ = StepAccumulator::new(0.0);
    }
}
