//! `sand` — a falling-sand toy that showcases three SDK subsystems at once
//! (cubekit-spec §13): a particle field driven by **IMU gravity** (§8.2), tinted
//! by the **audio** band energy (§8.3), splatted onto the cube surface with the
//! 3D drawing primitives (§6.3).
//!
//! Grains spawn at the face opposite gravity and slide "down" the cube under
//! whatever direction the IMU reports as down; on the dev fallback that is a
//! constant `-Z`, so the grains pile on the bottom face. The dominant audio band
//! shifts the grain hue, so the pile shimmers with the music.
//!
//! Run with `cargo run --example sand --features "audio"` (the fallback backend
//! opens a window; tilt is simulated as constant gravity without real hardware).

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::RgbColor;
use glam::Vec3;

use cubekit::app::{App, AppInfo, Ctx, Frame};
use cubekit::render::color::hsv;
use cubekit::render::space::Particle;
use cubekit::rng::Rng;

/// Half-extent of the cube in world units (a face plane sits at `±EXTENT`).
const EXTENT: f32 = cubekit::topo::FACE_SIZE as f32 / 2.0;
/// Maximum live grains (keeps the sim bounded and the frame cost flat).
const MAX_GRAINS: usize = 1500;

/// Tunables (cubekit-spec §9.1).
#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct SandParams {
    /// New grains spawned per frame.
    #[param(default = 12, min = 0, max = 64)]
    spawn_rate: u32,

    /// Gravity strength in world units / s².
    #[param(default = 90.0, min = 10.0, max = 300.0)]
    gravity: f32,

    /// Velocity retained after a grain hits a wall (0 = dead stop, 1 = no loss).
    #[param(default = 0.25, min = 0.0, max = 0.95)]
    restitution: f32,
}

/// The sand app: an owned grain field (the library `Particles` system is
/// integrate-only; sand needs per-grain wall constraints, so we keep our own).
struct Sand {
    grains: Vec<Particle>,
    /// The shared [`Rng`] (SplitMix64) so spawn jitter is deterministic and
    /// dependency-free; [`Rng::jitter`] returns a symmetric `[-1.0, 1.0)` draw.
    rng: Rng,
}

impl App for Sand {
    type Params = SandParams;

    fn init(_ctx: &mut Ctx<SandParams>) -> anyhow::Result<Self> {
        Ok(Self {
            grains: Vec::with_capacity(MAX_GRAINS),
            rng: Rng::new(0x1234_5678),
        })
    }

    fn frame(&mut self, f: &mut Frame<SandParams>) {
        let p = f.params().clone();
        let dt = f.dt().as_secs_f32();

        // Down comes from the IMU (a unit vector); scale to a world acceleration.
        let down = f.imu().gravity();
        let accel = down * p.gravity;

        // The dominant audio band picks the grain hue (silence → a warm default).
        let hue = dominant_band_hue(f.audio().bands());

        // Spawn fresh grains at the "up" face (opposite gravity), with jitter so
        // they fan out into a stream rather than a single column.
        let up = -down;
        for _ in 0..p.spawn_rate {
            if self.grains.len() >= MAX_GRAINS {
                break;
            }
            let (jx, jy) = (self.rng.jitter(), self.rng.jitter());
            // A small tangent basis around `up` for lateral spread.
            let tangent = up.cross(Vec3::X).normalize_or(Vec3::Y);
            let bitangent = up.cross(tangent).normalize_or(Vec3::Z);
            let pos = up * (EXTENT - 1.0)
                + tangent * (jx * EXTENT * 0.6)
                + bitangent * (jy * EXTENT * 0.6);
            let color = hsv(hue, 0.85, 1.0);
            self.grains.push(Particle::new(pos, Vec3::ZERO, color));
        }

        // Integrate + constrain each grain to the cube shell.
        for g in &mut self.grains {
            g.vel += accel * dt;
            g.pos += g.vel * dt;
            constrain_to_cube(g, p.restitution);
            g.age += dt;
        }

        // Render: clear, then splat every grain onto the surface.
        f.strip().clear_color(Rgb565::BLACK);
        for g in &self.grains {
            f.splat_3d(g.pos, g.color, 0.7);
        }
    }
}

/// Clamp a grain to the cube `[-EXTENT, EXTENT]³`; on any axis it hits, reflect
/// and damp the velocity by `restitution` so grains settle instead of escaping.
fn constrain_to_cube(g: &mut Particle, restitution: f32) {
    for axis in 0..3 {
        let pos = g.pos[axis];
        if pos.abs() > EXTENT {
            g.pos[axis] = EXTENT.copysign(pos);
            g.vel[axis] = -g.vel[axis] * restitution;
        }
    }
}

/// Pick a hue (0..360) from the loudest audio band, or a warm sand tone when
/// there is no audio (empty bands on the dev fallback / capture off).
fn dominant_band_hue(bands: &[f32]) -> f32 {
    if bands.is_empty() {
        return 35.0; // warm sand
    }
    let (idx, _) = bands
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
        .unwrap_or((0, &0.0));
    #[allow(clippy::cast_precision_loss, reason = "band index is small (< 64)")]
    let frac = idx as f32 / bands.len().max(1) as f32;
    20.0 + frac * 320.0
}

#[cubekit::main(app = Sand)]
const fn info() -> AppInfo {
    use cubekit::app::{Category, Requires, Sensor};
    AppInfo {
        name: "sand",
        display_name: "Sand",
        category: Category::Animation,
        requires: Requires {
            inputs: &[],
            sensors: &[Sensor::Imu],
            network: false,
        },
        ..AppInfo::defaults()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    use cubekit::backend::Backend;
    use cubekit::input::RawEvent;
    use cubekit::render::Strip;
    use cubekit::run::Event;

    /// A headless backend that runs `frames` iterations then asks to stop.
    struct Scripted {
        events: VecDeque<Vec<Event>>,
        frames_left: u32,
        primed: bool,
        pending_accept: bool,
    }

    impl Scripted {
        fn new(frames: u32) -> Self {
            Self {
                events: VecDeque::new(),
                frames_left: frames,
                primed: false,
                pending_accept: false,
            }
        }
    }

    impl Backend for Scripted {
        fn poll_events(&mut self) -> Vec<Event> {
            if self.pending_accept {
                self.pending_accept = false;
                return vec![Event::PresentAccepted];
            }
            if let Some(evs) = self.events.pop_front() {
                return evs;
            }
            if self.frames_left == 0 {
                return vec![Event::Sigterm];
            }
            Vec::new()
        }
        fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
            Vec::new()
        }
        fn present(&mut self, _strip: &Strip) {
            self.frames_left = self.frames_left.saturating_sub(1);
            if !self.primed {
                self.primed = true;
                self.pending_accept = true;
            }
        }
        fn wait_next(&mut self, _fps: f32, _running: bool) {}
    }

    #[test]
    fn grains_stay_inside_the_cube() {
        // A grain pushed hard past a wall must be clamped onto the shell.
        let mut g = Particle::new(
            Vec3::new(0.0, 0.0, EXTENT + 50.0),
            Vec3::new(0.0, 0.0, 200.0),
            Rgb565::WHITE,
        );
        constrain_to_cube(&mut g, 0.25);
        assert!(
            g.pos.z.abs() <= EXTENT + 1e-3,
            "z clamped onto the shell: {}",
            g.pos.z
        );
        assert!(g.vel.z <= 0.0, "outward velocity reflected inward");
    }

    #[test]
    fn silent_audio_picks_the_warm_default_hue() {
        assert!((dominant_band_hue(&[]) - 35.0).abs() < 1e-6);
        // A loud high band picks a hue further around the wheel than a low one.
        let low = dominant_band_hue(&[1.0, 0.0, 0.0, 0.0]);
        let high = dominant_band_hue(&[0.0, 0.0, 0.0, 1.0]);
        assert!(
            high > low,
            "a higher dominant band shifts the hue further: {low} !< {high}"
        );
    }

    #[test]
    fn runs_a_burst_of_frames_and_accumulates_grains() {
        let info = AppInfo {
            name: "sand",
            ..AppInfo::defaults()
        };
        // The smoke test drives the real app through the loop; it must not panic
        // and must leave grains on the field afterwards. We can't read the app
        // back out, so we assert the loop completes cleanly.
        cubekit::app::run_with_backend::<Sand, _>(info, Scripted::new(15)).unwrap();
    }
}
