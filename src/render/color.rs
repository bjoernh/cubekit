//! Colour utilities (cubekit-spec §6.4). `Rgb565` is the working type end-to-end
//! (the native wire format), so drawing is zero-conversion.

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::RgbColor;

/// Convert a fraction `0.0..=1.0` to a 5-bit channel value `0..=31`, rounding to
/// the nearest integer.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "value is rounded and clamped to 0.0..=max before the cast"
)]
fn channel(frac: f32, max: u8) -> u8 {
    (frac.clamp(0.0, 1.0) * f32::from(max)).round() as u8
}

/// Convert HSV to `Rgb565`. `h` in degrees (wrapped to `0..360`), `s` and `v` in
/// `0.0..=1.0` (clamped).
#[must_use]
#[allow(
    clippy::many_single_char_names,
    reason = "h, s, v, r, g, b are the standard HSV/RGB component names"
)]
pub fn hsv(h: f32, s: f32, v: f32) -> Rgb565 {
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    // Wrap hue into [0, 360).
    let h = h.rem_euclid(360.0);

    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;

    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };

    let (r, g, b) = (r1 + m, g1 + m, b1 + m);
    Rgb565::new(channel(r, 31), channel(g, 63), channel(b, 31))
}

/// Linearly interpolate between two colours. `t` is clamped to `0.0..=1.0`.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "value is rounded and bounds-checked to 0..=max before the cast"
)]
pub fn lerp(a: Rgb565, b: Rgb565, t: f32) -> Rgb565 {
    let t = t.clamp(0.0, 1.0);
    let chan = |a: u8, b: u8| -> u8 {
        let v = f32::from(a) + (f32::from(b) - f32::from(a)) * t;
        v.round() as u8
    };
    Rgb565::new(chan(a.r(), b.r()), chan(a.g(), b.g()), chan(a.b(), b.b()))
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
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "segment index is bounds-checked against stops.len() before the cast"
    )]
    pub fn sample(&self, t: f32) -> Rgb565 {
        let t = t.clamp(0.0, 1.0);
        let segments = self.stops.len() - 1;
        if segments == 0 {
            return self.stops[0];
        }
        let scaled = t * segments as f32;
        let idx = (scaled.floor() as usize).min(segments - 1);
        let local_t = scaled - idx as f32;
        lerp(self.stops[idx], self.stops[idx + 1], local_t)
    }
}
