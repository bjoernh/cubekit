//! Coherent value noise in ℝ³ (cubekit#10).
//!
//! A small, dependency-free noise kit lifted from Aurora-Drift `src/field.rs`
//! (`hash3` / `value3` / the octave loop). Because every function is a pure
//! function of a **continuous 3D position**, sampling it at each pixel's world
//! coordinate ([`crate::topo::to_world`]) is automatically **seam-free** across
//! every cube edge and corner — there is no per-face UV or wrapping angle that
//! could tear at a seam. That is the whole reason a cube app reaches for this
//! instead of a 2D noise: feed it `to_world(pos)` (optionally scaled) and the
//! field is continuous over the entire shell.
//!
//! The three layers:
//! 1. [`hash3`] — a Wang-style integer-lattice hash, `(i32, i32, i32) -> [0, 1)`.
//!    ALU-only (no tables), so it stays cheap in the per-pixel hot loop.
//! 2. [`value_noise_3d`] — trilinear value noise, `Vec3 -> [0, 1]`. Interpolates
//!    the eight surrounding lattice hashes with the quintic fade
//!    (`6t⁵−15t⁴+10t³`, == [`crate::math::smootherstep`]), so it is C²-continuous
//!    within a cell and C¹ across cell boundaries — flicker-free as the domain
//!    scrolls.
//! 3. [`fbm`] — fractional Brownian motion: a normalized sum of
//!    [`value_noise_3d`] octaves at geometrically increasing frequency and
//!    decreasing amplitude. Output stays in `[0, 1]`.
//!
//! # `fbm` contract (so ports stay bit-reproducible)
//!
//! `fbm(p, octaves, lacunarity, gain)` accumulates, starting at unit amplitude:
//!
//! ```text
//! amp = 1.0 ; q = p ; sum = 0 ; norm = 0
//! repeat `octaves` times:
//!     sum  += amp * value_noise_3d(q)
//!     norm += amp
//!     amp  *= gain
//!     q    *= lacunarity
//!     q    += (11.3, 7.1, 5.7)   // fixed per-octave offset: decorrelate the
//!                                //  octaves off the integer lattice (from
//!                                //  Aurora-Drift; no trig)
//! result = if norm > 0 { sum / norm } else { 0.0 }
//! ```
//!
//! Normalizing by `norm` keeps the result in `[0, 1]` for any `gain`; the
//! `octaves == 0` case returns `0.0`. A single octave reduces to
//! [`value_noise_3d`] exactly, regardless of `lacunarity`/`gain`.

use crate::math::{lerp, smootherstep};
use glam::Vec3;

/// A Wang-style integer-lattice hash: `(xi, yi, zi) -> f32` in `[0.0, 1.0)`
/// (cubekit#10).
///
/// Deterministic and table-free (an integer avalanche mix), so it vectorizes and
/// stays cheap in a per-pixel loop. The result is `(mixed >> 8) / 2²⁴`, an exact
/// multiple of `1 / 16_777_216`, so it is exactly representable in `f32`. Lifted
/// verbatim (same constants) from Aurora-Drift `field.rs`.
#[must_use]
#[allow(
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "the i32→u32 lattice mix wraps by design and the >>8 → f32 quantize fits 2²⁴ exactly — the verbatim Aurora-Drift avalanche"
)]
pub fn hash3(xi: i32, yi: i32, zi: i32) -> f32 {
    let mut h = (xi as u32).wrapping_mul(0x8DA6_B343)
        ^ (yi as u32).wrapping_mul(0xD816_3841)
        ^ (zi as u32).wrapping_mul(0xCB1A_B31F);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// 3D trilinear **value noise**: `Vec3 -> f32` in `[0.0, 1.0]` (cubekit#10).
///
/// Interpolates the eight [`hash3`] lattice corners surrounding `p` with the
/// quintic fade on each axis. At an integer lattice point the fractional part is
/// zero, so the result is exactly the corner hash `hash3(⌊p⌋)`. Continuous in ℝ³,
/// hence seam-free on the cube shell. Lifted from Aurora-Drift `field.rs` (`value3`).
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "floor() lands the sample cell on an integer; the i32 cast is the intended lattice index"
)]
pub fn value_noise_3d(p: Vec3) -> f32 {
    let xi = p.x.floor();
    let yi = p.y.floor();
    let zi = p.z.floor();
    let (ix, iy, iz) = (xi as i32, yi as i32, zi as i32);
    // Quintic fade on each axis (`crate::math::smootherstep` is the shared copy
    // of Aurora-Drift's `fade()`; the fractional part is already in `[0, 1)`).
    let fx = smootherstep(p.x - xi);
    let fy = smootherstep(p.y - yi);
    let fz = smootherstep(p.z - zi);

    let c000 = hash3(ix, iy, iz);
    let c100 = hash3(ix + 1, iy, iz);
    let c010 = hash3(ix, iy + 1, iz);
    let c110 = hash3(ix + 1, iy + 1, iz);
    let c001 = hash3(ix, iy, iz + 1);
    let c101 = hash3(ix + 1, iy, iz + 1);
    let c011 = hash3(ix, iy + 1, iz + 1);
    let c111 = hash3(ix + 1, iy + 1, iz + 1);

    let x00 = lerp(c000, c100, fx);
    let x10 = lerp(c010, c110, fx);
    let x01 = lerp(c001, c101, fx);
    let x11 = lerp(c011, c111, fx);
    let y0 = lerp(x00, x10, fy);
    let y1 = lerp(x01, x11, fy);
    lerp(y0, y1, fz)
}

/// Fractional Brownian motion over [`value_noise_3d`]: `Vec3 -> f32` in
/// `[0.0, 1.0]` (cubekit#10).
///
/// Sums `octaves` octaves at frequency scaled by `lacunarity` and amplitude
/// scaled by `gain` each step, normalized so the output stays in `[0, 1]`. See
/// the module-level *`fbm` contract* for the exact accumulation (fixed per-octave
/// offset, unit starting amplitude, `octaves == 0` ⇒ `0.0`, one octave ⇒
/// [`value_noise_3d`] exactly).
#[must_use]
pub fn fbm(p: Vec3, octaves: u32, lacunarity: f32, gain: f32) -> f32 {
    // Fixed per-octave offset that decorrelates the octaves off the integer
    // lattice (Aurora-Drift `field.rs`; no trig).
    const OCTAVE_OFFSET: Vec3 = Vec3::new(11.3, 7.1, 5.7);
    let mut amp = 1.0;
    let mut q = p;
    let mut sum = 0.0;
    let mut norm = 0.0;
    for _ in 0..octaves {
        sum += amp * value_noise_3d(q);
        norm += amp;
        amp *= gain;
        q *= lacunarity;
        q += OCTAVE_OFFSET;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    // hash3 / value3 land on exact 1/2²⁴ multiples; fbm accumulates a few f32
    // octaves, so it gets a slightly looser pin.
    const EPS: f32 = 1e-6;
    const FBM_EPS: f32 = 1e-5;

    // ── hash3 ─────────────────────────────────────────────────────────────────

    #[test]
    fn hash3_pins_known_values() {
        // Golden values from the Aurora-Drift reference algorithm (verbatim).
        assert!(
            (hash3(0, 0, 0) - 0.0).abs() < EPS,
            "the zero lattice cell hashes to 0"
        );
        assert!((hash3(1, 0, 0) - 0.658_022_34).abs() < EPS);
        assert!((hash3(0, 1, 0) - 0.817_715_64).abs() < EPS);
        assert!((hash3(0, 0, 1) - 0.836_281_60).abs() < EPS);
        assert!((hash3(1, 2, 3) - 0.548_721_31).abs() < EPS);
        assert!((hash3(-1, -2, -3) - 0.932_529_33).abs() < EPS);
        assert!((hash3(7, 11, 13) - 0.039_341_27).abs() < EPS);
    }

    #[test]
    fn hash3_is_deterministic() {
        for &(a, b, c) in &[(0, 0, 0), (5, -9, 2), (-1, -2, -3), (100, 100, 100)] {
            assert_eq!(
                hash3(a, b, c),
                hash3(a, b, c),
                "hash3 must be a pure function"
            );
        }
    }

    #[test]
    fn hash3_stays_in_unit_range() {
        for i in -12..12 {
            for j in -12..12 {
                for k in -12..12 {
                    let h = hash3(i, j, k);
                    assert!(
                        (0.0..1.0).contains(&h),
                        "hash3({i},{j},{k}) = {h} out of [0,1)"
                    );
                }
            }
        }
    }

    #[test]
    fn hash3_avalanches_across_the_lattice() {
        // A broken/constant hash would collapse the range; a good avalanche fills
        // it and sends adjacent cells far apart.
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for i in -8..24 {
            for j in -8..24 {
                for k in -8..24 {
                    let h = hash3(i, j, k);
                    lo = lo.min(h);
                    hi = hi.max(h);
                }
            }
        }
        assert!(lo < 0.05, "hash never reaches the low band (min={lo})");
        assert!(hi > 0.95, "hash never reaches the high band (max={hi})");
        // Neighbouring cells are decorrelated.
        assert!((hash3(3, 3, 3) - hash3(4, 3, 3)).abs() > 0.05);
        assert!((hash3(3, 3, 3) - hash3(3, 4, 3)).abs() > 0.05);
        assert!((hash3(3, 3, 3) - hash3(3, 3, 4)).abs() > 0.05);
    }

    // ── value_noise_3d ─────────────────────────────────────────────────────────

    #[test]
    fn value_noise_at_lattice_points_equals_the_corner_hash() {
        // fract == 0 ⇒ fade(0) == 0 ⇒ the trilinear blend collapses to hash3(⌊p⌋).
        for &(x, y, z) in &[(0, 0, 0), (1, 2, 3), (-1, -2, -3), (5, -4, 9)] {
            let p = Vec3::new(x as f32, y as f32, z as f32);
            assert_eq!(
                value_noise_3d(p),
                hash3(x, y, z),
                "value noise must reduce to the corner hash at {p:?}"
            );
        }
    }

    #[test]
    fn value_noise_pins_fractional_samples() {
        // Golden values from the Aurora-Drift reference (verbatim f32 arithmetic).
        assert!((value_noise_3d(Vec3::new(0.5, 0.5, 0.5)) - 0.478_704_27).abs() < EPS);
        assert!((value_noise_3d(Vec3::new(1.3, -2.7, 4.1)) - 0.807_864_37).abs() < EPS);
    }

    #[test]
    fn value_noise_stays_in_unit_range() {
        for i in 0..40 {
            for j in 0..40 {
                for k in 0..40 {
                    let p = Vec3::new(
                        i as f32 * 0.37 - 5.0,
                        j as f32 * 0.53 + 1.1,
                        k as f32 * 0.29 - 3.3,
                    );
                    let v = value_noise_3d(p);
                    assert!(
                        (0.0..=1.0).contains(&v),
                        "value noise {v} out of [0,1] at {p:?}"
                    );
                }
            }
        }
    }

    #[test]
    #[allow(
        clippy::approx_constant,
        reason = "-3.14 is an arbitrary irrational-looking sample coordinate, not an approximation of π"
    )]
    fn value_noise_is_deterministic() {
        let p = Vec3::new(2.71, -3.14, 0.42);
        assert_eq!(
            value_noise_3d(p),
            value_noise_3d(p),
            "value noise must be pure"
        );
    }

    #[test]
    fn value_noise_is_continuous() {
        // A small step in the domain gives a small change out — including across a
        // lattice boundary (the fade has zero slope at the cell ends). This is the
        // property that keeps the field flicker-free as it scrolls.
        let bases = [
            Vec3::new(0.2, 0.3, 0.4),
            Vec3::new(0.999, 1.001, 2.5), // straddles the x/y lattice planes
            Vec3::new(-1.5, 3.2, -0.7),
        ];
        let deltas = [
            Vec3::new(1e-3, 0.0, 0.0),
            Vec3::new(0.0, 1e-3, 0.0),
            Vec3::new(0.0, 0.0, 1e-3),
        ];
        for &b in &bases {
            let v0 = value_noise_3d(b);
            for &d in &deltas {
                let v1 = value_noise_3d(b + d);
                assert!(
                    (v1 - v0).abs() < 0.05,
                    "value noise jumped {} for a {d:?} step at {b:?}",
                    (v1 - v0).abs()
                );
            }
        }
    }

    // ── fbm ────────────────────────────────────────────────────────────────────

    #[test]
    fn fbm_single_octave_equals_value_noise() {
        // One octave normalizes to value_noise_3d(p) exactly, for any lac/gain.
        for &p in &[
            Vec3::new(0.5, 0.5, 0.5),
            Vec3::new(3.1, -1.2, 7.4),
            Vec3::new(-2.0, 0.0, 5.5),
        ] {
            assert_eq!(fbm(p, 1, 2.0, 0.5), value_noise_3d(p));
            assert_eq!(fbm(p, 1, 3.7, 0.25), value_noise_3d(p));
        }
    }

    #[test]
    fn fbm_zero_octaves_is_zero() {
        assert_eq!(fbm(Vec3::new(0.0, 0.0, 0.0), 0, 2.0, 0.5), 0.0);
        assert_eq!(fbm(Vec3::new(9.0, -3.0, 1.0), 0, 2.0, 0.5), 0.0);
    }

    #[test]
    fn fbm_pins_known_values() {
        // Golden values from the reference octave loop (unit start amplitude,
        // fixed (11.3, 7.1, 5.7) per-octave offset).
        assert!((fbm(Vec3::new(0.5, 0.5, 0.5), 4, 2.0, 0.5) - 0.447_097_90).abs() < FBM_EPS);
        assert!((fbm(Vec3::new(1.3, -2.7, 4.1), 3, 2.0, 0.5) - 0.694_214_88).abs() < FBM_EPS);
        assert!((fbm(Vec3::new(2.2, 3.3, 4.4), 6, 2.13, 0.55) - 0.599_608_60).abs() < FBM_EPS);
    }

    #[test]
    fn fbm_stays_in_unit_range() {
        for i in 0..30 {
            for j in 0..30 {
                for k in 0..30 {
                    let p = Vec3::new(
                        i as f32 * 0.41 - 3.0,
                        j as f32 * 0.37 + 0.5,
                        k as f32 * 0.53 - 2.0,
                    );
                    let f = fbm(p, 4, 2.0, 0.5);
                    assert!((0.0..=1.0).contains(&f), "fbm {f} out of [0,1] at {p:?}");
                }
            }
        }
    }

    #[test]
    fn fbm_is_deterministic() {
        let p = Vec3::new(1.618, -0.577, 2.236);
        assert_eq!(fbm(p, 5, 2.0, 0.5), fbm(p, 5, 2.0, 0.5), "fbm must be pure");
    }

    #[test]
    fn fbm_is_continuous() {
        // Small step in ⇒ small change out, at a fixed octave configuration.
        let b = Vec3::new(0.7, -1.3, 2.9);
        let f0 = fbm(b, 4, 2.0, 0.5);
        for &d in &[
            Vec3::new(1e-3, 0.0, 0.0),
            Vec3::new(0.0, 1e-3, 0.0),
            Vec3::new(0.0, 0.0, 1e-3),
        ] {
            let f1 = fbm(b + d, 4, 2.0, 0.5);
            assert!(
                (f1 - f0).abs() < 0.05,
                "fbm jumped {} for a {d:?} step",
                (f1 - f0).abs()
            );
        }
    }
}
