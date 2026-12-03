//! IMU — orientation correction, gravity/linear split, shake, and the IIO read
//! path (cubekit-spec §8.2).
//!
//! The IMU surface is *semantic*, not raw: apps want `gravity()` in the cube
//! frame (the animation primitive — particles flow downhill when the cube tilts),
//! a gravity-removed `acceleration()`, the dominant `up_face()`, and a `shake()`
//! gesture. All of it is derived from a single accelerometer + gyro sample stream
//! with the `[imu]` orientation correction applied — the `applyOrientation`
//! lineage from Cube 1.x.
//!
//! The estimator ([`ImuState`]) is pure — no device, no threads — so it is driven
//! directly with synthetic samples in tests. The device wrapper ([`ImuSource`]) is
//! a thin, **headless-safe** sysfs/IIO shell: with no IIO device it never fails and
//! degrades to a static [`fallback`](ImuState::fallback) (`available() == false`,
//! distinguishable from "flat on the table"); with a device it reads one
//! `raw × scale` sample per frame and feeds [`ImuState::update`].
//!
//! Convention pinned by the tests and §8.2: `update` takes the raw accelerometer
//! **specific force** (≈ +1 g pointing *up* at rest, e.g. `(0, 0, 9.81)` with +z
//! up); `gravity()` returns the unit **downward** vector (= −normalize(low-pass
//! accel)); `acceleration()` is the linear residual with the gravity low-pass
//! removed.

use std::path::{Path, PathBuf};

use glam::{Quat, Vec3};

use crate::topo::{Dir, Face, Rotation};

/// Gravity low-pass time constant (seconds). Long enough that a brief jolt leaks
/// almost entirely into [`acceleration`](ImuState::acceleration) rather than
/// moving the gravity estimate, short enough to settle within a few seconds.
const GRAVITY_TAU: f32 = 0.5;

/// Linear-acceleration magnitude (m/s²) a shake must exceed.
const SHAKE_ACCEL_THRESH: f32 = 18.0;

/// Jerk magnitude (m/s³) a shake must exceed — the "violent" / alternating part
/// of the gesture, so a slow, hard lean does not register as a shake.
const SHAKE_JERK_THRESH: f32 = 1500.0;

// ── orientation correction ──────────────────────────────────────────────────

/// The `[imu]` orientation correction (the `applyOrientation` lineage, §8.2).
///
/// A fixed rotation that maps raw sensor axes onto the cube frame, built from
/// three plane angles: `xy` is a rotation **in the xy-plane** (about +z), `xz` in
/// the xz-plane (about +y), and `yz` in the yz-plane (about +x). They compose in
/// the order `xy ∘ xz ∘ yz` (the yz rotation is applied to a vector first), which
/// is immaterial when only one plane is set but fixes a convention otherwise.
#[derive(Clone, Copy, Debug)]
pub struct Orientation {
    rot: Quat,
}

impl Orientation {
    /// Build the correction from the three plane angles, in degrees.
    #[must_use]
    pub fn from_degrees(xy: f32, xz: f32, yz: f32) -> Self {
        let about_z = Quat::from_rotation_z(xy.to_radians());
        let about_y = Quat::from_rotation_y(xz.to_radians());
        let about_x = Quat::from_rotation_x(yz.to_radians());
        // Apply yz first, then xz, then xy (right-to-left in v' = q·v).
        Self {
            rot: (about_z * about_y * about_x).normalize(),
        }
    }

    /// Build the correction from the parsed `[imu]` config section.
    #[must_use]
    pub fn from_config(cfg: &cube_config::ImuConfig) -> Self {
        Self::from_degrees(
            degrees_f32(cfg.xy_rotation_deg),
            degrees_f32(cfg.xz_rotation_deg),
            degrees_f32(cfg.yz_rotation_deg),
        )
    }

    /// The identity correction (no rotation).
    #[must_use]
    pub fn identity() -> Self {
        Self {
            rot: Quat::IDENTITY,
        }
    }

    /// Apply the correction to a sensor-frame vector, yielding a cube-frame vector.
    #[must_use]
    pub fn apply(&self, v: Vec3) -> Vec3 {
        self.rot * v
    }
}

/// Narrow the f64 config angle to the f32 math domain. The IMU math is f32
/// throughout (glam); a config angle in degrees loses nothing meaningful here.
#[allow(
    clippy::cast_possible_truncation,
    reason = "config angle in degrees narrows to the f32 IMU math domain"
)]
fn degrees_f32(deg: f64) -> f32 {
    deg as f32
}

// ── up_face dominance ───────────────────────────────────────────────────────

/// The face whose outward normal points most "up" — i.e. is most anti-parallel
/// to `gravity` (§8.2). This is the dominant face that connects the IMU to the
/// game/topology layer. Deterministic on ties: the first face in [`Face::ALL`]
/// order wins.
#[must_use]
pub fn up_face(gravity: Vec3) -> Face {
    let up = -gravity;
    let mut best = Face::Front;
    let mut best_dot = f32::NEG_INFINITY;
    for face in Face::ALL {
        let dot = face.outward_normal().dot(up);
        if dot > best_dot {
            best_dot = dot;
            best = face;
        }
    }
    best
}

/// The counter-clockwise rotation that makes content rendered on `face` appear
/// upright — i.e. content-up points toward world-up (`-gravity`) — when passed
/// to a render viewport (e.g. `render::surface::Viewport::rotation`).
///
/// Picks the in-plane cardinal direction of `face` most aligned with world-up
/// and returns the rotation mapping [`Dir::Up`] onto it. When gravity is
/// (near-)normal to the face — the face lies roughly horizontal and no
/// in-plane direction is meaningfully "up" — it returns [`Rotation::R0`];
/// callers tracking handheld orientation should hold their previous value
/// instead (hysteresis), as the result flips easily in that regime.
#[must_use]
pub fn face_up_rotation(gravity: Vec3, face: Face) -> Rotation {
    // Fraction of |up| the in-plane component must reach before the result is
    // meaningful; below it the face is (near-)horizontal.
    const IN_PLANE_EPS: f32 = 0.2;

    let up = -gravity;
    let (r, d, _) = face.frame();
    let (ru, du) = (r.dot(up), d.dot(up));
    // `<=` so a zero gravity vector (0 ≤ 0) is degenerate too.
    if ru.abs().max(du.abs()) <= IN_PLANE_EPS * up.length() {
        return Rotation::R0;
    }
    let best = if ru.abs() >= du.abs() {
        if ru > 0.0 { Dir::Right } else { Dir::Left }
    } else if du > 0.0 {
        Dir::Down
    } else {
        Dir::Up
    };
    crate::topo::rotation_between(Dir::Up, best)
}

// ── pure estimator ──────────────────────────────────────────────────────────

/// A detected shake gesture (§8.2). Kept minimal until hardware validation.
#[derive(Clone, Copy, Debug)]
pub struct ShakeEvent {
    /// Peak linear-acceleration magnitude (m/s²) that triggered the shake.
    pub magnitude: f32,
}

/// The pure IMU estimator (§8.2): no device, no threads — driven directly with
/// samples in tests and by [`ImuSource`] on hardware.
///
/// It maintains a low-pass estimate of the (orientation-corrected) accelerometer
/// as gravity, splits each sample into gravity + linear acceleration, passes the
/// gyro through, and runs a magnitude+jerk shake detector.
pub struct ImuState {
    orientation: Orientation,
    available: bool,
    /// Whether the gravity low-pass has been seeded from the first sample.
    seeded: bool,
    /// Low-pass (un-normalized) estimate of the corrected accel ≈ +g, "up".
    gravity_lp: Vec3,
    /// Linear acceleration of the most recent sample (corrected accel − gravity).
    linear: Vec3,
    /// Orientation-corrected gyro of the most recent sample.
    angular: Vec3,
    /// Shake detected on the most recent `update`, else `None`.
    last_shake: Option<ShakeEvent>,
}

impl ImuState {
    /// A live estimator (`available() == true`) with the given correction.
    #[must_use]
    pub fn new(orientation: Orientation) -> Self {
        Self {
            orientation,
            available: true,
            seeded: false,
            // +z up before the first sample, so `gravity()` is a valid unit vector.
            gravity_lp: Vec3::Z,
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
            last_shake: None,
        }
    }

    /// The static fallback used when no IIO device is present: `available()` is
    /// `false`, `gravity()` is a unit downward vector, and it never shakes.
    #[must_use]
    pub fn fallback() -> Self {
        Self {
            orientation: Orientation::identity(),
            available: false,
            seeded: true,
            gravity_lp: Vec3::Z,
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
            last_shake: None,
        }
    }

    /// Feed one sample. `accel` is the raw accelerometer specific force
    /// (≈ +1 g pointing *up* at rest); `gyro` is the angular rate; `dt` the
    /// elapsed time in seconds. Both are orientation-corrected on the way in.
    pub fn update(&mut self, accel: Vec3, gyro: Vec3, dt: f32) {
        let a = self.orientation.apply(accel);
        self.angular = self.orientation.apply(gyro);

        let prev_linear = self.linear;
        if self.seeded {
            // Time-constant EMA: alpha = dt / (tau + dt).
            let alpha = if dt > 0.0 {
                dt / (GRAVITY_TAU + dt)
            } else {
                0.0
            };
            self.gravity_lp = self.gravity_lp.lerp(a, alpha);
        } else {
            self.gravity_lp = a;
            self.seeded = true;
        }
        self.linear = a - self.gravity_lp;

        // Shake = large linear acceleration *and* large jerk (a violent,
        // fast-reversing motion), so a slow hard tilt is not a shake.
        self.last_shake = None;
        if self.available {
            let jerk = if dt > 0.0 {
                (self.linear - prev_linear) / dt
            } else {
                Vec3::ZERO
            };
            let mag = self.linear.length();
            if mag > SHAKE_ACCEL_THRESH && jerk.length() > SHAKE_JERK_THRESH {
                self.last_shake = Some(ShakeEvent { magnitude: mag });
            }
        }
    }

    /// The unit **downward** gravity vector in the cube frame (§8.2).
    #[must_use]
    pub fn gravity(&self) -> Vec3 {
        -self.gravity_lp.normalize()
    }

    /// Linear acceleration with gravity removed (≈ 0 at rest, picks up transients).
    #[must_use]
    pub fn acceleration(&self) -> Vec3 {
        self.linear
    }

    /// The orientation-corrected gyro reading of the most recent sample.
    #[must_use]
    pub fn angular_velocity(&self) -> Vec3 {
        self.angular
    }

    /// The face pointing most "up" given the current gravity estimate.
    #[must_use]
    pub fn up_face(&self) -> Face {
        up_face(self.gravity())
    }

    /// The shake detected on the most recent `update`, if any.
    #[must_use]
    pub fn shake(&self) -> Option<ShakeEvent> {
        self.last_shake
    }

    /// Whether a live IMU device is backing this estimator.
    #[must_use]
    pub fn available(&self) -> bool {
        self.available
    }
}

// ── frame-facing view ───────────────────────────────────────────────────────

/// The frame-facing IMU accessor returned by `Frame::imu()` (§8.2). A cheap,
/// `Copy` borrow of the frame's [`ImuState`]; every accessor mirrors the
/// estimator one-to-one.
#[derive(Clone, Copy)]
pub struct ImuView<'a> {
    state: &'a ImuState,
}

impl<'a> ImuView<'a> {
    /// Wrap a borrowed estimator.
    #[must_use]
    pub(crate) fn new(state: &'a ImuState) -> Self {
        Self { state }
    }

    /// Whether a live IMU device is present (`false` for the fallback).
    #[must_use]
    pub fn available(&self) -> bool {
        self.state.available()
    }

    /// The unit downward gravity vector in the cube frame.
    #[must_use]
    pub fn gravity(&self) -> Vec3 {
        self.state.gravity()
    }

    /// Linear acceleration with gravity removed.
    #[must_use]
    pub fn acceleration(&self) -> Vec3 {
        self.state.acceleration()
    }

    /// The angular rate (gyro) reading.
    #[must_use]
    pub fn angular_velocity(&self) -> Vec3 {
        self.state.angular_velocity()
    }

    /// The dominant "up" face.
    #[must_use]
    pub fn up_face(&self) -> Face {
        self.state.up_face()
    }

    /// The shake detected this frame, if any.
    #[must_use]
    pub fn shake(&self) -> Option<ShakeEvent> {
        self.state.shake()
    }

    /// [`face_up_rotation`] for the current gravity estimate.
    #[must_use]
    pub fn face_up_rotation(&self, face: Face) -> Rotation {
        face_up_rotation(self.gravity(), face)
    }
}

// ── hardware source (IIO) ───────────────────────────────────────────────────

/// Default path to the system config carrying the `[imu]` correction.
const SYSTEM_CONFIG: &str = "/etc/cube/system.toml";
/// Where the kernel exposes IIO devices.
const IIO_DEVICES: &str = "/sys/bus/iio/devices";

/// A runtime IMU source: an [`ImuState`] plus an optional IIO device handle
/// (cubekit-spec §8.2). Headless-safe — [`detect`](Self::detect) never fails and,
/// with no device, yields a static fallback.
pub struct ImuSource {
    state: ImuState,
    device: Option<IioDevice>,
}

impl ImuSource {
    /// Read the `[imu]` correction (best-effort) and try to open an IIO
    /// accelerometer+gyro. With no device the source holds a static
    /// [`ImuState::fallback`] (`available() == false`).
    #[must_use]
    pub fn detect() -> Self {
        let orientation = load_orientation(Path::new(SYSTEM_CONFIG));
        match IioDevice::detect(Path::new(IIO_DEVICES)) {
            Some(device) => Self {
                state: ImuState::new(orientation),
                device: Some(device),
            },
            None => Self {
                state: ImuState::fallback(),
                device: None,
            },
        }
    }

    /// Poll one sample. With a device, read `raw × scale` and feed the estimator;
    /// otherwise a no-op (the fallback stays static). A failed read is skipped so
    /// a transient sysfs error never panics the frame loop.
    pub fn poll(&mut self, dt: f32) {
        if let Some(device) = &self.device
            && let Some((accel, gyro)) = device.read()
        {
            self.state.update(accel, gyro, dt);
        }
    }

    /// The backing estimator (the source of the frame's [`ImuView`]).
    #[must_use]
    pub fn state(&self) -> &ImuState {
        &self.state
    }
}

/// Load the `[imu]` orientation correction from `system.toml`, falling back to
/// [`Orientation::identity`] if the file is absent or unparseable.
fn load_orientation(path: &Path) -> Orientation {
    match cube_config::load_system(path) {
        Ok((cfg, _report)) => Orientation::from_config(&cfg.imu),
        Err(_) => Orientation::identity(),
    }
}

/// An opened IIO accelerometer+gyro (MPU6500 layout): the device directory plus
/// the per-channel scale factors. Reads go through `std::fs` (sysfs) — no extra
/// dependency.
struct IioDevice {
    dir: PathBuf,
    accel_scale: f32,
    gyro_scale: f32,
}

impl IioDevice {
    /// Scan `base` (`/sys/bus/iio/devices`) for the first `iio:deviceN` exposing
    /// both an accelerometer and a gyro, and read its scale factors.
    fn detect(base: &Path) -> Option<IioDevice> {
        let entries = std::fs::read_dir(base).ok()?;
        for entry in entries.flatten() {
            let dir = entry.path();
            let name = dir.file_name()?.to_str()?;
            if !name.starts_with("iio:device") {
                continue;
            }
            // Require both an accel and a gyro channel before claiming the device.
            if !dir.join("in_accel_x_raw").exists() || !dir.join("in_anglvel_x_raw").exists() {
                continue;
            }
            let accel_scale = read_f32(&dir.join("in_accel_scale")).unwrap_or(1.0);
            let gyro_scale = read_f32(&dir.join("in_anglvel_scale")).unwrap_or(1.0);
            return Some(IioDevice {
                dir,
                accel_scale,
                gyro_scale,
            });
        }
        None
    }

    /// Read one accel + gyro sample (`raw × scale` per axis). Returns `None` if
    /// any channel cannot be read, so a partial read never feeds the estimator.
    fn read(&self) -> Option<(Vec3, Vec3)> {
        let accel = self.read_axes("in_accel", self.accel_scale)?;
        let gyro = self.read_axes("in_anglvel", self.gyro_scale)?;
        Some((accel, gyro))
    }

    /// Read the `{prefix}_{x,y,z}_raw` channels and scale them.
    fn read_axes(&self, prefix: &str, scale: f32) -> Option<Vec3> {
        let x = read_f32(&self.dir.join(format!("{prefix}_x_raw")))?;
        let y = read_f32(&self.dir.join(format!("{prefix}_y_raw")))?;
        let z = read_f32(&self.dir.join(format!("{prefix}_z_raw")))?;
        Some(Vec3::new(x * scale, y * scale, z * scale))
    }
}

/// Read a sysfs scalar as `f32`. Raw IIO values are integral but parse cleanly as
/// `f32`, sidestepping an integer→float cast.
fn read_f32(path: &Path) -> Option<f32> {
    std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<f32>()
        .ok()
}
