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

/// Scale every channel of an `Rgb565` toward black by `b`, clamped to
/// `0.0..=1.0` (cubekit#10).
///
/// A cheap brightness knob: `b == 1.0` is the identity, `b == 0.0` is black, and
/// the channels move proportionally toward black in between (round-to-nearest per
/// channel). Consolidates BSOD `scale()`, Tron3D `dim()` and Breathe `dim()`.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "each channel is rounded and bounded to its 5/6-bit range before the cast"
)]
pub fn scale(c: Rgb565, b: f32) -> Rgb565 {
    let b = b.clamp(0.0, 1.0);
    let chan = |v: u8| -> u8 { (f32::from(v) * b).round() as u8 };
    Rgb565::new(chan(c.r()), chan(c.g()), chan(c.b()))
}

/// The Bayer-8×8 ordered-dither offset for a surface pixel, in `[-0.5, +0.5)`
/// (cubekit#10).
///
/// The offset is spatial and frame-static (a function of `x & 7`, `y & 7` only),
/// so it breaks up `Rgb565` banding without adding any temporal shimmer. Lifted
/// from Aurora-Drift `field.rs`. Add it to a channel value *before* quantizing to
/// `Rgb565` — see [`Palette::sample_dithered`].
#[must_use]
pub fn dither_at(x: usize, y: usize) -> f32 {
    f32::from(BAYER8[(y & 7) * 8 + (x & 7)]) * (1.0 / 64.0) - 0.5
}

/// 8×8 ordered Bayer matrix (`0..64`), lifted verbatim from Aurora-Drift
/// `field.rs`. Spatial and frame-static, so it removes `Rgb565` banding without
/// adding any temporal shimmer.
#[rustfmt::skip]
const BAYER8: [u8; 64] = [
     0, 32,  8, 40,  2, 34, 10, 42,
    48, 16, 56, 24, 50, 18, 58, 26,
    12, 44,  4, 36, 14, 46,  6, 38,
    60, 28, 52, 20, 62, 30, 54, 22,
     3, 35, 11, 43,  1, 33,  9, 41,
    51, 19, 59, 27, 49, 17, 57, 25,
    15, 47,  7, 39, 13, 45,  5, 37,
    63, 31, 55, 23, 61, 29, 53, 21,
];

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

    /// Locate `t` (clamped to `0.0..=1.0`) within the gradient: the two stops it
    /// falls between and the `0.0..=1.0` fraction along that segment.
    ///
    /// The shared kernel of [`sample`](Self::sample) and
    /// [`sample_dithered`](Self::sample_dithered) — a single-stop palette yields
    /// `(stop, stop, 0.0)` so both callers reproduce it exactly.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "segment index is bounds-checked against stops.len() before the cast"
    )]
    fn segment(&self, t: f32) -> (Rgb565, Rgb565, f32) {
        let t = t.clamp(0.0, 1.0);
        let segments = self.stops.len() - 1;
        if segments == 0 {
            return (self.stops[0], self.stops[0], 0.0);
        }
        let scaled = t * segments as f32;
        let idx = (scaled.floor() as usize).min(segments - 1);
        (self.stops[idx], self.stops[idx + 1], scaled - idx as f32)
    }

    /// Sample the gradient at `t` (clamped to `0.0..=1.0`), interpolating between
    /// the surrounding stops.
    #[must_use]
    pub fn sample(&self, t: f32) -> Rgb565 {
        let (a, b, local_t) = self.segment(t);
        lerp(a, b, local_t)
    }

    /// Sample the gradient at `t` with Bayer-8×8 ordered dithering keyed on the
    /// surface pixel `(x, y)` (cubekit#10).
    ///
    /// The dither offset ([`dither_at`]) is added to each channel **before** the
    /// value is quantized to `Rgb565` — that ordering is the whole point: it
    /// turns `Rgb565` banding into a fine spatial stipple that reads as a smooth
    /// gradient, instead of quantizing first (which just bands). At the palette
    /// endpoints there is nothing to dither, so a pure stop reproduces exactly
    /// (clamped per channel). Lifted from Aurora-Drift `field.rs`.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "channels are rounded+clamped to their 5/6-bit range before the cast"
    )]
    #[allow(
        clippy::many_single_char_names,
        reason = "a, b, d are the segment stop and dither-offset names"
    )]
    pub fn sample_dithered(&self, t: f32, x: usize, y: usize) -> Rgb565 {
        let (a, b, local_t) = self.segment(t);
        let d = dither_at(x, y);
        // Interpolate in the (5/6/5-bit) channel domain, add the dither offset,
        // THEN quantize (round + clamp). Dithering before quantization is the
        // whole point: it turns Rgb565 banding into a fine spatial stipple.
        let quant = |ca: u8, cb: u8, max: u8| -> u8 {
            let v = f32::from(ca) + (f32::from(cb) - f32::from(ca)) * local_t + d;
            v.round().clamp(0.0, f32::from(max)) as u8
        };
        Rgb565::new(
            quant(a.r(), b.r(), 31),
            quant(a.g(), b.g(), 63),
            quant(a.b(), b.b(), 31),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use embedded_graphics::pixelcolor::Rgb565;
    use embedded_graphics::prelude::RgbColor;

    #[test]
    fn scale_endpoints() {
        let c = Rgb565::new(31, 63, 31);
        assert_eq!(scale(c, 1.0), c);
        assert_eq!(scale(c, 0.0), Rgb565::BLACK);
    }

    #[test]
    fn scale_halves_each_channel_rounding() {
        // 31*0.5 = 15.5 -> 16, 63*0.5 = 31.5 -> 32 (round half away from zero).
        assert_eq!(scale(Rgb565::new(31, 63, 31), 0.5), Rgb565::new(16, 32, 16));
    }

    #[test]
    fn scale_clamps_factor() {
        let c = Rgb565::new(20, 40, 10);
        assert_eq!(scale(c, 2.0), c, "b > 1 clamps to identity");
        assert_eq!(scale(c, -1.0), Rgb565::BLACK, "b < 0 clamps to black");
    }

    #[test]
    fn dither_offsets_are_pinned() {
        // BAYER8[0] = 0  -> 0/64  - 0.5 = -0.5.
        assert!((dither_at(0, 0) - (-0.5)).abs() < 1e-6);
        // BAYER8[1] = 32 -> 32/64 - 0.5 =  0.0.
        assert!(dither_at(1, 0).abs() < 1e-6);
    }

    #[test]
    fn dither_tiles_every_8_pixels() {
        assert_eq!(dither_at(8, 0), dither_at(0, 0));
        assert_eq!(dither_at(0, 8), dither_at(0, 0));
        assert_eq!(dither_at(17, 42), dither_at(1, 2));
    }

    #[test]
    fn dither_offsets_stay_in_half_open_range() {
        for y in 0..8 {
            for x in 0..8 {
                let d = dither_at(x, y);
                assert!((-0.5..0.5).contains(&d), "({x},{y}) -> {d}");
            }
        }
    }

    #[test]
    fn sample_dithered_reproduces_endpoints_exactly() {
        // Nothing to dither at a pure stop: every pixel is the exact stop colour.
        let pal = Palette::new(vec![Rgb565::new(0, 0, 0), Rgb565::new(31, 63, 31)]);
        for y in 0..8 {
            for x in 0..8 {
                assert_eq!(pal.sample_dithered(0.0, x, y), Rgb565::BLACK);
                assert_eq!(pal.sample_dithered(1.0, x, y), Rgb565::new(31, 63, 31));
            }
        }
    }

    #[test]
    fn sample_dithered_dithers_before_quantizing() {
        // black->white at t=0.5 gives an un-rounded red channel of 15.5. Dithering
        // BEFORE quantization must send pixel (0,0) (offset -0.5) to 15 and a
        // zero-offset pixel (1,0) to 16 — quantizing first would band both to 16.
        let pal = Palette::new(vec![Rgb565::new(0, 0, 0), Rgb565::new(31, 63, 31)]);
        assert_eq!(pal.sample_dithered(0.5, 0, 0).r(), 15);
        assert_eq!(pal.sample_dithered(0.5, 1, 0).r(), 16);
        // The plain (round-first) sample bands to a single value.
        assert_eq!(pal.sample(0.5).r(), 16);
    }

    #[test]
    fn sample_dithered_spreads_across_the_tile() {
        // Over one 8x8 Bayer tile the mid-gradient red channel must take BOTH
        // neighbouring quantized levels (15 and 16) — the stipple that a
        // quantize-first implementation would collapse to a flat band.
        let pal = Palette::new(vec![Rgb565::new(0, 0, 0), Rgb565::new(31, 63, 31)]);
        let mut seen = std::collections::BTreeSet::new();
        for y in 0..8 {
            for x in 0..8 {
                seen.insert(pal.sample_dithered(0.5, x, y).r());
            }
        }
        assert!(
            seen.contains(&15),
            "tile missing the lower dither level (15)"
        );
        assert!(
            seen.contains(&16),
            "tile missing the upper dither level (16)"
        );
    }
}
