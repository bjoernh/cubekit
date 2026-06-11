//! Colour utilities (cubekit-spec §6.4). `Rgb565` is the working type end-to-end
//! (the native wire format), so drawing is zero-conversion.

use embedded_graphics::pixelcolor::Rgb565;

/// Convert HSV to `Rgb565`. `h` in degrees (wrapped to `0..360`), `s` and `v` in
/// `0.0..=1.0` (clamped).
#[must_use]
pub fn hsv(_h: f32, _s: f32, _v: f32) -> Rgb565 {
    todo!("Phase 3 green: HSV → Rgb565")
}

/// Linearly interpolate between two colours. `t` is clamped to `0.0..=1.0`.
#[must_use]
pub fn lerp(_a: Rgb565, _b: Rgb565, _t: f32) -> Rgb565 {
    todo!("Phase 3 green: colour lerp")
}

/// A colour gradient sampled in `0.0..=1.0`. Also usable as a parameter type
/// (cubekit-spec §6.4 / §9).
#[derive(Clone, Debug)]
pub struct Palette {
    stops: Vec<Rgb565>,
}

impl Palette {
    /// A palette from evenly-spaced colour stops (at least one).
    #[must_use]
    pub fn new(stops: Vec<Rgb565>) -> Self {
        assert!(!stops.is_empty(), "a palette needs at least one stop");
        Self { stops }
    }

    /// The "fire" preset (black → red → orange → yellow → white).
    #[must_use]
    pub fn fire() -> Self {
        Self::new(vec![
            Rgb565::new(0, 0, 0),
            Rgb565::new(20, 0, 0),
            Rgb565::new(31, 20, 0),
            Rgb565::new(31, 50, 0),
            Rgb565::new(31, 63, 31),
        ])
    }

    /// The "ocean" preset (deep blue → cyan → white).
    #[must_use]
    pub fn ocean() -> Self {
        Self::new(vec![
            Rgb565::new(0, 0, 8),
            Rgb565::new(0, 20, 31),
            Rgb565::new(10, 50, 31),
            Rgb565::new(31, 63, 31),
        ])
    }

    /// The gradient stops, in order.
    #[must_use]
    pub fn stops(&self) -> &[Rgb565] {
        &self.stops
    }

    /// Sample the gradient at `t` (clamped to `0.0..=1.0`), interpolating between
    /// the surrounding stops.
    #[must_use]
    pub fn sample(&self, _t: f32) -> Rgb565 {
        todo!("Phase 3 green: gradient sampling")
    }
}
