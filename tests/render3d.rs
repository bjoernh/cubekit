//! Phase 4 red tests for `cubekit::render::space` (cubekit-spec §6.3).
#![allow(clippy::float_cmp)]

use cubekit::render::Strip;
use cubekit::render::space::{Particle, Particles, line_3d, set_pixel_3d, splat_3d, splat_weights};
use cubekit::topo::{self, Dir, Face, FacePos};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::RgbColor;
use glam::Vec3;

fn fp(f: Face, x: u8, y: u8) -> FacePos {
    FacePos::new(f, x, y).unwrap()
}

fn strip_xy(p: FacePos) -> (u32, u32) {
    let pt = topo::to_strip(p);
    (u32::try_from(pt.x).unwrap(), u32::try_from(pt.y).unwrap())
}

// ── set_pixel_3d ─────────────────────────────────────────────────────────────

#[test]
fn set_pixel_3d_lights_the_nearest_surface_pixel() {
    for f in Face::ALL {
        let mut s = Strip::new();
        let p = fp(f, 20, 40);
        set_pixel_3d(&mut s, topo::to_world(p), Rgb565::RED);
        let (x, y) = strip_xy(p);
        assert_eq!(s.get(x, y), Rgb565::RED, "{f:?}");
        assert_eq!(s.pixels().iter().filter(|c| **c == Rgb565::RED).count(), 1);
    }
}

// ── splat_weights: energy conservation ───────────────────────────────────────

#[test]
fn splat_weights_conserve_energy_on_pixel_centres() {
    for f in Face::ALL {
        for &(x, y) in &[(0u8, 0u8), (32, 32), (63, 63), (10, 50)] {
            let w = splat_weights(topo::to_world(fp(f, x, y)));
            assert!(!w.is_empty(), "no weights for {f:?} ({x},{y})");
            let sum: f32 = w.iter().map(|(_, wt)| *wt).sum();
            assert!((sum - 1.0).abs() < 1e-3, "energy {sum} for {f:?} ({x},{y})");
            assert!(w.iter().all(|(_, wt)| *wt >= -1e-6), "negative weight");
        }
    }
}

#[test]
fn splat_weights_straddle_an_edge_without_losing_energy() {
    // A point halfway between a front-edge pixel and its neighbour on the
    // adjacent face must distribute energy across BOTH faces and still sum to 1.
    for y in [5u8, 32, 60] {
        let near = fp(Face::Front, 63, y);
        let across = topo::step(near, Dir::Right).0; // neighbouring pixel on Right face
        assert_ne!(across.face(), Face::Front);
        let mid = (topo::to_world(near) + topo::to_world(across)) * 0.5;

        let w = splat_weights(mid);
        let sum: f32 = w.iter().map(|(_, wt)| *wt).sum();
        assert!((sum - 1.0).abs() < 1e-3, "edge energy {sum} at y={y}");
        let faces: std::collections::HashSet<_> = w.iter().map(|(p, _)| p.face()).collect();
        assert!(
            faces.len() >= 2,
            "edge splat should cover two faces, got {faces:?}"
        );
    }
}

// ── splat_3d: additive deposit conserves colour energy ───────────────────────

#[test]
fn splat_3d_deposits_total_colour_energy() {
    let target = 60i32;
    // On a pixel centre.
    let mut s = Strip::new();
    splat_3d(
        &mut s,
        topo::to_world(fp(Face::Front, 32, 32)),
        Rgb565::new(0, 60, 0),
        1.0,
    );
    let total: i32 = s.pixels().iter().map(|c| i32::from(c.g())).sum();
    assert!((total - target).abs() <= 4, "centre energy {total}");

    // Straddling an edge: energy spread across faces still sums to ~target.
    let near = fp(Face::Front, 63, 30);
    let across = topo::step(near, Dir::Right).0;
    let mid = (topo::to_world(near) + topo::to_world(across)) * 0.5;
    let mut s2 = Strip::new();
    splat_3d(&mut s2, mid, Rgb565::new(0, 60, 0), 1.0);
    let total2: i32 = s2.pixels().iter().map(|c| i32::from(c.g())).sum();
    assert!((total2 - target).abs() <= 5, "edge energy {total2}");
}

// ── line_3d ──────────────────────────────────────────────────────────────────

#[test]
fn line_3d_lights_both_endpoints() {
    let mut s = Strip::new();
    let a = fp(Face::Front, 8, 32);
    let b = fp(Face::Front, 56, 32);
    line_3d(&mut s, topo::to_world(a), topo::to_world(b), Rgb565::RED);
    let (ax, ay) = strip_xy(a);
    let (bx, by) = strip_xy(b);
    assert_ne!(s.get(ax, ay), Rgb565::BLACK, "endpoint a unlit");
    assert_ne!(s.get(bx, by), Rgb565::BLACK, "endpoint b unlit");
    // A midpoint pixel should be lit too.
    let (mx, my) = strip_xy(fp(Face::Front, 32, 32));
    assert_ne!(s.get(mx, my), Rgb565::BLACK, "midpoint unlit");
}

// ── Particles ────────────────────────────────────────────────────────────────

#[test]
fn particles_respect_capacity() {
    let mut ps = Particles::with_capacity(2);
    assert!(ps.spawn(Particle::new(Vec3::ZERO, Vec3::ZERO, Rgb565::RED)));
    assert!(ps.spawn(Particle::new(Vec3::ZERO, Vec3::ZERO, Rgb565::RED)));
    assert!(!ps.spawn(Particle::new(Vec3::ZERO, Vec3::ZERO, Rgb565::RED)));
    assert_eq!(ps.len(), 2);
}

#[test]
fn particles_integrate_gravity_semi_implicitly() {
    let mut ps = Particles::with_capacity(1);
    ps.spawn(Particle::new(
        Vec3::new(0.0, 10.0, 0.0),
        Vec3::ZERO,
        Rgb565::RED,
    ));
    ps.step(0.5, Vec3::new(0.0, -2.0, 0.0));
    let p = ps.particles()[0];
    assert_eq!(p.vel.y, -1.0); // 0 + (-2)*0.5
    assert_eq!(p.pos.y, 9.5); // 10 + vel.y*0.5  (semi-implicit: vel updated first)
    assert_eq!(p.age, 0.5);
}

#[test]
fn particles_step_is_deterministic() {
    let make = || {
        let mut ps = Particles::with_capacity(3);
        ps.spawn(Particle::new(
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(0.1, 0.0, -0.2),
            Rgb565::RED,
        ));
        ps.spawn(Particle::new(
            Vec3::new(-4.0, 0.0, 5.0),
            Vec3::new(0.0, 0.3, 0.0),
            Rgb565::GREEN,
        ));
        ps
    };
    let mut a = make();
    let mut b = make();
    for _ in 0..10 {
        a.step(0.016, Vec3::new(0.0, -9.8, 0.0));
        b.step(0.016, Vec3::new(0.0, -9.8, 0.0));
    }
    assert_eq!(a.particles(), b.particles());
}
