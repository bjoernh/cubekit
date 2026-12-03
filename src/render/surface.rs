//! External pixel surfaces — blitting foreign-resolution buffers onto faces.
//!
//! [`ExternalSurface`] is an owned RGB buffer that an external renderer (an
//! emulator core, a video decoder, an image loader) writes into;
//! [`ExternalSurface::blit`] resamples a source window onto a face through a
//! [`Viewport`] with a quarter-turn rotation and a choice of filter.
//!
//! Pixels are stored as `0x00RRGGBB` in a `u32` (8-bit channels, [`pack_rgb`])
//! so filtering happens at full precision; narrowing to the strip's `Rgb565`
//! is the last step of the blit. The [`Filter::Area`] box filter is exact for
//! integer scale ratios (a 2:1 blit averages 2×2 blocks) and energy-preserving
//! for fractional ones (144→64 is the 2.25× fit-height mode), so downscaled
//! pixel art keeps its overall brightness.
//!
//! Rotation follows the [`crate::topo::Rotation`] convention: quarter-turns are
//! **counter-clockwise** as seen looking at the face from outside (x→right,
//! y→down), so under `R90` the content's up edge points screen-left —
//! consistent with [`Rotation::apply`] sending `Up → Left`.

use embedded_graphics::pixelcolor::Rgb565;

use crate::topo::{FACE_SIZE, Face, FacePos, Rotation, STRIP_WIDTH};

use super::Strip;

/// Face-position drawing helpers on the full strip (cubekit#10). These fold the
/// two idioms every ported app re-derived: writing a single face pixel by
/// `FacePos` (the snake example's `put()`) and finding a face's base offset in
/// the flat buffer (Breathe's `face_bases()`).
impl Strip {
    /// Set the strip pixel under a face position. Out-of-bounds writes are
    /// silently ignored, matching the `put()` in the snake example — a
    /// [`FacePos`] is always in range, so this is total by construction.
    pub fn put(&mut self, pos: FacePos, color: Rgb565) {
        let p = crate::topo::to_strip(pos);
        if let (Ok(px), Ok(py)) = (u32::try_from(p.x), u32::try_from(p.y)) {
            let idx = (py * STRIP_WIDTH + px) as usize;
            if let Some(slot) = self.pixels_mut().get_mut(idx) {
                *slot = color;
            }
        }
    }

    /// The flat pixel-buffer index (`y * STRIP_WIDTH + x`) of `face`'s local
    /// `(0, 0)` — the base offset for shader-style loops over
    /// [`pixels_mut`](Strip::pixels_mut). Equivalent to Breathe's `face_bases()`.
    #[must_use]
    #[allow(
        clippy::cast_sign_loss,
        reason = "a face-local (0,0) always maps to a non-negative strip coordinate"
    )]
    pub fn face_base(&self, face: Face) -> usize {
        let p = crate::topo::to_strip(
            FacePos::new(face, 0, 0).expect("(0,0) is a valid face position"),
        );
        p.y as usize * STRIP_WIDTH as usize + p.x as usize
    }
}

/// Pack 8-bit channels into a surface pixel (`0x00RRGGBB`).
#[must_use]
pub const fn pack_rgb(r: u8, g: u8, b: u8) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// Unpack a surface pixel into 8-bit channels.
const fn unpack_rgb(p: u32) -> (u32, u32, u32) {
    ((p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff)
}

/// Narrow 8-bit channels to `Rgb565` with round-to-nearest.
#[allow(
    clippy::cast_possible_truncation,
    reason = "channel math is bounded to 5/6-bit ranges before the cast"
)]
const fn rgb888_to_565(r: u32, g: u32, b: u32) -> Rgb565 {
    Rgb565::new(
        ((r * 31 + 127) / 255) as u8,
        ((g * 63 + 127) / 255) as u8,
        ((b * 31 + 127) / 255) as u8,
    )
}

/// An axis-aligned pixel rectangle: signed origin, unsigned size.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width in pixels.
    pub w: u32,
    /// Height in pixels.
    pub h: u32,
}

impl Rect {
    /// A full 64×64 face.
    pub const FACE: Rect = Rect::new(0, 0, FACE_SIZE as u32, FACE_SIZE as u32);

    /// A rectangle from origin and size.
    #[must_use]
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Rect {
        Rect { x, y, w, h }
    }

    /// One past the right edge.
    #[must_use]
    pub const fn right(self) -> i64 {
        self.x as i64 + self.w as i64
    }

    /// One past the bottom edge.
    #[must_use]
    pub const fn bottom(self) -> i64 {
        self.y as i64 + self.h as i64
    }

    /// Whether the rectangle covers no pixels.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// The overlapping region, or an empty `Rect` if the two are disjoint.
    #[must_use]
    pub fn intersect(self, other: Rect) -> Rect {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        let w = u32::try_from(x1 - i64::from(x0)).unwrap_or(0);
        let h = u32::try_from(y1 - i64::from(y0)).unwrap_or(0);
        Rect::new(x0, y0, w, h)
    }
}

/// How source pixels are resampled onto destination pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Filter {
    /// Point sampling at each destination pixel's source-span centre. Exact
    /// (and cheapest) for 1:1 blits; drops pixels when downscaling.
    Nearest,
    /// Separable box filter: each destination pixel is the exact area average
    /// of its source span. Handles fractional ratios; integer ratios reduce to
    /// block averaging.
    #[default]
    Area,
}

/// Where and how a source window lands on a face.
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    /// Source window, in surface pixels. Clamped to the surface extent.
    pub src: Rect,
    /// Destination face.
    pub face: Face,
    /// Destination region in face-local pixels (usually [`Rect::FACE`]).
    /// Clipped to the face; for `R90`/`R270` the content's axes swap inside
    /// this region.
    pub dst: Rect,
    /// Counter-clockwise rotation applied to the rendered content (matches
    /// [`crate::topo::Rotation`]; see module docs).
    pub rotation: Rotation,
    /// Resampling filter.
    pub filter: Filter,
}

impl Viewport {
    /// A viewport covering the whole of `face` with no rotation.
    #[must_use]
    pub const fn full_face(src: Rect, face: Face, filter: Filter) -> Viewport {
        Viewport {
            src,
            face,
            dst: Rect::FACE,
            rotation: Rotation::R0,
            filter,
        }
    }
}

/// An owned, fixed-size pixel buffer at a foreign resolution (`0x00RRGGBB`
/// per pixel, row-major). See the module docs for the lifecycle: an external
/// renderer fills it, [`blit`](Self::blit) projects it onto faces.
pub struct ExternalSurface {
    width: u32,
    height: u32,
    buf: Vec<u32>,
}

impl ExternalSurface {
    /// A new zeroed (black) surface.
    ///
    /// # Panics
    /// Panics if either dimension is `0`.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Self {
        assert!(
            width > 0 && height > 0,
            "surface dimensions must be non-zero"
        );
        let pixels = (width as usize) * (height as usize);
        Self {
            width,
            height,
            buf: vec![0; pixels],
        }
    }

    /// Width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The raw pixel buffer (row-major, `y * width + x`).
    #[must_use]
    pub fn pixels(&self) -> &[u32] {
        &self.buf
    }

    /// The raw pixel buffer, mutable.
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        &mut self.buf
    }

    /// Raw pointer to the pixel buffer, for an FFI renderer that writes frames
    /// directly. The pointer is stable for the surface's lifetime (the buffer
    /// is allocated once and never reallocated). The writer must stay within
    /// `width * height` `u32`s and must not write concurrently with Rust
    /// access to the buffer.
    pub fn as_mut_ptr(&mut self) -> *mut u32 {
        self.buf.as_mut_ptr()
    }

    /// Resample the `vp.src` window onto `vp.face`/`vp.dst` of `strip`.
    ///
    /// Out-of-range regions clip silently (matching [`super::FaceView`]):
    /// `src` is clamped to the surface, `dst` to the face, and an empty
    /// intersection is a no-op. Never panics.
    pub fn blit(&self, strip: &mut Strip, vp: &Viewport) {
        // Fixed-point precision: source coordinates carry 8 fractional bits.
        const FP: u32 = 8;

        let surface = Rect::new(0, 0, self.width, self.height);
        let src = vp.src.intersect(surface);
        let clip = vp.dst.intersect(Rect::FACE);
        if src.is_empty() || clip.is_empty() {
            return;
        }

        // Content extent: the un-rotated image dimensions inside `dst`.
        // Quarter turns swap the axes.
        let (dw, dh) = (vp.dst.w, vp.dst.h);
        let swap = matches!(vp.rotation, Rotation::R90 | Rotation::R270);
        let (cw, ch) = if swap { (dh, dw) } else { (dw, dh) };
        if cw == 0 || ch == 0 {
            return;
        }

        // Source step per content pixel (24.8). Truncation can leave a
        // sub-pixel sliver of `src` uncovered at the right/bottom edge; the
        // ratios used in practice (1:1, 2:1, 2.25:1 onto a full face) divide
        // exactly.
        let step_x = (i64::from(src.w) << FP) / i64::from(cw);
        let step_y = (i64::from(src.h) << FP) / i64::from(ch);

        let origin = crate::topo::to_strip(
            FacePos::new(vp.face, 0, 0).expect("(0,0) is a valid face position"),
        );
        let pixels = strip.pixels_mut();

        for fy in clip.y..i32::try_from(clip.bottom()).unwrap_or(i32::MAX) {
            for fx in clip.x..i32::try_from(clip.right()).unwrap_or(i32::MAX) {
                // Destination position relative to the (unclipped) dst rect.
                let lx = (fx - vp.dst.x).unsigned_abs();
                let ly = (fy - vp.dst.y).unsigned_abs();
                // Inverse-rotate into content coordinates (see module docs;
                // pinned against `Rotation::apply` by the unit tests).
                let (cx, cy) = match vp.rotation {
                    Rotation::R0 => (lx, ly),
                    Rotation::R90 => (dh - 1 - ly, lx),
                    Rotation::R180 => (dw - 1 - lx, dh - 1 - ly),
                    Rotation::R270 => (ly, dw - 1 - lx),
                };
                // Source span of this content pixel, relative to `src` (24.8).
                let x0 = i64::from(cx) * step_x;
                let y0 = i64::from(cy) * step_y;

                let color = match vp.filter {
                    Filter::Nearest => self.sample_nearest(src, x0 + step_x / 2, y0 + step_y / 2),
                    Filter::Area => self.sample_area(src, x0, y0, step_x, step_y),
                };

                let sx = origin.x + fx;
                let sy = origin.y + fy;
                if let (Ok(ux), Ok(uy)) = (u32::try_from(sx), u32::try_from(sy)) {
                    pixels[(uy * STRIP_WIDTH + ux) as usize] = color;
                }
            }
        }
    }

    /// Point-sample the pixel containing the 24.8 source position.
    fn sample_nearest(&self, src: Rect, pos_x: i64, pos_y: i64) -> Rgb565 {
        let sx = clamp_to(pos_x >> 8, src.w);
        let sy = clamp_to(pos_y >> 8, src.h);
        let px = self.buf
            [((src.y.unsigned_abs() + sy) * self.width + src.x.unsigned_abs() + sx) as usize];
        let (r, g, b) = unpack_rgb(px);
        rgb888_to_565(r, g, b)
    }

    /// Box-average the source span `[x0, x0+sx) × [y0, y0+sy)` (24.8, relative
    /// to `src`). Weights are the exact overlap of the span with each source
    /// pixel; dividing by the accumulated weight keeps edge spans
    /// energy-correct even when the span is clipped by the source window.
    fn sample_area(&self, src: Rect, x0: i64, y0: i64, sx: i64, sy: i64) -> Rgb565 {
        let (mut acc_r, mut acc_g, mut acc_b, mut acc_w) = (0u64, 0u64, 0u64, 0u64);

        let mut wy_iter = SpanWeights::new(y0, sy, src.h);
        while let Some((iy, wy)) = wy_iter.next_cell() {
            let row = (src.y.unsigned_abs() + iy) * self.width + src.x.unsigned_abs();
            let mut wx_iter = SpanWeights::new(x0, sx, src.w);
            while let Some((ix, wx)) = wx_iter.next_cell() {
                let w = wx * wy;
                let (r, g, b) = unpack_rgb(self.buf[(row + ix) as usize]);
                acc_r += u64::from(r) * w;
                acc_g += u64::from(g) * w;
                acc_b += u64::from(b) * w;
                acc_w += w;
            }
        }
        if acc_w == 0 {
            return Rgb565::new(0, 0, 0);
        }
        let half = acc_w / 2;
        rgb888_to_565(
            u32::try_from((acc_r + half) / acc_w).unwrap_or(255),
            u32::try_from((acc_g + half) / acc_w).unwrap_or(255),
            u32::try_from((acc_b + half) / acc_w).unwrap_or(255),
        )
    }
}

/// Clamp a (possibly negative) source index into `0..len`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "value is clamped to 0..len (a u32 range) before the cast"
)]
fn clamp_to(v: i64, len: u32) -> u32 {
    v.clamp(0, i64::from(len) - 1) as u32
}

/// Iterates the integer source cells overlapped by a 24.8 span `[a, a+len)`,
/// yielding `(cell_index, overlap_weight)` with weights in 24.8 units, clipped
/// to `0..cells`.
struct SpanWeights {
    /// Next cell to visit.
    cell: i64,
    /// One past the last cell to visit.
    end: i64,
    /// Span start (24.8).
    a: i64,
    /// Span end (24.8).
    b: i64,
    /// Total cells available.
    cells: u32,
}

impl SpanWeights {
    fn new(a: i64, len: i64, cells: u32) -> SpanWeights {
        let b = a + len.max(1);
        SpanWeights {
            cell: a >> 8,
            end: ((b - 1) >> 8) + 1,
            a,
            b,
            cells,
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "cell is clipped to 0..cells (a u32 range) before the cast"
    )]
    fn next_cell(&mut self) -> Option<(u32, u64)> {
        loop {
            if self.cell >= self.end {
                return None;
            }
            let i = self.cell;
            self.cell += 1;
            if i < 0 || i >= i64::from(self.cells) {
                continue;
            }
            let lo = self.a.max(i << 8);
            let hi = self.b.min((i + 1) << 8);
            if hi > lo {
                return Some((i as u32, (hi - lo).unsigned_abs()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_intersect_overlap_disjoint_and_contained() {
        let a = Rect::new(0, 0, 64, 64);
        assert_eq!(
            a.intersect(Rect::new(32, 32, 64, 64)),
            Rect::new(32, 32, 32, 32)
        );
        assert!(a.intersect(Rect::new(64, 0, 8, 8)).is_empty());
        assert!(a.intersect(Rect::new(-8, -8, 8, 8)).is_empty());
        assert_eq!(a.intersect(Rect::new(8, 8, 4, 4)), Rect::new(8, 8, 4, 4));
        // Negative-origin rect intersecting the face keeps only the overlap.
        assert_eq!(
            a.intersect(Rect::new(-8, -8, 16, 16)),
            Rect::new(0, 0, 8, 8)
        );
    }

    #[test]
    fn pack_unpack_roundtrip() {
        assert_eq!(pack_rgb(0x12, 0x34, 0x56), 0x0012_3456);
        assert_eq!(unpack_rgb(pack_rgb(255, 0, 127)), (255, 0, 127));
    }

    #[test]
    fn rgb888_to_565_roundtrips_bit_replicated_channels() {
        // The standard 565→888 expansion (bit replication) must narrow back to
        // the original channel for every representable value.
        use embedded_graphics::prelude::RgbColor;
        for r5 in 0u32..32 {
            let r8 = (r5 << 3) | (r5 >> 2);
            assert_eq!(u32::from(rgb888_to_565(r8, 0, 0).r()), r5, "r5={r5}");
        }
        for g6 in 0u32..64 {
            let g8 = (g6 << 2) | (g6 >> 4);
            assert_eq!(u32::from(rgb888_to_565(0, g8, 0).g()), g6, "g6={g6}");
        }
        for b5 in 0u32..32 {
            let b8 = (b5 << 3) | (b5 >> 2);
            assert_eq!(u32::from(rgb888_to_565(0, 0, b8).b()), b5, "b5={b5}");
        }
    }

    #[test]
    fn put_writes_the_pixel_under_a_face_position() {
        use embedded_graphics::prelude::RgbColor;
        let mut s = Strip::new();
        let pos = FacePos::new(Face::Front, 5, 7).expect("in range");
        s.put(pos, Rgb565::new(31, 0, 0));
        // Front is strip band 1, so local (5,7) lands at strip (64+5, 7).
        let p = crate::topo::to_strip(pos);
        assert_eq!(p.x, 69);
        assert_eq!(p.y, 7);
        assert_eq!(s.get(69, 7), Rgb565::new(31, 0, 0));
        // Only that pixel changed.
        assert_eq!(s.get(70, 7), Rgb565::BLACK);
        assert_eq!(s.get(69, 8), Rgb565::BLACK);
    }

    #[test]
    fn put_lands_on_the_right_band_per_face() {
        let mut s = Strip::new();
        // Left is band 0 -> local (0,0) is strip (0,0).
        s.put(
            FacePos::new(Face::Left, 0, 0).unwrap(),
            Rgb565::new(0, 63, 0),
        );
        assert_eq!(s.get(0, 0), Rgb565::new(0, 63, 0));
        // Bottom is band 5 -> local (63,63) is strip (5*64+63, 63) = (383,63).
        s.put(
            FacePos::new(Face::Bottom, 63, 63).unwrap(),
            Rgb565::new(0, 0, 31),
        );
        assert_eq!(s.get(383, 63), Rgb565::new(0, 0, 31));
    }

    #[test]
    fn face_base_pins_every_band() {
        let s = Strip::new();
        assert_eq!(s.face_base(Face::Left), 0);
        assert_eq!(s.face_base(Face::Front), 64);
        assert_eq!(s.face_base(Face::Right), 128);
        assert_eq!(s.face_base(Face::Back), 192);
        assert_eq!(s.face_base(Face::Top), 256);
        assert_eq!(s.face_base(Face::Bottom), 320);
    }

    #[test]
    fn face_base_matches_to_strip_of_local_origin() {
        let s = Strip::new();
        for face in Face::ALL {
            let p = crate::topo::to_strip(FacePos::new(face, 0, 0).unwrap());
            let want = p.y as usize * STRIP_WIDTH as usize + p.x as usize;
            assert_eq!(s.face_base(face), want, "face {face:?}");
        }
    }

    #[test]
    fn span_weights_sum_to_span_length() {
        // The weights of any in-bounds span sum exactly to its length.
        for (a, len) in [(0i64, 576i64), (576, 576), (100, 256), (255, 2)] {
            let mut iter = SpanWeights::new(a, len, 1000);
            let mut total = 0u64;
            while let Some((_, w)) = iter.next_cell() {
                total += w;
            }
            assert_eq!(total, len.unsigned_abs(), "span ({a}, {len})");
        }
    }
}
