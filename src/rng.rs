//! A tiny deterministic seeded RNG (cubekit#10).
//!
//! [`Rng`] is SplitMix64, lifted verbatim (same constants) from the copy in
//! Pongcube `src/serve.rs` — byte-identical to the one in Tron3D `src/sim/ai.rs`.
//! SplitMix64 is chosen over a plain xorshift because it is non-degenerate from
//! *every* seed, including `0` (a naive xorshift sticks at zero), which matters
//! because apps seed it straight from a user-facing `seed` param.
//!
//! # Determinism contract
//!
//! The output sequence is a fixed function of the seed — no wall-clock, no OS
//! entropy — so a match/animation replays identically. Wave B ports depend on
//! that: the unit tests below pin exact `next_u64`/`next_u32`/`range` outputs for
//! fixed seeds, so any change to the algorithm is a test failure, not a silent
//! divergence.
//!
//! # Algorithm
//!
//! One step advances the 64-bit state by the golden-ratio increment
//! `GAMMA = 0x9E37_79B9_7F4A_7C15`, then avalanche-mixes it:
//!
//! ```text
//! state += GAMMA
//! z  = state
//! z  = (z ^ (z >> 30)) * 0xBF58_476D_1CE4_E5B9
//! z  = (z ^ (z >> 27)) * 0x94D0_49BB_1331_11EB
//! z ^ (z >> 31)                      // next_u64
//! ```
//!
//! (all multiplies/adds wrapping.) The seed is the initial state verbatim
//! (`new(0)` yields the canonical SplitMix64(0) stream, first output
//! `0xE220_A839_7B1D_CDAF`).

/// The SplitMix64 increment — the golden-ratio constant. Added to the state each
/// step, it gives a full-period, non-degenerate sequence from any seed.
const GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;

/// A tiny deterministic seeded RNG (SplitMix64). Cheap, `Copy`, dependency-free,
/// and reproducible from its seed (cubekit#10).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    /// Seed the RNG. The seed is the initial state verbatim, so `new(0)` is the
    /// canonical SplitMix64(0) stream.
    #[must_use]
    pub fn new(seed: u64) -> Rng {
        Rng { state: seed }
    }

    /// The next pseudo-random `u64` — one full SplitMix64 step.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(GAMMA);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The next pseudo-random `u32` — the well-mixed high half of a step
    /// (`next_u64() >> 32`).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "deliberately keeping the high 32 bits of the step"
    )]
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// A pseudo-random `u32` uniform-ish in `0..n` (Lemire multiply-shift:
    /// `((next_u32() as u64 * n as u64) >> 32) as u32`).
    ///
    /// `range(0)` and `range(1)` both return `0`. The multiply-shift has a tiny
    /// modulo-style bias for `n` that is not a power of two, which is fine for
    /// gameplay ("uniform-ish"); it consumes exactly one [`next_u32`](Self::next_u32).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Lemire product is shifted right by 32, so the result is < n <= u32::MAX"
    )]
    pub fn range(&mut self, n: u32) -> u32 {
        ((u64::from(self.next_u32()) * u64::from(n)) >> 32) as u32
    }

    /// A uniform `f32` fraction in `[0.0, 1.0)` — the high 24 bits of one step
    /// divided by `2^24`. The shared draw behind [`chance`](Self::chance) and
    /// [`jitter`](Self::jitter); 24 bits keep it exactly representable in `f32`.
    #[allow(
        clippy::cast_precision_loss,
        reason = "the 24-bit fraction is exactly representable in f32"
    )]
    fn next_unit_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / 16_777_216.0_f32
    }

    /// A coin flip that is `true` with probability `p` (clamped to `0.0..=1.0`).
    ///
    /// Draws a uniform fraction in `[0, 1)` (see [`next_unit_f32`](Self::next_unit_f32))
    /// and returns `fraction < p`. So `chance(0.0)` (and any `p <= 0`) is always
    /// `false` and `chance(1.0)` (and any `p >= 1`) is always `true`. Lifted from
    /// Tron3D `src/sim/ai.rs`.
    pub fn chance(&mut self, p: f32) -> bool {
        self.next_unit_f32() < p
    }

    /// A pseudo-random `f32` uniform-ish in `[-1.0, 1.0)` — a symmetric jitter.
    ///
    /// Maps the same `[0, 1)` fraction as [`chance`](Self::chance) onto `[-1, 1)`
    /// via `fraction * 2.0 - 1.0`.
    pub fn jitter(&mut self) -> f32 {
        self.next_unit_f32() * 2.0 - 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Canonical SplitMix64 stream for seed 0 (first four u64 outputs). The first
    // value is the well-known SplitMix64(0) output, which pins the constants.
    const SEED0_U64: [u64; 4] = [
        0xE220_A839_7B1D_CDAF,
        0x6E78_9E6A_A1B9_65F4,
        0x06C4_5D18_8009_454F,
        0xF88B_B8A8_724C_81EC,
    ];

    #[test]
    fn next_u64_pins_seed0_stream() {
        let mut r = Rng::new(0);
        for (i, &want) in SEED0_U64.iter().enumerate() {
            assert_eq!(r.next_u64(), want, "seed=0 draw #{i}");
        }
    }

    #[test]
    fn next_u64_pins_other_seeds() {
        let mut r = Rng::new(1);
        assert_eq!(r.next_u64(), 0x910A_2DEC_8902_5CC1);
        assert_eq!(r.next_u64(), 0xBEEB_8DA1_658E_EC67);

        let mut r = Rng::new(0xDEAD_BEEF);
        assert_eq!(r.next_u64(), 0x4ADF_B90F_68C9_EB9B);
        assert_eq!(r.next_u64(), 0xDE58_6A31_41A1_0922);
    }

    #[test]
    fn next_u32_is_high_half_of_next_u64() {
        // next_u32 must equal (next_u64 >> 32) of the *same* step, so the seed=0
        // u32 stream is the top halves of SEED0_U64.
        let mut r = Rng::new(0);
        for &full in &SEED0_U64 {
            assert_eq!(r.next_u32(), (full >> 32) as u32);
        }
    }

    #[test]
    fn is_deterministic_from_seed() {
        let mut a = Rng::new(0xABCD_1234_5678_9F01);
        let mut b = Rng::new(0xABCD_1234_5678_9F01);
        for _ in 0..64 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn range_zero_and_one_are_zero() {
        let mut r = Rng::new(42);
        assert_eq!(r.range(0), 0);
        let mut r = Rng::new(42);
        assert_eq!(r.range(1), 0);
    }

    #[test]
    fn range_is_always_below_n() {
        let mut r = Rng::new(0x5EED);
        for _ in 0..10_000 {
            assert!(r.range(6) < 6);
            assert!(r.range(255) < 255);
            assert!(r.range(1000) < 1000);
        }
    }

    #[test]
    fn range_pins_a_sequence() {
        // Lemire multiply-shift with n=6 for seed=7: pinned so ports stay stable.
        let mut r = Rng::new(7);
        let got: Vec<u32> = (0..8).map(|_| r.range(6)).collect();
        assert_eq!(got, vec![2, 0, 5, 3, 2, 1, 2, 1]);
    }

    #[test]
    fn range_first_draw_pins() {
        // First draw for seed=42 across a few n (single next_u32 consumed each).
        assert_eq!(Rng::new(42).range(6), 4);
        assert_eq!(Rng::new(42).range(100), 74);
        assert_eq!(Rng::new(42).range(1000), 741);
    }

    #[test]
    fn chance_edges_are_saturating() {
        // p <= 0 never fires; p >= 1 always fires — for any draw.
        let mut r = Rng::new(1);
        for _ in 0..1000 {
            assert!(!r.chance(0.0));
        }
        let mut r = Rng::new(1);
        for _ in 0..1000 {
            assert!(r.chance(1.0));
        }
        let mut r = Rng::new(1);
        for _ in 0..1000 {
            assert!(!r.chance(-5.0));
            assert!(r.chance(5.0));
        }
    }

    #[test]
    fn chance_pins_a_sequence() {
        // For seed=123 and p=0.5 the fraction < 0.5 test is a fixed boolean
        // stream (the 8th draw is the first that fires).
        let mut r = Rng::new(123);
        let got: Vec<bool> = (0..8).map(|_| r.chance(0.5)).collect();
        assert_eq!(
            got,
            vec![false, false, false, false, false, false, false, true]
        );
    }

    #[test]
    fn chance_is_roughly_calibrated() {
        // A crude frequency check: p=0.25 should fire about a quarter of the time.
        let mut r = Rng::new(99);
        let hits = (0..20_000).filter(|_| r.chance(0.25)).count();
        assert!(
            (4500..5500).contains(&hits),
            "expected ~5000 hits at p=0.25, got {hits}"
        );
    }

    #[test]
    fn jitter_stays_in_range() {
        let mut r = Rng::new(2024);
        for _ in 0..50_000 {
            let j = r.jitter();
            assert!((-1.0..1.0).contains(&j), "jitter out of range: {j}");
        }
    }

    #[test]
    fn jitter_is_deterministic() {
        let mut a = Rng::new(99);
        let mut b = Rng::new(99);
        for _ in 0..32 {
            assert_eq!(a.jitter().to_bits(), b.jitter().to_bits());
        }
    }

    #[test]
    fn jitter_pins_first_draw() {
        // 2 * (u64>>40)/2^24 - 1 for the first draw of seed=99.
        let mut r = Rng::new(99);
        assert!((r.jitter() - (-0.476_939_08)).abs() < 1e-6);
    }

    #[test]
    fn jitter_is_roughly_zero_mean() {
        let mut r = Rng::new(7);
        let n = 50_000;
        let sum: f32 = (0..n).map(|_| r.jitter()).sum();
        assert!(
            (sum / n as f32).abs() < 0.02,
            "mean drifted: {}",
            sum / n as f32
        );
    }
}
