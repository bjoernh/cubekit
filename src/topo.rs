//! Cube topology — the game/geometry layer (cubekit-spec §6.2).
//!
//! The cube has six 64×64 faces. This module owns, in one place, the geometry every
//! Cube 1.x game hand-rolled: checked face coordinates, edge-walking that rotates
//! position *and* heading across edges, the face↔strip mapping, and the face↔world
//! projection that links the 2D game layer to the 3D animation layer and the IMU.
//!
//! Conventions (ported from libcube):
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
use glam::{Vec2, Vec3};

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

impl From<crate::input::Dir> for Dir {
    /// Convert an input/dpad direction to a surface heading (cubekit#10).
    ///
    /// The [`crate::input::Dir`] and [`topo::Dir`](Dir) enums share the same
    /// cardinal variants; this is the match every app re-derived in its steer
    /// logic (snake `steer()`, Tron3D `input.rs`, Pongcube `input_map.rs`).
    fn from(dir: crate::input::Dir) -> Dir {
        match dir {
            crate::input::Dir::Up => Dir::Up,
            crate::input::Dir::Down => Dir::Down,
            crate::input::Dir::Left => Dir::Left,
            crate::input::Dir::Right => Dir::Right,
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

/// The geometric edge length of a face in continuous units — the float mirror of
/// [`FACE_SIZE`] used by [`step_continuous`]'s coordinate frame (cubekit#10).
pub const FACE_SIZE_F: f32 = FACE_SIZE as f32;

/// The geometric centre of a face in [`step_continuous`]'s continuous frame
/// (`FACE_SIZE_F / 2.0`) — the pivot of the portal rotations (cubekit#10).
///
/// It is the bridge to this module's pixel convention: a continuous coordinate
/// `c` maps to pixel index `c - 0.5` (pixel centre `i` ↔ `c = i + 0.5`), so the
/// centre-relative offset `c - FACE_CENTER_F` equals [`to_world`]'s `i - 31.5`
/// ([`CENTER_OFFSET`]). That is why a portal built around `FACE_CENTER_F = 32.0`
/// reproduces integer [`step`] exactly at the half-pixel sample points.
pub const FACE_CENTER_F: f32 = FACE_SIZE_F / 2.0;

/// Carry a **continuous** (sub-pixel) position and velocity across a face portal —
/// the float generalization of the integer [`step`] (cubekit#10).
///
/// This is the continuous surface primitive every float-physics app (Pongcube,
/// Tron3D's smoothed trail, a bouncing-ball demo) hand-rolled: given a ball at
/// face-local position `pos` with velocity `vel`, resolve what happens when `pos`
/// reaches a face edge. When `pos` sits **on or beyond** an edge (a component at
/// or past `0.0` / [`FACE_SIZE_F`]) with `vel` pointing outward, the ball teleports
/// across the cube-net portal onto the neighbouring face, landing exactly on the
/// arrival edge with both its centre-relative position offset **and** its velocity
/// rotated by the same CCW quarter-turn as [`neighbor`]. When `pos` is strictly
/// interior it is returned unchanged (there is nothing to cross). A `pos` sitting
/// on a **corner** (two edges at once) resolves to a single adjacent face — never
/// the three-face singularity — chosen by proximity, then by the dominant velocity
/// component on an exact diagonal.
///
/// # Coordinate frame (the contract)
///
/// `pos`/`vel` are `glam::Vec2` in the **continuous face-local frame**: `x → right`,
/// `y → down`, both in `[0.0, FACE_SIZE_F]` with the face centre at
/// [`FACE_CENTER_F`] (`32.0`). This is the half-pixel-shifted image of the pixel
/// frame used by [`to_world`] / [`to_strip`] / [`project_to_surface`]: pixel centre
/// `i` (`0..=63`) is continuous coordinate `i + 0.5`, so the geometric edges live at
/// `0.0` and `FACE_SIZE_F` (pixel `-0.5` and `63.5`). The bridge identity
/// `c - FACE_CENTER_F == i - `[`CENTER_OFFSET`] is what makes `step_continuous`
/// agree with [`step`] at every pixel-centre crossing (see the parity test).
///
/// The velocity is rotated but never scaled, so `vel.length()` is preserved across
/// every portal — a moving point keeps its speed as it walks around the cube.
#[must_use]
pub fn step_continuous(face: Face, pos: Vec2, vel: Vec2) -> (Face, Vec2, Vec2) {
    // Strictly interior: no edge to cross, so the ball is returned untouched.
    if !on_any_edge(pos) {
        return (face, pos, vel);
    }
    // A ball a hair from a corner is committed to one edge first, so the crossing
    // resolves to a single adjacent face rather than the three-face singularity.
    let pos = nudge_off_corner_continuous(pos, vel);
    let edge = leaving_edge_continuous(pos, vel);

    // Every cube edge is a portal (raw topology has no walls/goals): the
    // destination, arrival edge, and rotation come straight from the cube net, so
    // `step_continuous` cannot disagree with the integer [`step`]/[`neighbor`].
    let (dest, arrive_edge, rot) = neighbor(face, edge);

    // Rotate the centre-relative position offset AND the velocity by the same CCW
    // quarter-turn (shared with integer `step` via `rotate_offset`), then land the
    // ball exactly on the arrival edge — the perpendicular offset is dropped.
    let (rx, ry) = rotate_offset(rot, pos.x - FACE_CENTER_F, pos.y - FACE_CENTER_F);
    let (vx, vy) = rotate_offset(rot, vel.x, vel.y);
    let out_pos = place_on_edge_continuous(arrive_edge, rx, ry);
    (dest, out_pos, Vec2::new(vx, vy))
}

/// Tolerance for deciding a continuous position sits *on* an edge (crossings
/// arrive exactly on an integer bound, so this only absorbs rounding).
const EDGE_EPS_F: f32 = 1e-3;

/// How close (continuous units) to *both* face extremes a position must be to
/// count as sitting on a corner. In `(0.3, 0.5)` so a ball a hair (`< 0.4`) from a
/// corner is nudged, while a pixel-centred crossing a half-pixel (`0.5`) in from a
/// corner is left untouched (mirrors Pongcube geom `CORNER_EPS`).
const CORNER_EPS_F: f32 = 0.4;

/// Below this gap between the two axis distances a corner is treated as an exact
/// diagonal hit, and the kept edge is chosen by the dominant velocity component.
const CORNER_TIE_EPS_F: f32 = 1e-3;

/// How far into the interior the non-kept coordinate is pulled when nudging off a
/// corner (exceeds the `0.2` the parity contract checks, below [`CORNER_EPS_F`]'s
/// complement so the kept edge is unambiguous).
const CORNER_MARGIN_F: f32 = 0.5;

/// Whether `pos` lies on (or just past) any of the four face edges.
fn on_any_edge(pos: Vec2) -> bool {
    pos.x <= EDGE_EPS_F
        || pos.x >= FACE_SIZE_F - EDGE_EPS_F
        || pos.y <= EDGE_EPS_F
        || pos.y >= FACE_SIZE_F - EDGE_EPS_F
}

/// The edge a ball sitting on a boundary is leaving: among the edges its position
/// lies on, the one its velocity crosses most strongly outward (Pongcube geom
/// `leaving_edge`, generalized to raw topology).
fn leaving_edge_continuous(pos: Vec2, vel: Vec2) -> Edge {
    let candidates = [
        (Edge::Right, pos.x >= FACE_SIZE_F - EDGE_EPS_F, vel.x),
        (Edge::Left, pos.x <= EDGE_EPS_F, -vel.x),
        (Edge::Bottom, pos.y >= FACE_SIZE_F - EDGE_EPS_F, vel.y),
        (Edge::Top, pos.y <= EDGE_EPS_F, -vel.y),
    ];
    let mut chosen = Edge::Top;
    let mut best = f32::NEG_INFINITY;
    for (edge, on_edge, outward) in candidates {
        if on_edge && outward > best {
            best = outward;
            chosen = edge;
        }
    }
    chosen
}

/// Nudge a ball arriving within [`CORNER_EPS_F`] of a corner to the nearer edge, so
/// a crossing resolves to a single edge rather than the singular meeting point of
/// three faces. On an exact diagonal the dominant velocity component decides. A
/// ball not near a corner is returned unchanged (Pongcube geom `nudge_off_corner`).
#[allow(
    clippy::similar_names,
    reason = "near_x0/x1/y0/y1 are the four corner-proximity flags; the axis+extreme naming is the clearest, and matches the ported Pongcube source"
)]
fn nudge_off_corner_continuous(pos: Vec2, vel: Vec2) -> Vec2 {
    let near_x0 = pos.x <= CORNER_EPS_F;
    let near_x1 = pos.x >= FACE_SIZE_F - CORNER_EPS_F;
    let near_y0 = pos.y <= CORNER_EPS_F;
    let near_y1 = pos.y >= FACE_SIZE_F - CORNER_EPS_F;
    if !((near_x0 || near_x1) && (near_y0 || near_y1)) {
        return pos;
    }
    // Distance to the nearer extreme on each axis; keep the more-committed edge.
    let dx = pos.x.min(FACE_SIZE_F - pos.x);
    let dy = pos.y.min(FACE_SIZE_F - pos.y);
    let keep_x = if (dx - dy).abs() < CORNER_TIE_EPS_F {
        vel.x.abs() >= vel.y.abs()
    } else {
        dx < dy
    };
    let mut p = pos;
    if keep_x {
        p.x = if near_x1 { FACE_SIZE_F } else { 0.0 };
        p.y = if near_y1 {
            FACE_SIZE_F - CORNER_MARGIN_F
        } else {
            CORNER_MARGIN_F
        };
    } else {
        p.y = if near_y1 { FACE_SIZE_F } else { 0.0 };
        p.x = if near_x1 {
            FACE_SIZE_F - CORNER_MARGIN_F
        } else {
            CORNER_MARGIN_F
        };
    }
    p
}

/// Rotate a centre-relative offset `(x, y)` by `rot` (CCW, matching
/// [`Rotation::apply`]).
///
/// The shared rotation kernel of both edge-crossers: integer [`step`] feeds it a
/// pixel offset and rounds the result via [`place_on_edge`], while
/// [`step_continuous`] keeps the returned floats sub-pixel. It never rounds or
/// scales, so it composes with either caller's placement step.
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

/// The continuous mirror of [`place_on_edge`]: given the arrival edge and a rotated
/// centre-relative offset, return the sub-pixel [`Vec2`] sitting exactly on that
/// edge. The perpendicular offset is dropped so the ball lands precisely on the
/// seam (`0.0` / [`FACE_SIZE_F`]); the parallel offset is re-centred by
/// [`FACE_CENTER_F`]. Used by [`step_continuous`].
fn place_on_edge_continuous(edge: Edge, off_x: f32, off_y: f32) -> Vec2 {
    match edge {
        // Arriving across the top edge: y = 0, keep the parallel x.
        Edge::Top => Vec2::new(off_x + FACE_CENTER_F, 0.0),
        // Arriving across the bottom edge: y = FACE_SIZE_F.
        Edge::Bottom => Vec2::new(off_x + FACE_CENTER_F, FACE_SIZE_F),
        // Arriving across the left edge: x = 0, keep the parallel y.
        Edge::Left => Vec2::new(0.0, off_y + FACE_CENTER_F),
        // Arriving across the right edge: x = FACE_SIZE_F.
        Edge::Right => Vec2::new(FACE_SIZE_F, off_y + FACE_CENTER_F),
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
    Point::new(
        pos.face.strip_band() * 64 + i32::from(pos.x),
        i32::from(pos.y),
    )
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

/// A dense per-pixel grid over all six faces — one `T` per surface cell
/// (`6 * 64 * 64 = 24576`), keyed by [`FacePos`] (cubekit#10).
///
/// The flat index is `face * 4096 + y * 64 + x` (face-major, then row-major) —
/// the exact layout Tron3D's `sim::grid` hand-rolled for its occupancy grid.
/// This container owns only the storage and the index math; app-specific policy
/// (Tron3D's `is_blocked`, pillar stamping) stays **out** — layer it in the app.
///
/// `T` is stored inline, so pick a `Copy` cell type (an enum, a small id, a
/// colour). Construct with an explicit [`new`](FaceGrid::new) fill, or via
/// [`Default`] when `T: Default`.
pub struct FaceGrid<T> {
    cells: Box<[T]>,
}

impl<T> FaceGrid<T> {
    /// Cells in one face's contiguous block (`64 * 64 = 4096`) — the stride
    /// between successive faces in the flat backing store, and the `face` term's
    /// multiplier in [`idx`](FaceGrid::idx).
    const CELLS_PER_FACE: usize = 64 * 64;

    /// Total surface cells: six 64×64 faces (`6 * 4096 = 24576`).
    pub const CELLS: usize = 6 * Self::CELLS_PER_FACE;

    /// The flat index of `pos`: `face * 4096 + y * 64 + x` (face-major, then
    /// row-major).
    #[must_use]
    pub fn idx(pos: FacePos) -> usize {
        usize::from(pos.face().index()) * Self::CELLS_PER_FACE
            + usize::from(pos.y()) * usize::from(FACE_SIZE)
            + usize::from(pos.x())
    }

    /// A new grid with every cell set to `fill`.
    #[must_use]
    pub fn new(fill: T) -> FaceGrid<T>
    where
        T: Copy,
    {
        FaceGrid {
            cells: vec![fill; Self::CELLS].into_boxed_slice(),
        }
    }

    /// The value at `pos`.
    #[must_use]
    pub fn get(&self, pos: FacePos) -> T
    where
        T: Copy,
    {
        self.cells[Self::idx(pos)]
    }

    /// A mutable reference to the cell at `pos`.
    pub fn get_mut(&mut self, pos: FacePos) -> &mut T {
        &mut self.cells[Self::idx(pos)]
    }

    /// Set the cell at `pos` to `val`.
    pub fn set(&mut self, pos: FacePos, val: T) {
        self.cells[Self::idx(pos)] = val;
    }

    /// Overwrite every cell with `val`.
    pub fn fill(&mut self, val: T)
    where
        T: Copy,
    {
        self.cells.iter_mut().for_each(|c| *c = val);
    }

    /// Iterate every cell as `(FacePos, value)` in flat-index order.
    pub fn iter(&self) -> impl Iterator<Item = (FacePos, T)> + '_
    where
        T: Copy,
    {
        // Face::ALL is in canonical index order, so face-major then row-major
        // iteration walks the flat index `face * 4096 + y * 64 + x` in order.
        Face::ALL.into_iter().flat_map(move |face| {
            (0..FACE_SIZE).flat_map(move |y| {
                (0..FACE_SIZE).map(move |x| {
                    let pos = FacePos::new(face, x, y).expect("0..=63 is valid");
                    (pos, self.get(pos))
                })
            })
        })
    }
}

impl<T: Copy + Default> Default for FaceGrid<T> {
    fn default() -> Self {
        FaceGrid::new(T::default())
    }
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
    fn from_input_dir_maps_cardinals() {
        use crate::input::Dir as InputDir;
        assert_eq!(Dir::from(InputDir::Up), Dir::Up);
        assert_eq!(Dir::from(InputDir::Down), Dir::Down);
        assert_eq!(Dir::from(InputDir::Left), Dir::Left);
        assert_eq!(Dir::from(InputDir::Right), Dir::Right);
        // Also reachable via `.into()`.
        let d: Dir = InputDir::Right.into();
        assert_eq!(d, Dir::Right);
    }

    #[test]
    fn rotate_offset_matches_apply() {
        // A unit offset rotated should track the heading rotation direction.
        // Right heading offset (+x) under R90 -> Up (-y).
        let (off_x, off_y) = rotate_offset(Rotation::R90, 1.0, 0.0);
        assert!(off_x.abs() < 1e-5 && (off_y + 1.0).abs() < 1e-5);
    }
}

#[cfg(test)]
mod facegrid_tests {
    use super::*;

    fn fp(face: Face, x: u8, y: u8) -> FacePos {
        FacePos::new(face, x, y).expect("in range")
    }

    #[test]
    fn idx_matches_the_tron3d_formula() {
        // The grid covers the whole surface: six 64×64 faces.
        assert_eq!(FaceGrid::<u8>::CELLS, 6 * 64 * 64);
        assert_eq!(FaceGrid::<u8>::CELLS, 24_576);
        // face * 4096 + y * 64 + x, with face = canonical index.
        assert_eq!(FaceGrid::<u8>::idx(fp(Face::Front, 0, 0)), 0);
        assert_eq!(
            FaceGrid::<u8>::idx(fp(Face::Top, 3, 5)),
            4 * 4096 + 5 * 64 + 3
        );
        // The last cell is Bottom (index 5) at (63, 63).
        assert_eq!(
            FaceGrid::<u8>::idx(fp(Face::Bottom, 63, 63)),
            FaceGrid::<u8>::CELLS - 1
        );
        // Distinct positions get distinct indices, and index() drives the face term.
        for face in Face::ALL {
            assert_eq!(
                FaceGrid::<u8>::idx(fp(face, 0, 0)),
                usize::from(face.index()) * 4096
            );
        }
    }

    #[test]
    fn new_fills_every_cell() {
        let g = FaceGrid::new(7u8);
        for face in Face::ALL {
            for &(x, y) in &[(0u8, 0u8), (31, 31), (63, 63), (12, 49)] {
                assert_eq!(g.get(fp(face, x, y)), 7, "{face:?} ({x},{y})");
            }
        }
    }

    #[test]
    fn set_get_roundtrip_leaves_neighbours_alone() {
        let mut g = FaceGrid::new(0u8);
        let a = fp(Face::Right, 10, 20);
        let b = fp(Face::Back, 63, 0);
        g.set(a, 5);
        g.set(b, 9);
        assert_eq!(g.get(a), 5);
        assert_eq!(g.get(b), 9);
        assert_eq!(g.get(fp(Face::Right, 11, 20)), 0, "neighbour clobbered");
        assert_eq!(g.get(fp(Face::Right, 10, 21)), 0, "neighbour clobbered");
    }

    #[test]
    fn get_mut_mutates_in_place() {
        let mut g = FaceGrid::new(1u8);
        let a = fp(Face::Left, 4, 4);
        *g.get_mut(a) = 42;
        assert_eq!(g.get(a), 42);
    }

    #[test]
    fn fill_overwrites_all_cells() {
        let mut g = FaceGrid::new(0u8);
        g.set(fp(Face::Top, 1, 1), 3);
        g.fill(9);
        for (_, v) in g.iter() {
            assert_eq!(v, 9);
        }
    }

    #[test]
    fn iter_visits_every_cell_once_in_index_order() {
        let g = FaceGrid::new(0u32);
        let mut count = 0usize;
        for (i, (pos, _)) in g.iter().enumerate() {
            assert_eq!(
                FaceGrid::<u32>::idx(pos),
                i,
                "iter out of flat-index order at {i}"
            );
            count += 1;
        }
        assert_eq!(count, FaceGrid::<u32>::CELLS);
    }

    #[test]
    fn iter_yields_the_stored_value_for_each_position() {
        let mut g = FaceGrid::new(0u16);
        let p = fp(Face::Left, 1, 2);
        g.set(p, 777);
        let found = g.iter().find(|(q, _)| *q == p).map(|(_, v)| v);
        assert_eq!(found, Some(777));
        for (q, v) in g.iter() {
            assert_eq!(v, g.get(q));
        }
    }

    #[test]
    fn default_fills_with_t_default() {
        let g: FaceGrid<u8> = FaceGrid::default();
        assert_eq!(g.get(fp(Face::Top, 5, 5)), 0);

        #[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
        enum Cell {
            #[default]
            Empty,
            #[allow(dead_code, reason = "exercises a non-default variant of the enum")]
            Full,
        }
        let g2: FaceGrid<Cell> = FaceGrid::default();
        assert_eq!(g2.get(fp(Face::Back, 0, 0)), Cell::Empty);
    }
}

/// Red-wave parity contract for [`step_continuous`] (cubekit#10).
///
/// These are the Pongcube `geom` portal tests (`geom_tests.rs`) lifted onto raw
/// cube topology — no court / walls / goals, since every cube edge is a portal.
/// They pin, before any implementation exists:
/// 1. **orientation parity with the integer [`step`]** — the continuous crossing
///    must route to the same face, the same parallel coordinate (+0.5), and the
///    same rotated heading as the pixel ground truth, on every face and edge;
/// 2. **portal round-trip identity** — cross, reverse velocity, cross back returns
///    to the start with the velocity reversed;
/// 3. **speed preservation** across every portal (rotation never scales);
/// 4. **interior stability** — a strictly interior position is returned unchanged;
/// 5. **corner resolution** — a position on a cube corner resolves to a single
///    adjacent face, in bounds, at constant speed (never a three-face singularity);
/// 6. a **never-escapes** property over many seeded free-surface trajectories.
#[cfg(test)]
mod step_continuous_tests {
    use super::*;

    // Continuous-frame constants (mirror of the topo pixel frame, half-shifted).
    const FSIZE: f32 = 64.0;
    // 90°-multiple rotations are exact in f32; only trig seeding adds ~1e-7 slack.
    const EPS: f32 = 1e-3;
    const SPEED_EPS: f32 = 1e-3;

    // ── small helpers ────────────────────────────────────────────────────────

    fn speed(v: Vec2) -> f32 {
        (v.x * v.x + v.y * v.y).sqrt()
    }

    fn assert_in_bounds(pos: Vec2) {
        assert!(
            (-EPS..=FSIZE + EPS).contains(&pos.x) && (-EPS..=FSIZE + EPS).contains(&pos.y),
            "out of bounds: {pos:?}"
        );
    }

    /// The outward heading that leaves a face across `edge`.
    fn outward_dir(edge: Edge) -> Dir {
        match edge {
            Edge::Top => Dir::Up,
            Edge::Bottom => Dir::Down,
            Edge::Left => Dir::Left,
            Edge::Right => Dir::Right,
        }
    }

    /// A ball positioned exactly on `edge` at parallel coordinate `t`, with
    /// velocity = `perp` outward across the edge plus `tang` along it. The mirror
    /// of Pongcube's `court_on_edge`, generalized to any face/edge.
    fn on_edge(edge: Edge, t: f32, perp: f32, tang: f32) -> (Vec2, Vec2) {
        match edge {
            Edge::Right => (Vec2::new(FSIZE, t), Vec2::new(perp, tang)),
            Edge::Left => (Vec2::new(0.0, t), Vec2::new(-perp, tang)),
            Edge::Bottom => (Vec2::new(t, FSIZE), Vec2::new(tang, perp)),
            Edge::Top => (Vec2::new(t, 0.0), Vec2::new(tang, -perp)),
        }
    }

    /// The pixel sitting just inside `edge` at parallel pixel `p` — the integer
    /// ground-truth input for [`step`].
    fn edge_pixel(face: Face, edge: Edge, p: u8) -> FacePos {
        let fp = match edge {
            Edge::Right => FacePos::new(face, MAX_INDEX, p),
            Edge::Left => FacePos::new(face, 0, p),
            Edge::Bottom => FacePos::new(face, p, MAX_INDEX),
            Edge::Top => FacePos::new(face, p, 0),
        };
        fp.expect("valid edge pixel")
    }

    /// Rotate a velocity by `rot`, matching the CCW convention (one quarter turn
    /// maps `(x, y) -> (y, -x)` in screen space, x→right, y→down).
    fn rot_vel(rot: Rotation, v: Vec2) -> Vec2 {
        let turns = match rot {
            Rotation::R0 => 0,
            Rotation::R90 => 1,
            Rotation::R180 => 2,
            Rotation::R270 => 3,
        };
        let (mut x, mut y) = (v.x, v.y);
        for _ in 0..turns {
            let (px, py) = (x, y);
            x = py;
            y = -px;
        }
        Vec2::new(x, y)
    }

    /// The dominant heading of a velocity (its largest component).
    fn dominant_dir(v: Vec2) -> Dir {
        if v.x.abs() >= v.y.abs() {
            if v.x >= 0.0 { Dir::Right } else { Dir::Left }
        } else if v.y >= 0.0 {
            Dir::Down
        } else {
            Dir::Up
        }
    }

    /// A tiny deterministic SplitMix64 — seeded, no wall-clock, no real randomness.
    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
        }
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn below(&mut self, n: u32) -> u32 {
            (self.next_u64() % u64::from(n)) as u32
        }
        fn unit(&mut self) -> f32 {
            (self.next_u64() >> 40) as f32 / 16_777_216.0
        }
        fn range(&mut self, a: f32, b: f32) -> f32 {
            a + (b - a) * self.unit()
        }
    }

    // ── (1) orientation parity with the integer step ──────────────────────────

    #[test]
    fn crossing_orientation_matches_integer_step() {
        // For every face/edge and a spread of parallel pixels, the continuous
        // portal must route exactly like the pixel `step`: same destination face,
        // same parallel coordinate (to +0.5), same rotated heading.
        for face in Face::ALL {
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                let (dest_face, arrive_edge, rot) = neighbor(face, edge);
                for &p in &[0u8, 7, 31, 32, 55, 63] {
                    // Pixel ground truth for this crossing.
                    let (np, nd) = step(edge_pixel(face, edge, p), outward_dir(edge));
                    assert_eq!(np.face(), dest_face, "cubekit/derived destination disagree");

                    // Continuous: on the edge at the pixel centre, pure outward.
                    let (pos, vel) = on_edge(edge, f32::from(p) + 0.5, 1.0, 0.0);
                    let (df, dpos, dvel) = step_continuous(face, pos, vel);

                    assert_eq!(df, dest_face, "continuous routed to the wrong face");

                    // Split the arrival coordinates into parallel / perpendicular.
                    let (par, perp, want_perp) = match arrive_edge {
                        Edge::Top => (dpos.x, dpos.y, 0.0),
                        Edge::Bottom => (dpos.x, dpos.y, FSIZE),
                        Edge::Left => (dpos.y, dpos.x, 0.0),
                        Edge::Right => (dpos.y, dpos.x, FSIZE),
                    };
                    assert!(
                        (perp - want_perp).abs() < 0.6,
                        "must land on the arrival edge {arrive_edge:?}: perp={perp}"
                    );
                    let want_par = match arrive_edge {
                        Edge::Top | Edge::Bottom => f32::from(np.x()) + 0.5,
                        Edge::Left | Edge::Right => f32::from(np.y()) + 0.5,
                    };
                    assert!(
                        (par - want_par).abs() < 0.6,
                        "orientation mismatch on {face:?}/{edge:?} p={p}: got {par} want {want_par}"
                    );

                    // Velocity rotated by exactly the cubekit rotation.
                    let want_v = rot_vel(rot, vel);
                    assert!(
                        (dvel.x - want_v.x).abs() < EPS && (dvel.y - want_v.y).abs() < EPS,
                        "velocity rotation mismatch on {face:?}/{edge:?}: got {dvel:?} want {want_v:?}"
                    );
                    assert_eq!(
                        dominant_dir(dvel),
                        nd,
                        "heading disagrees with integer step"
                    );
                }
            }
        }
    }

    // ── (2) portal round-trip identity ────────────────────────────────────────

    #[test]
    fn portal_round_trip_returns_to_start() {
        for face in Face::ALL {
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                for &t in &[10.0_f32, 25.5, 39.0, 54.0] {
                    for &tang in &[0.0_f32, 0.6, -0.9] {
                        let (pos, vel) = on_edge(edge, t, 1.1, tang);

                        let (mid_f, mid_pos, mid_vel) = step_continuous(face, pos, vel);
                        assert_ne!(mid_f, face, "a portal must change face");
                        assert_in_bounds(mid_pos);

                        // Reverse the velocity and cross back out.
                        let (end_f, end_pos, end_vel) = step_continuous(mid_f, mid_pos, -mid_vel);

                        assert_eq!(end_f, face, "round-trip must return to the start face");
                        assert!(
                            (end_pos.x - pos.x).abs() < EPS && (end_pos.y - pos.y).abs() < EPS,
                            "position round-trip failed on {face:?}/{edge:?}: start={pos:?} end={end_pos:?}"
                        );
                        assert!(
                            (end_vel.x + vel.x).abs() < EPS && (end_vel.y + vel.y).abs() < EPS,
                            "velocity should be the reverse of the original: v={vel:?} end={end_vel:?}"
                        );
                    }
                }
            }
        }
    }

    // ── (3) speed preserved across any portal ─────────────────────────────────

    #[test]
    fn speed_is_preserved_across_portals() {
        let mut rng = Rng::new(0x00C0_FFEE);
        for _ in 0..4000 {
            let perp = rng.range(0.2, 3.0);
            let tang = rng.range(-2.5, 2.5);
            let par = rng.range(3.0, 61.0); // away from corners
            let total = (perp * perp + tang * tang).sqrt();

            let face = Face::ALL[rng.below(6) as usize];
            let edge = [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right][rng.below(4) as usize];
            let (pos, vel) = on_edge(edge, par, perp, tang);

            let (df, dpos, dvel) = step_continuous(face, pos, vel);
            assert!(Face::ALL.contains(&df));
            assert!(
                (speed(dvel) - total).abs() < SPEED_EPS,
                "speed not preserved: in={total} out={} ({pos:?},{vel:?} -> {dpos:?},{dvel:?})",
                speed(dvel)
            );
            assert_in_bounds(dpos);
        }
    }

    // ── (4) interior stability ────────────────────────────────────────────────

    #[test]
    fn interior_position_is_returned_unchanged() {
        for face in Face::ALL {
            let pos = Vec2::new(20.0, 40.0);
            let vel = Vec2::new(1.0, -1.0);
            let (df, dpos, dvel) = step_continuous(face, pos, vel);
            assert_eq!(df, face, "interior must stay on the same face");
            assert!(
                (dpos.x - pos.x).abs() < EPS && (dpos.y - pos.y).abs() < EPS,
                "interior position must be untouched"
            );
            assert!(
                (dvel.x - vel.x).abs() < EPS && (dvel.y - vel.y).abs() < EPS,
                "interior velocity must be untouched"
            );
        }
    }

    // ── (5) corner resolution: one adjacent face, never a singularity ─────────

    #[test]
    fn corner_resolves_to_a_single_adjacent_face() {
        // Each face corner sits on two edges at once; an exact diagonal exit must
        // commit to exactly ONE of the two faces adjacent across those edges —
        // never the same face, always in bounds, always at constant speed.
        let corners = [
            (FSIZE, FSIZE, 1.0, 1.0, Edge::Right, Edge::Bottom),
            (0.0, FSIZE, -1.0, 1.0, Edge::Left, Edge::Bottom),
            (FSIZE, 0.0, 1.0, -1.0, Edge::Right, Edge::Top),
            (0.0, 0.0, -1.0, -1.0, Edge::Left, Edge::Top),
        ];
        for face in Face::ALL {
            for (x, y, vx, vy, ea, eb) in corners {
                let a = neighbor(face, ea).0;
                let b = neighbor(face, eb).0;
                let pos = Vec2::new(x, y);
                let vel = Vec2::new(vx, vy);
                let (df, dpos, dvel) = step_continuous(face, pos, vel);
                assert!(
                    df == a || df == b,
                    "exact corner on {face:?} must resolve to one adjacent face ({a:?}/{b:?}), got {df:?}"
                );
                assert_ne!(df, face, "a corner crossing must leave the face");
                assert_in_bounds(dpos);
                assert!(
                    (speed(dvel) - speed(vel)).abs() < SPEED_EPS,
                    "speed changed at a corner"
                );
            }
        }
    }

    // ── (6) never escapes: a free point stays on the surface forever ──────────

    /// One seeded free-surface trajectory: integrate with sub-edge steps, resolve
    /// each edge through [`step_continuous`], and assert the point stays on a valid
    /// face, in bounds, at constant speed — forever (no goals in raw topology).
    fn run_trajectory(seed: u64) {
        let mut rng = Rng::new(seed);
        let sp = rng.range(0.3, 2.0);
        let ang = rng.range(0.0, std::f32::consts::TAU);
        let mut face = Face::ALL[rng.below(6) as usize];
        let mut pos = Vec2::new(rng.range(6.0, 58.0), rng.range(6.0, 58.0));
        let mut vel = Vec2::new(ang.cos() * sp, ang.sin() * sp);
        let dt = 0.45 / sp; // 0.45 units/step: sub-edge, no tunnelling

        for _ in 0..1500 {
            let nx = pos.x + vel.x * dt;
            let ny = pos.y + vel.y * dt;
            if (0.0..=FSIZE).contains(&nx) && (0.0..=FSIZE).contains(&ny) {
                pos = Vec2::new(nx, ny);
                continue;
            }

            // Time of the first edge the velocity actually carries us across.
            let mut best = f32::INFINITY;
            let mut axis = 0u8; // 1 = x hit, 2 = y hit
            let mut bound = 0.0_f32;
            if vel.x > 0.0 && nx > FSIZE {
                let t = (FSIZE - pos.x) / vel.x;
                if t < best {
                    best = t;
                    axis = 1;
                    bound = FSIZE;
                }
            }
            if vel.x < 0.0 && nx < 0.0 {
                let t = -pos.x / vel.x;
                if t < best {
                    best = t;
                    axis = 1;
                    bound = 0.0;
                }
            }
            if vel.y > 0.0 && ny > FSIZE {
                let t = (FSIZE - pos.y) / vel.y;
                if t < best {
                    best = t;
                    axis = 2;
                    bound = FSIZE;
                }
            }
            if vel.y < 0.0 && ny < 0.0 {
                let t = -pos.y / vel.y;
                if t < best {
                    best = t;
                    axis = 2;
                    bound = 0.0;
                }
            }
            assert!(best.is_finite(), "lost the crossing for {pos:?} {vel:?}");

            let mut px = pos.x + vel.x * best;
            let mut py = pos.y + vel.y * best;
            if axis == 1 {
                px = bound;
            } else {
                py = bound;
            }
            px = px.clamp(0.0, FSIZE);
            py = py.clamp(0.0, FSIZE);

            let (df, dpos, dvel) = step_continuous(face, Vec2::new(px, py), vel);
            assert!(Face::ALL.contains(&df), "left the cube surface: {df:?}");
            assert_in_bounds(dpos);
            assert!(
                (speed(dvel) - speed(vel)).abs() < SPEED_EPS,
                "speed changed at a boundary: {vel:?} -> {dvel:?}"
            );
            face = df;
            pos = dpos;
            vel = dvel;
        }
    }

    #[test]
    fn a_free_point_never_escapes_the_surface() {
        for seed in 0..120u64 {
            run_trajectory(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        }
    }
}
