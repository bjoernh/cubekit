//! Rendering: drawing surfaces and colour helpers (cubekit-spec §6.1, §6.4, §6.5).
//!
//! The drawing substrate is `embedded-graphics` with `Color = Rgb565` — the
//! native wire format, so drawing is zero-conversion. [`Strip`] is the whole
//! 384×64 surface; [`FaceView`] is a per-face 64×64 view that maps local
//! coordinates straight onto the strip via [`crate::topo::to_strip`] (the strip
//! stores each face upright, so the mapping is a pure translation — `(0,0)` is the
//! face's physical top-left, consistent with `to_strip` by construction).

pub mod color;
pub mod space;
pub mod surface;
pub mod text;
pub mod toast;

pub use color::{Palette, dither_at, hsv, lerp, scale};
pub use space::{Particle, Particles, line_3d, set_pixel_3d, splat_3d, splat_weights};
pub use surface::{ExternalSurface, Filter, Rect, Viewport, pack_rgb};
pub use text::Font;
pub use toast::{Priority, Toast, ToastQueue, ToastStyle};

use embedded_graphics::Pixel;
use embedded_graphics::draw_target::DrawTarget;
use embedded_graphics::geometry::{OriginDimensions, Point, Size};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::RgbColor;

use crate::topo::{Face, FacePos, STRIP_HEIGHT, STRIP_WIDTH};

/// Number of pixels in the strip framebuffer.
const STRIP_PIXELS: usize = (STRIP_WIDTH * STRIP_HEIGHT) as usize;

/// The full 384×64 drawing surface, a `DrawTarget<Color = Rgb565>`.
pub struct Strip {
    buf: Vec<Rgb565>,
}

impl Default for Strip {
    fn default() -> Self {
        Self::new()
    }
}

impl Strip {
    /// A new strip, cleared to black.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buf: vec![Rgb565::BLACK; STRIP_PIXELS],
        }
    }

    /// The raw pixel buffer (row-major, `y * 384 + x`).
    #[must_use]
    pub fn pixels(&self) -> &[Rgb565] {
        &self.buf
    }

    /// The raw pixel buffer, mutable — for bulk effects and shader-style loops.
    pub fn pixels_mut(&mut self) -> &mut [Rgb565] {
        &mut self.buf
    }

    /// Read one strip pixel. Panics if out of bounds.
    #[must_use]
    pub fn get(&self, x: u32, y: u32) -> Rgb565 {
        assert!(
            x < STRIP_WIDTH && y < STRIP_HEIGHT,
            "strip coord out of bounds"
        );
        self.buf[(y * STRIP_WIDTH + x) as usize]
    }

    /// Clear the whole strip to `color`.
    pub fn clear_color(&mut self, color: Rgb565) {
        self.buf.iter_mut().for_each(|p| *p = color);
    }

    /// A correctly-oriented 64×64 view of one face.
    #[must_use]
    pub fn face(&mut self, face: Face) -> FaceView<'_> {
        let origin = crate::topo::to_strip(FacePos::new(face, 0, 0).expect("0,0 is valid"));
        FaceView {
            strip: self,
            origin,
        }
    }
}

impl OriginDimensions for Strip {
    fn size(&self) -> Size {
        Size::new(STRIP_WIDTH, STRIP_HEIGHT)
    }
}

impl DrawTarget for Strip {
    type Color = Rgb565;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(point, color) in pixels {
            if let (Ok(x), Ok(y)) = (u32::try_from(point.x), u32::try_from(point.y))
                && x < STRIP_WIDTH
                && y < STRIP_HEIGHT
            {
                self.buf[(y * STRIP_WIDTH + x) as usize] = color;
            }
        }
        Ok(())
    }
}

/// A per-face 64×64 view onto the strip. `(0,0)` is the face's physical top-left;
/// drawing clips to the face's own 64×64 region.
pub struct FaceView<'a> {
    strip: &'a mut Strip,
    /// Strip-space position of this face's local `(0,0)`.
    origin: Point,
}

impl FaceView<'_> {
    /// The strip-space origin of this face's local `(0,0)`.
    #[must_use]
    pub fn origin(&self) -> Point {
        self.origin
    }
}

impl OriginDimensions for FaceView<'_> {
    fn size(&self) -> Size {
        Size::new(
            u32::from(crate::topo::FACE_SIZE),
            u32::from(crate::topo::FACE_SIZE),
        )
    }
}

impl DrawTarget for FaceView<'_> {
    type Color = Rgb565;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        let face_size = i32::from(crate::topo::FACE_SIZE);
        let translated = pixels.into_iter().filter_map(|Pixel(point, color)| {
            if (0..face_size).contains(&point.x) && (0..face_size).contains(&point.y) {
                Some(Pixel(point + self.origin, color))
            } else {
                None
            }
        });
        self.strip.draw_iter(translated)
    }
}
