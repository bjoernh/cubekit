//! Small pure scalar helpers (cubekit#10).
//!
//! These are the one-liners every ported app hand-rolled: a bare `f32` [`lerp`],
//! a unit-interval [`clamp01`], and the two Hermite eases [`smoothstep`] /
//! [`smootherstep`]. Consolidating them here means a port drops its private copy
//! and the whole app catalogue shares one definition (and one set of endpoints).
//!
//! Survey of the duplication this replaces:
//! - `smoothstep` — three byte-identical `smoothstep01` copies in Breathe
//!   (`render.rs`, `session.rs`, `phase.rs`).
//! - `smootherstep` — the quintic `fade()` in Aurora-Drift `field.rs`.
//! - `lerp` — Aurora-Drift `field.rs`'s private `a + (b - a) * t`.
//!
//! All four are total (no panics) and take/return plain `f32`; the two eases and
//! [`clamp01`] clamp their input to `0.0..=1.0`, [`lerp`] does **not** clamp `t`
//! (extrapolation past the endpoints is intentional and relied on by callers).

/// Linearly interpolate from `a` to `b` by `t`: `a + (b - a) * t`.
///
/// `t` is **not** clamped — `t < 0` or `t > 1` extrapolates past the endpoints,
/// matching the private `lerp` in Aurora-Drift `field.rs`. For a colour lerp use
/// [`crate::render::lerp`] instead (that one clamps and works on `Rgb565`).
#[must_use]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Clamp `x` to the unit interval `0.0..=1.0`.
#[must_use]
pub fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// The classic cubic Hermite ease on the unit interval: `3t² − 2t³`, with `t`
/// first clamped to `0.0..=1.0`.
///
/// Endpoints are exact (`smoothstep(0.0) == 0.0`, `smoothstep(1.0) == 1.0`) and
/// the midpoint is exactly `0.5`. Equivalent to the `smoothstep01` copies in
/// Breathe.
#[must_use]
pub fn smoothstep(t: f32) -> f32 {
    let t = clamp01(t);
    t * t * (3.0 - 2.0 * t)
}

/// Perlin's quintic ease on the unit interval: `6t⁵ − 15t⁴ + 10t³`, with `t`
/// first clamped to `0.0..=1.0`.
///
/// Zero first *and* second derivative at both ends (C²-continuous), so it is
/// flicker-free where `smoothstep` still has a velocity kink. Equivalent to the
/// `fade()` in Aurora-Drift `field.rs`.
#[must_use]
pub fn smootherstep(t: f32) -> f32 {
    let t = clamp01(t);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lerp_endpoints_and_midpoint() {
        assert_eq!(lerp(2.0, 4.0, 0.0), 2.0);
        assert_eq!(lerp(2.0, 4.0, 1.0), 4.0);
        assert_eq!(lerp(0.0, 10.0, 0.5), 5.0);
        assert!((lerp(-1.0, 1.0, 0.25) - (-0.5)).abs() < 1e-6);
    }

    #[test]
    fn lerp_does_not_clamp_t() {
        // Extrapolation past the endpoints is intentional (Aurora-Drift parity).
        assert_eq!(lerp(0.0, 10.0, 2.0), 20.0);
        assert_eq!(lerp(0.0, 10.0, -1.0), -10.0);
    }

    #[test]
    fn clamp01_clamps_both_ends() {
        assert_eq!(clamp01(-0.5), 0.0);
        assert_eq!(clamp01(0.0), 0.0);
        assert_eq!(clamp01(0.3), 0.3);
        assert_eq!(clamp01(1.0), 1.0);
        assert_eq!(clamp01(1.5), 1.0);
    }

    #[test]
    fn smoothstep_endpoints_clamp_and_midpoint() {
        assert_eq!(smoothstep(-0.5), 0.0);
        assert_eq!(smoothstep(0.0), 0.0);
        assert_eq!(smoothstep(1.0), 1.0);
        assert_eq!(smoothstep(1.5), 1.0);
        assert!((smoothstep(0.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn smoothstep_matches_cubic_formula() {
        // 3t^2 - 2t^3 at t = 0.25 = 0.1875 - 0.03125 = 0.15625.
        assert!((smoothstep(0.25) - 0.15625).abs() < 1e-6);
    }

    #[test]
    fn smootherstep_endpoints_clamp_and_midpoint() {
        assert_eq!(smootherstep(-0.5), 0.0);
        assert_eq!(smootherstep(0.0), 0.0);
        assert_eq!(smootherstep(1.0), 1.0);
        assert_eq!(smootherstep(1.5), 1.0);
        assert!((smootherstep(0.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn smootherstep_matches_quintic_formula() {
        // 6t^5 - 15t^4 + 10t^3 at t = 0.25 = 0.103515625.
        assert!((smootherstep(0.25) - 0.103_515_625).abs() < 1e-6);
    }

    #[test]
    fn smootherstep_is_flatter_than_smoothstep_near_zero() {
        // The quintic starts flatter (C^2 end), so it sits below the cubic on
        // the rising quarter.
        assert!(smootherstep(0.25) < smoothstep(0.25));
    }
}
