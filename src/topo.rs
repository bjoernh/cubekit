//! Cube topology — the game/geometry layer (cubekit-spec §6.2).
//!
//! The cube has six 64×64 faces. This module owns, in one place, the geometry every
//! Cube 1.x game hand-rolled: checked face coordinates, edge-walking that rotates
//! position *and* heading across edges, the face↔strip mapping, and the face↔world
//! projection that links the 2D game layer to the 3D animation layer and the IMU.
//!
//! Conventions (ported from libcube `components/sdk`):
//! - Face order / index: `front=0, right=1, back=2, left=3, top=4, bottom=5`
//!   (`ScreenNumber` in libcube `Geometry.h`).
//! - Strip layout (`Pack.cpp`): the 384×64 strip places faces left→right in the
//!   physical order `left | front | right | back | top | bottom`; within a face
//!   `Screen(0,0)` is the band's top-left, x→right, y→down (no per-face rotation).
//! - World (`cube_sim/CubeGeometry.h`): a cube with `front=+Z, back=-Z, right=+X,
//!   left=-X, top=+Y, bottom=-Y`; each face is a decal seen from outside with
//!   `Screen(0,0)` at top-left, screen-x→right, screen-y→down, and `cross(R,D)`
//!   the inward normal.
//!
//! # World mapping
//!
//! Each face lies on the plane `|coord| = HALF` with `HALF = 32.0` (libcube
//! `CUBE_CENTER`). The two in-plane axes span the pixel-*center* positions of a
//! 64×64 grid: local coordinate `i ∈ 0..=63` maps to the in-plane offset
//! `i - 31.5`, i.e. the row of centres `-31.5, -30.5, …, +31.5`.
//!
//! For each face we record its local frame as three unit world vectors:
//! the screen-right `r`, the screen-down `d`, and the outward normal `n` (so the
//! libcube *inward* normal is `cross(r, d) = -n`). The world point of a pixel is
//!
//! ```text
//! to_world(face, x, y) = n*HALF + r*(x - 31.5) + d*(y - 31.5)
//! ```
//!
//! Per-face frames (derived from libcube `cubeFaceQuad`):
//!
//! | face   | r (screen-right) | d (screen-down) | n (outward) |
//! |--------|------------------|-----------------|-------------|
//! | front  | +x               | -y              | +z          |
//! | right  | -z               | -y              | +x          |
//! | back   | -x               | -y              | -z          |
//! | left   | +z               | -y              | -x          |
//! | top    | +x               | +z              | +y          |
//! | bottom | +x               | -z              | -y          |
//!
//! `from_world` snaps a world point to the face whose plane it is nearest, then
//! to the nearest pixel centre; `from_world(to_world(p)) == Some(p)` exactly for
//! all 24576 positions.
//!
//! # Rotation convention
//!
//! [`Rotation::apply`] rotates a heading **counter-clockwise** (as seen looking at
//! a face from outside, with x→right and y→down): `R90` sends
//! `Right → Up → Left → Down → Right`. [`Rotation::compose`] is `self` then
//! `other`. `step`/`neighbor` are consistent with this choice.

use embedded_graphics::geometry::Point;
use glam::Vec3;

/// Edge length of one face, in pixels.
pub const FACE_SIZE: u8 = 64;
/// Largest valid face coordinate (`FACE_SIZE - 1`).
pub const MAX_INDEX: u8 = 63;
/// Width of the unwrapped strip (`6 * FACE_SIZE`).
pub const STRIP_WIDTH: u32 = 384;
/// Height of the unwrapped strip.
pub const STRIP_HEIGHT: u32 = 64;

/// Half the cube edge length in world units (libcube `CUBE_CENTER`).
const HALF: f32 = 32.0;
/// In-plane offset of pixel centre `i`: `i - (FACE_SIZE/2 - 0.5)`.
const CENTER_OFFSET: f32 = 31.5;

/// One of the cube's six faces. Discriminants match libcube `ScreenNumber`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[repr(u8)]
pub enum Face {
    Front = 0,
    Right = 1,
    Back = 2,
    Left = 3,
    Top = 4,
    Bottom = 5,
}

impl Face {
    /// All six faces in canonical (index) order.
    pub const ALL: [Face; 6] = [
        Face::Front,
        Face::Right,
        Face::Back,
        Face::Left,
        Face::Top,
        Face::Bottom,
    ];

    /// Canonical index `0..=5` (`front=0 … bottom=5`).
    #[must_use]
    pub const fn index(self) -> u8 {
        self as u8
    }

    /// Physical strip-band index (libcube `Pack`: `left|front|right|back|top|bottom`).
    const fn strip_band(self) -> i32 {
        match self {
            Face::Left => 0,
            Face::Front => 1,
            Face::Right => 2,
            Face::Back => 3,
            Face::Top => 4,
            Face::Bottom => 5,
        }
    }

    /// The face's outward unit normal in the world frame. Consistent with
    /// [`Face::frame`]: it is the third component of the local frame, so
    /// `up_face(-face.outward_normal()) == face` for every face (cubekit-spec §8.2).
    #[must_use]
    pub fn outward_normal(self) -> Vec3 {
        self.frame().2
    }

    /// The face's local world frame: `(screen-right, screen-down, outward-normal)`,
    /// each a unit vector. The libcube *inward* normal is `cross(r, d) = -n`.
    pub(crate) const fn frame(self) -> (Vec3, Vec3, Vec3) {
        // Unit basis vectors as const-friendly literals.
        const PX: Vec3 = Vec3::new(1.0, 0.0, 0.0);
        const NX: Vec3 = Vec3::new(-1.0, 0.0, 0.0);
        const PY: Vec3 = Vec3::new(0.0, 1.0, 0.0);
        const NY: Vec3 = Vec3::new(0.0, -1.0, 0.0);
        const PZ: Vec3 = Vec3::new(0.0, 0.0, 1.0);
        const NZ: Vec3 = Vec3::new(0.0, 0.0, -1.0);
        match self {
            Face::Front => (PX, NY, PZ),
            Face::Right => (NZ, NY, PX),
            Face::Back => (NX, NY, NZ),
            Face::Left => (PZ, NY, NX),
            Face::Top => (PX, PZ, PY),
            Face::Bottom => (PX, NZ, NY),
        }
    }
}

/// A direction of travel within a face's local frame (screen-space).
///
/// `Right` increases local `x`, `Down` increases local `y`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Dir {
    /// All four directions.
    pub const ALL: [Dir; 4] = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];

    /// The opposite heading.
    #[must_use]
    pub const fn opposite(self) -> Dir {
        match self {
            Dir::Up => Dir::Down,
            Dir::Down => Dir::Up,
            Dir::Left => Dir::Right,
            Dir::Right => Dir::Left,
        }
    }

    /// The unit world vector of this heading in `face`'s local frame.
    fn world(self, face: Face) -> Vec3 {
        let (r, d, _) = face.frame();
        match self {
            Dir::Right => r,
            Dir::Left => -r,
            Dir::Down => d,
            Dir::Up => -d,
        }
    }
}

/// An edge of a face, named by the local direction it bounds.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

impl Edge {
    /// The outward heading that leaves a face across this edge.
    const fn outward(self) -> Dir {
        match self {
            Edge::Top => Dir::Up,
            Edge::Bottom => Dir::Down,
            Edge::Left => Dir::Left,
            Edge::Right => Dir::Right,
        }
    }

    /// The edge bounded by an outward heading.
    const fn from_outward(dir: Dir) -> Edge {
        match dir {
            Dir::Up => Edge::Top,
            Dir::Down => Edge::Bottom,
            Dir::Left => Edge::Left,
            Dir::Right => Edge::Right,
        }
    }
}

/// A quarter-turn rotation applied to headings/positions when crossing an edge.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Rotation {
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    /// The identity rotation.
    pub const IDENTITY: Rotation = Rotation::R0;

    /// Quarter-turn count (0..=3), counter-clockwise.
    const fn turns(self) -> u8 {
        match self {
            Rotation::R0 => 0,
            Rotation::R90 => 1,
            Rotation::R180 => 2,
            Rotation::R270 => 3,
        }
    }

    const fn from_turns(t: u8) -> Rotation {
        match t & 3 {
            0 => Rotation::R0,
            1 => Rotation::R90,
            2 => Rotation::R180,
            _ => Rotation::R270,
        }
    }

    /// Compose two rotations (apply `self` then `other`).
    #[must_use]
    pub const fn compose(self, other: Rotation) -> Rotation {
        Rotation::from_turns(self.turns() + other.turns())
    }

    /// Apply this rotation to a heading (counter-clockwise; see module docs).
    #[must_use]
    pub const fn apply(self, dir: Dir) -> Dir {
        // One CCW quarter-turn with x→right, y→down:
        // Right→Up→Left→Down→Right.
        const fn ccw(d: Dir) -> Dir {
            match d {
                Dir::Right => Dir::Up,
                Dir::Up => Dir::Left,
                Dir::Left => Dir::Down,
                Dir::Down => Dir::Right,
            }
        }
        let mut d = dir;
        let mut n = self.turns();
        while n > 0 {
            d = ccw(d);
            n -= 1;
        }
        d
    }
}

/// A surface pixel: a face plus checked coordinates, each `0..=63`.
///
/// Coordinates are private and validated at construction, so every `FacePos` is
/// always valid and the topology functions are total (no panicking range checks
/// downstream).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct FacePos {
    face: Face,
    x: u8,
    y: u8,
}

impl FacePos {
    /// Construct a face position. Returns `None` if `x > 63` or `y > 63`.
    #[must_use]
    pub const fn new(face: Face, x: u8, y: u8) -> Option<FacePos> {
        if x > MAX_INDEX || y > MAX_INDEX {
            None
        } else {
            Some(FacePos { face, x, y })
        }
    }

    /// The face this position lies on.
    #[must_use]
    pub const fn face(self) -> Face {
        self.face
    }

    /// Local x coordinate, `0..=63`.
    #[must_use]
    pub const fn x(self) -> u8 {
        self.x
    }

    /// Local y coordinate, `0..=63`.
    #[must_use]
    pub const fn y(self) -> u8 {
        self.y
    }
}

/// Step one pixel in `dir`. Walking off an edge continues on the adjacent face
/// with position **and** heading correctly rotated.
#[must_use]
pub fn step(pos: FacePos, dir: Dir) -> (FacePos, Dir) {
    let x = i32::from(pos.x);
    let y = i32::from(pos.y);
    let (nx, ny) = match dir {
        Dir::Right => (x + 1, y),
        Dir::Left => (x - 1, y),
        Dir::Down => (x, y + 1),
        Dir::Up => (x, y - 1),
    };
    let max = i32::from(MAX_INDEX);
    if (0..=max).contains(&nx) && (0..=max).contains(&ny) {
        // Interior move: same face, same heading.
        let (ix, iy) = (
            u8::try_from(nx).expect("interior coord fits u8"),
            u8::try_from(ny).expect("interior coord fits u8"),
        );
        let np = FacePos::new(pos.face, ix, iy).expect("interior coords are valid");
        return (np, dir);
    }

    // We left the face across the edge bounded by `dir`.
    let edge = Edge::from_outward(dir);
    let (g, arrive_edge, rot) = neighbor(pos.face, edge);

    // Map the on-edge coordinate (the one parallel to the edge) onto the new face.
    // The crossing rotation `rot` maps source-face local frame to the destination
    // frame, so apply it to the position offset relative to the face centre and to
    // the heading.
    let new_dir = rot.apply(dir);

    // The parallel coordinate along the edge, expressed as a centred offset, is
    // carried across and rotated. Recompute the destination pixel from the arrival
    // edge and the rotated parallel coordinate.
    //
    // Centre-relative offset on the source face of the pixel we stepped *from*.
    let (cx, cy) = (
        f32::from(pos.x) - CENTER_OFFSET,
        f32::from(pos.y) - CENTER_OFFSET,
    );
    // Rotate the offset by the same CCW rotation as the heading.
    let (rx, ry) = rotate_offset(rot, cx, cy);
    // On the destination face, place the pixel just inside the arrival edge,
    // preserving the rotated parallel coordinate.
    let (dx, dy) = place_on_edge(arrive_edge, rx, ry);
    let np = FacePos::new(g, dx, dy).expect("edge crossing yields valid coords");
    (np, new_dir)
}

/// Rotate a centre-relative pixel offset `(x, y)` by `rot` (CCW, matching
/// [`Rotation::apply`]) and return the rounded integer offsets.
fn rotate_offset(rot: Rotation, x: f32, y: f32) -> (f32, f32) {
    // CCW quarter-turn in screen coords (x right, y down): (x,y) -> (y, -x).
    let mut rx = x;
    let mut ry = y;
    for _ in 0..rot.turns() {
        let (px, py) = (rx, ry);
        rx = py;
        ry = -px;
    }
    (rx, ry)
}

/// Given the arrival edge on the destination face and a rotated centre-relative
/// offset, return the pixel `(x, y)` just inside that edge.
fn place_on_edge(edge: Edge, off_x: f32, off_y: f32) -> (u8, u8) {
    let to_idx = |v: f32| -> u8 { round_clamp_index(v + CENTER_OFFSET) };
    match edge {
        // Arriving across the top edge: y = 0, keep parallel x.
        Edge::Top => (to_idx(off_x), 0),
        // Arriving across the bottom edge: y = 63.
        Edge::Bottom => (to_idx(off_x), MAX_INDEX),
        // Arriving across the left edge: x = 0, keep parallel y.
        Edge::Left => (0, to_idx(off_y)),
        // Arriving across the right edge: x = 63.
        Edge::Right => (MAX_INDEX, to_idx(off_y)),
    }
}

/// Convert an integral float in `0.0..=MAX_INDEX` to a `u8` pixel index.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "value is rounded and bounds-checked to 0..=63 before the cast"
)]
fn index_from_f32(r: f32) -> u8 {
    debug_assert!((0.0..=f32::from(MAX_INDEX)).contains(&r) && r.fract() == 0.0);
    r as u8
}

/// Round a float coordinate to the nearest integer pixel index, or `None` if the
/// value lies outside the face extent `0..=MAX_INDEX`.
fn round_index(v: f32) -> Option<u8> {
    let r = v.round();
    if (0.0..=f32::from(MAX_INDEX)).contains(&r) {
        Some(index_from_f32(r))
    } else {
        None
    }
}

/// Like [`round_index`] but clamps out-of-range values onto the nearest edge.
fn round_clamp_index(v: f32) -> u8 {
    index_from_f32(v.round().clamp(0.0, f32::from(MAX_INDEX)))
}

/// The neighbouring face across `edge`, the edge it arrives on, and the rotation
/// applied when crossing.
#[must_use]
pub fn neighbor(face: Face, edge: Edge) -> (Face, Edge, Rotation) {
    // Derive the adjacency from the world frames so it is correct by construction
    // and reciprocal. Leaving `face` across `edge` means heading in the outward
    // world direction `w`; the destination face is the one whose outward normal is
    // `w`. On the destination, the arrival edge is the one whose outward heading is
    // `-w` (you enter heading into the face), and the rotation is the CCW
    // quarter-turn that maps the source frame onto the destination frame.
    let out_dir = edge.outward();
    let w = out_dir.world(face); // world direction we travel while crossing
    let (_, _, src_n) = face.frame();

    // Destination face: outward normal equals the travel direction `w` (we step
    // around the cube edge onto the face that fronts that direction).
    let g = face_with_normal(w);

    // After crossing, travel continues along the destination surface, turning away
    // from the source plane: the new heading's world direction is `-src_n` (into
    // the destination, away from the shared edge).
    let new_world = -src_n;
    let new_local = world_dir_in_face(g, new_world);
    // We enter through the edge facing back toward the source, i.e. opposite the
    // inward heading.
    let arrive_edge = Edge::from_outward(new_local.opposite());

    // Rotation: number of CCW quarter-turns mapping the source heading `out_dir`
    // (local on `face`) to the new local heading on `g`.
    let rot = rotation_between(out_dir, new_local);
    (g, arrive_edge, rot)
}

/// The face whose outward normal is the given (axis-aligned, unit) world vector.
fn face_with_normal(n: Vec3) -> Face {
    Face::ALL
        .into_iter()
        .find(|f| {
            let (_, _, fn_) = f.frame();
            fn_.dot(n) > 0.5
        })
        .expect("axis-aligned normal matches a face")
}

/// Express an axis-aligned world heading as a local [`Dir`] on `face`.
fn world_dir_in_face(face: Face, w: Vec3) -> Dir {
    let (r, d, _) = face.frame();
    if r.dot(w) > 0.5 {
        Dir::Right
    } else if r.dot(w) < -0.5 {
        Dir::Left
    } else if d.dot(w) > 0.5 {
        Dir::Down
    } else {
        Dir::Up
    }
}

/// The CCW rotation that maps heading `from` onto heading `to`.
pub(crate) fn rotation_between(from: Dir, to: Dir) -> Rotation {
    for t in 0u8..4 {
        if Rotation::from_turns(t).apply(from) == to {
            return Rotation::from_turns(t);
        }
    }
    Rotation::R0
}

/// Map a face position to its pixel in the 384×64 strip.
#[must_use]
pub fn to_strip(pos: FacePos) -> Point {
    Point::new(pos.face.strip_band() * 64 + i32::from(pos.x), i32::from(pos.y))
}

/// Map a face position to a point on the cube surface in ℝ³.
#[must_use]
pub fn to_world(pos: FacePos) -> Vec3 {
    let (right, down, outward) = pos.face.frame();
    let u = f32::from(pos.x) - CENTER_OFFSET;
    let v = f32::from(pos.y) - CENTER_OFFSET;
    outward * HALF + right * u + down * v
}

/// Project a world point onto the cube surface, returning the nearest face and
/// **fractional** local coordinates in `0.0..=63.0` — the inverse of
/// [`to_world`] extended to non-integer positions.
///
/// The face is the one whose plane the point is nearest (the dominant axis of
/// `p`); the in-plane coordinates are recovered by projecting onto that face's
/// `right`/`down` axes and undoing the centre offset. Returns `None` if `p` is
/// not on (or near) the surface shell.
///
/// This is the geometric primitive behind both [`from_world`] (which rounds the
/// result to a pixel centre) and the anti-aliased surface splat.
#[must_use]
pub fn project_to_surface(p: Vec3) -> Option<(Face, f32, f32)> {
    // Tolerance for "near the shell". Looser than [`is_on_surface`] so points
    // straddling an edge — whose dominant coordinate dips slightly below `HALF`
    // (e.g. the midpoint between two adjacent-face pixels) — still project. The
    // in-plane bounds are checked by the caller (rounding / bilinear taps),
    // which clamp or edge-walk fractional coordinates back onto the surface.
    const SHELL_TOL: f32 = 1.0;
    let coords = [p.x, p.y, p.z];
    let max_abs = coords.iter().fold(0.0f32, |m, c| m.max(c.abs()));
    // The dominant coordinate must reach (close to) a face plane, and the point
    // must lie within the cube extent on every axis.
    if (max_abs - HALF).abs() > SHELL_TOL || coords.iter().any(|c| c.abs() > HALF + SHELL_TOL) {
        return None;
    }
    // Pick the face whose plane the point is closest to: the dominant axis and
    // sign select the outward normal.
    let face = face_with_normal(dominant_axis(p));
    let (right, down, _) = face.frame();
    // In-plane coordinates via projection onto the face's right/down axes.
    let fx = right.dot(p) + CENTER_OFFSET;
    let fy = down.dot(p) + CENTER_OFFSET;
    Some((face, fx, fy))
}

/// Project a world point onto the nearest surface pixel, or `None` if it is not
/// on (or near) the cube surface.
#[must_use]
pub fn from_world(p: Vec3) -> Option<FacePos> {
    let (face, fx, fy) = project_to_surface(p)?;
    let xi = round_index(fx)?;
    let yi = round_index(fy)?;
    FacePos::new(face, xi, yi)
}

/// The unit world vector along the dominant axis of `p` (largest `|component|`).
fn dominant_axis(p: Vec3) -> Vec3 {
    let a = [p.x.abs(), p.y.abs(), p.z.abs()];
    if a[0] >= a[1] && a[0] >= a[2] {
        Vec3::new(p.x.signum(), 0.0, 0.0)
    } else if a[1] >= a[2] {
        Vec3::new(0.0, p.y.signum(), 0.0)
    } else {
        Vec3::new(0.0, 0.0, p.z.signum())
    }
}

/// Whether a world point lies on the cube surface.
///
/// A point is on the shell when its dominant coordinate sits on a face plane
/// (`|coord| ≈ HALF`) and the two in-plane coordinates lie within the face
/// extent (`|coord| ≤ HALF`), within a small epsilon.
#[must_use]
pub fn is_on_surface(p: Vec3) -> bool {
    const EPS: f32 = 1e-3;
    let coords = [p.x, p.y, p.z];
    let max_abs = coords.iter().fold(0.0f32, |m, c| m.max(c.abs()));
    // The dominant coordinate must reach a face plane.
    if (max_abs - HALF).abs() > EPS {
        return false;
    }
    // All coordinates must lie within the cube extent.
    coords.iter().all(|c| c.abs() <= HALF + EPS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_have_inward_normal_cross_rd() {
        // libcube: cross(right, down) is the INWARD normal, i.e. -outward.
        for face in Face::ALL {
            let (right, down, outward) = face.frame();
            let cross = right.cross(down);
            assert!(
                (cross + outward).length() < 1e-5,
                "face {face:?}: cross(r,d) != -n"
            );
        }
    }

    #[test]
    fn project_to_surface_recovers_fractional_coords() {
        // The fractional projection of a pixel centre's world point recovers the
        // exact integer face coordinates (within epsilon) on the right face.
        for face in Face::ALL {
            for &(x, y) in &[(0u8, 0u8), (31, 31), (63, 63), (12, 49)] {
                let pos = FacePos::new(face, x, y).unwrap();
                let (f, fx, fy) = project_to_surface(to_world(pos)).expect("on surface");
                assert_eq!(f, face, "face mismatch for {face:?} ({x},{y})");
                assert!((fx - f32::from(x)).abs() < 1e-3, "fx {fx} != {x}");
                assert!((fy - f32::from(y)).abs() < 1e-3, "fy {fy} != {y}");
            }
        }
    }

    #[test]
    fn rotate_offset_matches_apply() {
        // A unit offset rotated should track the heading rotation direction.
        // Right heading offset (+x) under R90 -> Up (-y).
        let (off_x, off_y) = rotate_offset(Rotation::R90, 1.0, 0.0);
        assert!(off_x.abs() < 1e-5 && (off_y + 1.0).abs() < 1e-5);
    }
}
