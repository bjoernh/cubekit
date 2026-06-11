//! The 3D surface layer — the animation layer (cubekit-spec §6.3).
//!
//! The cube is not volumetric: only surface voxels produce pixels (SDS §4.3).
//! This is a pure CPU rasterizer over [`crate::topo`]: world-space points are
//! projected onto the cube surface and written into a [`Strip`]. `splat_3d` is
//! the particle workhorse — an anti-aliased, energy-preserving deposit (the
//! `setPixelSmooth3D` equivalent); v1 uses a bilinear kernel (open question
//! §14.3).

use embedded_graphics::pixelcolor::Rgb565;
use glam::Vec3;

use crate::render::Strip;
use crate::topo::FacePos;

/// Set the single nearest surface pixel to `color` (overwrite).
pub fn set_pixel_3d(_strip: &mut Strip, _p: Vec3, _color: Rgb565) {
    todo!("Phase 4 green: nearest-surface set via topo::from_world")
}

/// Bilinear, energy-preserving splat weights for a world point: up to four
/// surrounding surface pixels with non-negative weights that sum to ~1.0 (the
/// energy of one unit splat), correctly continuing across face edges so no
/// energy is lost off an edge. Empty if the point is not near the surface.
#[must_use]
pub fn splat_weights(_p: Vec3) -> Vec<(FacePos, f32)> {
    todo!("Phase 4 green: edge-aware bilinear surface weights")
}

/// Anti-aliased, energy-preserving additive splat of `color` at world point `p`.
/// v1 is a bilinear kernel (`radius` reserved for a wider kernel, §14.3); the
/// total deposited intensity equals `color` (saturating-added into the strip).
pub fn splat_3d(_strip: &mut Strip, _p: Vec3, _color: Rgb565, _radius: f32) {
    todo!("Phase 4 green: deposit color*weight additively via splat_weights")
}

/// Draw a 3D line between two world points by rasterizing onto the surface.
pub fn line_3d(_strip: &mut Strip, _a: Vec3, _b: Vec3, _color: Rgb565) {
    todo!("Phase 4 green: sample the segment, set_pixel_3d along it")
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
        Self { pos, vel, color, age: 0.0 }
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
        Self { items: Vec::with_capacity(capacity), capacity }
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
    pub fn step(&mut self, _dt: f32, _gravity: Vec3) {
        todo!("Phase 4 green: semi-implicit Euler integrate + age")
    }

    /// Splat every particle onto the strip with the given `radius`.
    pub fn draw(&self, _strip: &mut Strip, _radius: f32) {
        todo!("Phase 4 green: splat_3d each particle")
    }
}
