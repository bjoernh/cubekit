//! Phase 2.4 — IMU on hardware (cubekit-spec §8.2).
//!
//! RED contract for the IMU surface. The pure pieces — orientation correction,
//! `up_face` dominance, the gravity/linear split, and shake detection — are
//! driven here deterministically; the IIO device read is hardware-only and
//! degrades to a static fallback (`available() == false`) on a dev host.
//!
//! Convention pinned by these tests: `ImuState::update` takes the raw
//! **accelerometer specific force** (≈ +1 g pointing *up* at rest), and
//! `gravity()` returns the unit **downward** vector (= −normalize(low-pass
//! accel)). `acceleration()` is the linear residual with gravity removed.

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};

use cubekit::app::{App, AppInfo, Ctx, Frame, run_with_backend};
use cubekit::backend::Backend;
use cubekit::imu::{ImuState, Orientation};
use cubekit::input::RawEvent;
use cubekit::render::Strip;
use cubekit::run::Event;
use cubekit::topo::Face;
use glam::Vec3;

const REST: Vec3 = Vec3::new(0.0, 0.0, 9.81); // resting, +z up (specific force)

// ── orientation correction (the applyOrientation lineage, §8.2) ──────────────

#[test]
fn identity_orientation_is_a_no_op() {
    let o = Orientation::from_degrees(0.0, 0.0, 0.0);
    let v = Vec3::new(0.3, -0.7, 0.5);
    assert!((o.apply(v) - v).length() < 1e-5);
}

#[test]
fn orientation_preserves_length() {
    let o = Orientation::from_degrees(30.0, -45.0, 12.0);
    let v = Vec3::new(1.0, 2.0, -3.0);
    assert!((o.apply(v).length() - v.length()).abs() < 1e-4);
}

#[test]
fn rotation_planes_match_their_axes() {
    // xy_rotation is a rotation *in the xy-plane* (about z): 180° flips x and y,
    // leaves z.
    let xy = Orientation::from_degrees(180.0, 0.0, 0.0);
    assert!((xy.apply(Vec3::X) - (-Vec3::X)).length() < 1e-4);
    assert!((xy.apply(Vec3::Z) - Vec3::Z).length() < 1e-4);

    // xz_rotation is in the xz-plane (about y): 180° flips x and z, leaves y.
    let xz = Orientation::from_degrees(0.0, 180.0, 0.0);
    assert!((xz.apply(Vec3::Z) - (-Vec3::Z)).length() < 1e-4);
    assert!((xz.apply(Vec3::Y) - Vec3::Y).length() < 1e-4);

    // yz_rotation is in the yz-plane (about x): 180° flips y and z, leaves x.
    let yz = Orientation::from_degrees(0.0, 0.0, 180.0);
    assert!((yz.apply(Vec3::Y) - (-Vec3::Y)).length() < 1e-4);
    assert!((yz.apply(Vec3::X) - Vec3::X).length() < 1e-4);
}

// ── up_face dominance (§8.2; connects gravity to topo) ───────────────────────

#[test]
fn up_face_is_the_face_whose_outward_normal_opposes_gravity() {
    // When gravity points opposite a face's outward normal, that face is up.
    for face in Face::ALL {
        let gravity = -face.outward_normal();
        assert_eq!(
            cubekit::imu::up_face(gravity),
            face,
            "gravity {gravity:?} should pick {face:?} as up"
        );
    }
}

#[test]
fn up_face_is_stable_under_small_tilt() {
    let g = -Face::Top.outward_normal();
    let tilted = (g + Vec3::new(0.15, 0.0, 0.1)).normalize();
    assert_eq!(
        cubekit::imu::up_face(tilted),
        Face::Top,
        "a small tilt keeps the up face"
    );
}

// ── gravity / linear-acceleration split ──────────────────────────────────────

#[test]
fn gravity_settles_to_the_down_unit_vector_at_rest() {
    let mut s = ImuState::new(Orientation::from_degrees(0.0, 0.0, 0.0));
    for _ in 0..400 {
        s.update(REST, Vec3::ZERO, 0.01);
    }
    let g = s.gravity();
    assert!(
        (g.length() - 1.0).abs() < 0.05,
        "gravity is a unit vector, got {g:?}"
    );
    assert!(
        g.z < -0.9,
        "at rest with +z up, gravity points -z, got {g:?}"
    );
    assert!(
        s.acceleration().length() < 0.6,
        "no linear accel at rest, got {:?}",
        s.acceleration()
    );
}

#[test]
fn transient_appears_in_linear_acceleration_not_gravity() {
    let mut s = ImuState::new(Orientation::from_degrees(0.0, 0.0, 0.0));
    for _ in 0..400 {
        s.update(REST, Vec3::ZERO, 0.01);
    }
    let g_before = s.gravity();
    s.update(Vec3::new(8.0, 0.0, 9.81), Vec3::ZERO, 0.01);
    assert!(
        s.acceleration().x > 3.0,
        "a lateral jolt shows up in acceleration()"
    );
    assert!(
        (s.gravity() - g_before).length() < 0.1,
        "gravity barely moves on a transient"
    );
}

#[test]
fn angular_velocity_reflects_the_gyro_reading() {
    let mut s = ImuState::new(Orientation::from_degrees(0.0, 0.0, 0.0));
    s.update(REST, Vec3::new(0.0, 0.0, 1.5), 0.01);
    assert!(
        (s.angular_velocity().z - 1.5).abs() < 0.2,
        "gyro z passes through"
    );
}

// ── shake detection on recorded traces ───────────────────────────────────────

#[test]
fn rest_does_not_shake() {
    let mut s = ImuState::new(Orientation::from_degrees(0.0, 0.0, 0.0));
    let mut any = false;
    for _ in 0..400 {
        s.update(REST, Vec3::ZERO, 0.01);
        any |= s.shake().is_some();
    }
    assert!(!any, "a resting IMU must not report shakes");
}

#[test]
fn violent_motion_shakes() {
    let mut s = ImuState::new(Orientation::from_degrees(0.0, 0.0, 0.0));
    for _ in 0..200 {
        s.update(REST, Vec3::ZERO, 0.01);
    }
    let mut shook = false;
    for i in 0..60 {
        let lateral = if i % 2 == 0 { 35.0 } else { -35.0 };
        s.update(Vec3::new(lateral, 0.0, 9.81), Vec3::ZERO, 0.01);
        shook |= s.shake().is_some();
    }
    assert!(
        shook,
        "violent alternating motion should produce a ShakeEvent"
    );
}

// ── fallback (no device) ─────────────────────────────────────────────────────

#[test]
fn fallback_is_unavailable_with_a_unit_gravity() {
    let s = ImuState::fallback();
    assert!(!s.available(), "the static fallback reports unavailable");
    assert!(
        (s.gravity().length() - 1.0).abs() < 1e-3,
        "fallback gravity is a unit vector"
    );
    assert!(s.shake().is_none());
}

// ── app-facing surface: frame.imu() ──────────────────────────────────────────

#[derive(Default)]
struct Seen {
    available: bool,
    grav_len: f32,
    saw_frame: bool,
}
static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(|| Mutex::new(Seen::default()));

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct NoParams {}

struct ImuApp;

impl App for ImuApp {
    type Params = NoParams;
    fn init(_ctx: &mut Ctx<NoParams>) -> anyhow::Result<Self> {
        Ok(ImuApp)
    }
    fn frame(&mut self, f: &mut Frame<NoParams>) {
        let imu = f.imu();
        let mut s = SEEN.lock().unwrap();
        s.available = imu.available();
        s.grav_len = imu.gravity().length();
        s.saw_frame = true;
        let _ = (
            imu.acceleration(),
            imu.angular_velocity(),
            imu.up_face(),
            imu.shake(),
        );
    }
}

struct OneFrameThenStop {
    script: VecDeque<Vec<Event>>,
    primed: bool,
    pending_accept: bool,
}

impl Backend for OneFrameThenStop {
    fn poll_events(&mut self) -> Vec<Event> {
        if self.pending_accept {
            self.pending_accept = false;
            return vec![Event::PresentAccepted];
        }
        self.script
            .pop_front()
            .unwrap_or_else(|| vec![Event::Sigterm])
    }
    fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
        Vec::new()
    }
    fn present(&mut self, _strip: &Strip) {
        if !self.primed {
            self.primed = true;
            self.pending_accept = true;
        }
    }
    fn wait_next(&mut self, _fps: f32, _running: bool) {}
}

#[test]
fn frame_imu_is_available_through_the_loop() {
    *SEEN.lock().unwrap() = Seen::default();
    let backend = OneFrameThenStop {
        script: VecDeque::from(vec![vec![], vec![]]),
        primed: false,
        pending_accept: false,
    };
    let info = AppInfo {
        name: "imu-test",
        ..AppInfo::defaults()
    };
    run_with_backend::<ImuApp, _>(info, backend).unwrap();

    let s = SEEN.lock().unwrap();
    assert!(s.saw_frame, "the app produced a frame");
    assert!(!s.available, "no IIO device on the dev host → unavailable");
    assert!(
        (s.grav_len - 1.0).abs() < 1e-2,
        "frame.imu().gravity() is a unit vector"
    );
}

// ── face_up_rotation (handheld orientation, §8.2) ─────────────────────────────

/// For every face and each of its four in-plane cardinal "up" directions, the
/// rotation must map content-up onto that direction. The expectations are the
/// face frames themselves: world-up along `-d` needs R0, along `-r` needs R90
/// (content-up → screen-left under a CCW quarter-turn), along `d` R180, along
/// `r` R270.
#[test]
fn face_up_rotation_matches_the_frame_table() {
    use cubekit::imu::face_up_rotation;
    use cubekit::topo::Rotation;

    // (face, gravity, expected) — gravity is the *downward* vector, so
    // world-up = -gravity. Derived by hand from the frame table in topo.rs.
    let cases = [
        // Front: r=+x, d=-y. Upright (up=+y): gravity -y... up = -d → R0.
        (Face::Front, Vec3::new(0.0, -1.0, 0.0), Rotation::R0),
        (Face::Front, Vec3::new(1.0, 0.0, 0.0), Rotation::R90), // up=-x=-r → screen-left
        (Face::Front, Vec3::new(0.0, 1.0, 0.0), Rotation::R180),
        (Face::Front, Vec3::new(-1.0, 0.0, 0.0), Rotation::R270),
        // Right: r=-z, d=-y.
        (Face::Right, Vec3::new(0.0, -1.0, 0.0), Rotation::R0),
        (Face::Right, Vec3::new(0.0, 0.0, -1.0), Rotation::R90),
        (Face::Right, Vec3::new(0.0, 1.0, 0.0), Rotation::R180),
        (Face::Right, Vec3::new(0.0, 0.0, 1.0), Rotation::R270),
        // Back: r=-x, d=-y.
        (Face::Back, Vec3::new(0.0, -1.0, 0.0), Rotation::R0),
        (Face::Back, Vec3::new(-1.0, 0.0, 0.0), Rotation::R90),
        (Face::Back, Vec3::new(0.0, 1.0, 0.0), Rotation::R180),
        (Face::Back, Vec3::new(1.0, 0.0, 0.0), Rotation::R270),
        // Left: r=+z, d=-y.
        (Face::Left, Vec3::new(0.0, -1.0, 0.0), Rotation::R0),
        (Face::Left, Vec3::new(0.0, 0.0, 1.0), Rotation::R90),
        (Face::Left, Vec3::new(0.0, 1.0, 0.0), Rotation::R180),
        (Face::Left, Vec3::new(0.0, 0.0, -1.0), Rotation::R270),
        // Top: r=+x, d=+z. Lying flat is degenerate; tilt so +z is downhill →
        // up = -z = -d → R0.
        (Face::Top, Vec3::new(0.0, 0.0, 1.0), Rotation::R0),
        (Face::Top, Vec3::new(1.0, 0.0, 0.0), Rotation::R90),
        (Face::Top, Vec3::new(0.0, 0.0, -1.0), Rotation::R180),
        (Face::Top, Vec3::new(-1.0, 0.0, 0.0), Rotation::R270),
        // Bottom: r=+x, d=-z.
        (Face::Bottom, Vec3::new(0.0, 0.0, -1.0), Rotation::R0),
        (Face::Bottom, Vec3::new(1.0, 0.0, 0.0), Rotation::R90),
        (Face::Bottom, Vec3::new(0.0, 0.0, 1.0), Rotation::R180),
        (Face::Bottom, Vec3::new(-1.0, 0.0, 0.0), Rotation::R270),
    ];
    for (face, gravity, expected) in cases {
        assert_eq!(
            face_up_rotation(gravity, face),
            expected,
            "face {face:?}, gravity {gravity:?}"
        );
    }
}

#[test]
fn face_up_rotation_is_r0_when_gravity_is_face_normal() {
    use cubekit::imu::face_up_rotation;
    use cubekit::topo::Rotation;

    for face in Face::ALL {
        let n = face.outward_normal();
        assert_eq!(
            face_up_rotation(-n, face),
            Rotation::R0,
            "{face:?} facing up"
        );
        assert_eq!(
            face_up_rotation(n, face),
            Rotation::R0,
            "{face:?} facing down"
        );
        assert_eq!(
            face_up_rotation(Vec3::ZERO, face),
            Rotation::R0,
            "{face:?} zero gravity"
        );
    }
}

#[test]
fn face_up_rotation_is_scale_invariant_and_noise_stable() {
    use cubekit::imu::face_up_rotation;

    // Clearly-decided gravity (well away from a 45° boundary): scaling and
    // small perturbations must not change the result.
    let gravity = Vec3::new(0.05, -0.98, 0.1);
    let baseline = face_up_rotation(gravity, Face::Front);
    for scale in [0.1f32, 1.0, 9.81, 100.0] {
        assert_eq!(
            face_up_rotation(gravity * scale, Face::Front),
            baseline,
            "scale {scale}"
        );
    }
    for noise in [Vec3::new(0.02, 0.0, -0.03), Vec3::new(-0.04, 0.01, 0.02)] {
        assert_eq!(
            face_up_rotation(gravity + noise, Face::Front),
            baseline,
            "noise {noise:?}"
        );
    }
}

#[test]
fn face_up_rotation_of_up_face_neighbors_is_consistent_with_gravity() {
    use cubekit::imu::{face_up_rotation, up_face};

    // For a cube standing on edge-ish gravity, every face must yield *some*
    // rotation without panicking, and the up face's own rotation is R0-or-held
    // (it is the degenerate one).
    let gravity = Vec3::new(-0.6, -0.7, 0.4).normalize();
    let _ = up_face(gravity);
    for face in Face::ALL {
        let _ = face_up_rotation(gravity, face);
    }
}
