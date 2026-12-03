//! The 3D surface layer — the animation layer (cubekit-spec §6.3).
//!
//! The cube is not volumetric: only surface voxels produce pixels (SDS §4.3).
//! This is a pure CPU rasterizer over [`crate::topo`]: world-space points are
//! projected onto the cube surface and written into a [`Strip`]. `splat_3d` is
//! the particle workhorse — an anti-aliased, energy-preserving deposit (the
//! `setPixelSmooth3D` equivalent); v1 uses a bilinear kernel (open question
//! §14.3).

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::RgbColor;
use glam::Vec3;

use crate::render::Strip;
use crate::topo::{self, Dir, FacePos};

/// Set the single nearest surface pixel to `color` (overwrite).
pub fn set_pixel_3d(strip: &mut Strip, p: Vec3, color: Rgb565) {
    if let Some(fp) = topo::from_world(p) {
        let pt = topo::to_strip(fp);
        if let (Ok(x), Ok(y)) = (u32::try_from(pt.x), u32::try_from(pt.y)) {
            strip.pixels_mut()[(y * topo::STRIP_WIDTH + x) as usize] = color;
        }
    }
}

/// Resolve a (possibly off-face) integer pixel coordinate on `face` to a real
/// surface [`FacePos`], walking across an edge via [`topo::step`] when an axis
/// falls outside `0..=63`. Corners (both axes off-face) step twice. Returns
/// `None` only if the input is wildly out of range.
fn resolve_pixel(face: topo::Face, ix: i32, iy: i32) -> Option<FacePos> {
    let max = i32::from(topo::MAX_INDEX);
    // In range: direct construction.
    if (0..=max).contains(&ix) && (0..=max).contains(&iy) {
        let x = u8::try_from(ix).ok()?;
        let y = u8::try_from(iy).ok()?;
        return FacePos::new(face, x, y);
    }
    // Clamp to the in-range edge pixel, then step outward across each off-face
    // axis. A unit bilinear kernel only ever overshoots by one pixel.
    let cx = ix.clamp(0, max);
    let cy = iy.clamp(0, max);
    let mut pos = FacePos::new(face, u8::try_from(cx).ok()?, u8::try_from(cy).ok()?)?;
    if ix > max {
        pos = topo::step(pos, Dir::Right).0;
    } else if ix < 0 {
        pos = topo::step(pos, Dir::Left).0;
    }
    if iy > max {
        pos = topo::step(pos, Dir::Down).0;
    } else if iy < 0 {
        pos = topo::step(pos, Dir::Up).0;
    }
    Some(pos)
}

/// Bilinear, energy-preserving splat weights for a world point: up to four
/// surrounding surface pixels with non-negative weights that sum to ~1.0 (the
/// energy of one unit splat), correctly continuing across face edges so no
/// energy is lost off an edge. Empty if the point is not near the surface.
#[must_use]
pub fn splat_weights(p: Vec3) -> Vec<(FacePos, f32)> {
    let Some((face, fx, fy)) = topo::project_to_surface(p) else {
        return Vec::new();
    };
    let x0 = fx.floor();
    let y0 = fy.floor();
    let tx = fx - x0;
    let ty = fy - y0;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "floor of a 0..=63 coord fits i32"
    )]
    let (ix0, iy0) = (x0 as i32, y0 as i32);

    // The four bilinear taps and their weights.
    let taps = [
        (ix0, iy0, (1.0 - tx) * (1.0 - ty)),
        (ix0 + 1, iy0, tx * (1.0 - ty)),
        (ix0, iy0 + 1, (1.0 - tx) * ty),
        (ix0 + 1, iy0 + 1, tx * ty),
    ];

    // Coalesce duplicate FacePos (off-face taps can resolve to the same pixel as
    // an in-range tap) by summing their weights.
    let mut out: Vec<(FacePos, f32)> = Vec::with_capacity(4);
    for (ix, iy, w) in taps {
        if w <= 1e-6 {
            continue;
        }
        let Some(fp) = resolve_pixel(face, ix, iy) else {
            continue;
        };
        if let Some(slot) = out.iter_mut().find(|(q, _)| *q == fp) {
            slot.1 += w;
        } else {
            out.push((fp, w));
        }
    }
    out
}

/// Anti-aliased, energy-preserving additive splat of `color` at world point `p`.
/// v1 is a bilinear kernel (`radius` reserved for a wider kernel, §14.3); the
/// total deposited intensity equals `color` (saturating-added into the strip).
pub fn splat_3d(strip: &mut Strip, p: Vec3, color: Rgb565, _radius: f32) {
    // `radius` is accepted for API stability but the v1 kernel is the unit
    // bilinear footprint from `splat_weights` (§14.3).
    let (cr, cg, cb) = (
        f32::from(color.r()),
        f32::from(color.g()),
        f32::from(color.b()),
    );
    for (fp, w) in splat_weights(p) {
        let pt = topo::to_strip(fp);
        let (Ok(x), Ok(y)) = (u32::try_from(pt.x), u32::try_from(pt.y)) else {
            continue;
        };
        let idx = (y * topo::STRIP_WIDTH + x) as usize;
        let cur = strip.pixels()[idx];
        // Additive deposit per channel, rounded and saturated to the Rgb565
        // channel maxima (r,b: 0..=31, g: 0..=63).
        let add = |existing: u8, ch: f32, maxv: u8| -> u8 {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "value is rounded and clamped to 0..=maxv before the cast"
            )]
            let v = (f32::from(existing) + ch * w)
                .round()
                .clamp(0.0, f32::from(maxv)) as u8;
            v
        };
        strip.pixels_mut()[idx] = Rgb565::new(
            add(cur.r(), cr, 31),
            add(cur.g(), cg, 63),
            add(cur.b(), cb, 31),
        );
    }
}

/// Draw a 3D line between two world points by rasterizing onto the surface.
pub fn line_3d(strip: &mut Strip, a: Vec3, b: Vec3, color: Rgb565) {
    // Sample at sub-pixel spacing along the segment so endpoints and interior
    // pixels are all lit (world units ≈ pixels, so ~2 samples per unit).
    let dist = (b - a).length();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "step count is a small non-negative integer"
    )]
    let steps = (dist * 2.0).ceil().max(1.0) as u16;
    for i in 0..=steps {
        let t = f32::from(i) / f32::from(steps);
        set_pixel_3d(strip, a.lerp(b, t), color);
    }
}

/// One particle in a [`Particles`] system.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Particle {
    /// World-space position.
    pub pos: Vec3,
    /// World-space velocity.
    pub vel: Vec3,
    /// Colour.
    pub color: Rgb565,
    /// Age in seconds (advanced by `step`).
    pub age: f32,
}

impl Particle {
    /// A particle at `pos` with velocity `vel` and `color`, age 0.
    #[must_use]
    pub fn new(pos: Vec3, vel: Vec3, color: Rgb565) -> Self {
        Self {
            pos,
            vel,
            color,
            age: 0.0,
        }
    }
}

/// A fixed-capacity particle system with a `dt` integrator and gravity — the
/// standard flowing-particles shape (cubekit-spec §6.3).
pub struct Particles {
    items: Vec<Particle>,
    capacity: usize,
}

impl Particles {
    /// A system holding at most `capacity` particles.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            items: Vec::with_capacity(capacity),
            capacity,
        }
    }

    /// Try to add a particle; returns `false` (and drops it) if at capacity.
    pub fn spawn(&mut self, p: Particle) -> bool {
        if self.items.len() >= self.capacity {
            false
        } else {
            self.items.push(p);
            true
        }
    }

    /// Number of live particles.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the system holds no particles.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The live particles.
    #[must_use]
    pub fn particles(&self) -> &[Particle] {
        &self.items
    }

    /// Integrate one timestep: `vel += gravity*dt`, `pos += vel*dt`, `age += dt`,
    /// for every particle. Deterministic in `dt` and `gravity`.
    pub fn step(&mut self, dt: f32, gravity: Vec3) {
        for p in &mut self.items {
            // Semi-implicit (symplectic) Euler: velocity is updated first, then
            // position uses the new velocity.
            p.vel += gravity * dt;
            p.pos += p.vel * dt;
            p.age += dt;
        }
    }

    /// Splat every particle onto the strip with the given `radius`.
    pub fn draw(&self, strip: &mut Strip, radius: f32) {
        for p in &self.items {
            splat_3d(strip, p.pos, p.color, radius);
        }
    }
}
