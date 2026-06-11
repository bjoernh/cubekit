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
//! NOTE (Phase 1 skeleton): trivial contract items (`Face`/`Dir`/`FacePos`
//! constructors and accessors) are implemented; the geometric functions are
//! `todo!()` and are filled in by the Phase 1 green implementation.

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
}

/// An edge of a face, named by the local direction it bounds.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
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

    /// Compose two rotations (apply `self` then `other`).
    #[must_use]
    pub const fn compose(self, _other: Rotation) -> Rotation {
        panic!("Phase 1 green: rotation composition")
    }

    /// Apply this rotation to a heading.
    #[must_use]
    pub const fn apply(self, _dir: Dir) -> Dir {
        panic!("Phase 1 green: rotation applied to a heading")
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
pub fn step(_pos: FacePos, _dir: Dir) -> (FacePos, Dir) {
    todo!("Phase 1 green: edge-aware step")
}

/// The neighbouring face across `edge`, the edge it arrives on, and the rotation
/// applied when crossing.
#[must_use]
pub fn neighbor(_face: Face, _edge: Edge) -> (Face, Edge, Rotation) {
    todo!("Phase 1 green: face adjacency table")
}

/// Map a face position to its pixel in the 384×64 strip.
#[must_use]
pub fn to_strip(_pos: FacePos) -> Point {
    todo!("Phase 1 green: face → strip mapping")
}

/// Map a face position to a point on the cube surface in ℝ³.
#[must_use]
pub fn to_world(_pos: FacePos) -> Vec3 {
    todo!("Phase 1 green: face → world projection")
}

/// Project a world point onto the nearest surface pixel, or `None` if it is not
/// on (or near) the cube surface.
#[must_use]
pub fn from_world(_p: Vec3) -> Option<FacePos> {
    todo!("Phase 1 green: world → face projection")
}

/// Whether a world point lies on the cube surface.
#[must_use]
pub fn is_on_surface(_p: Vec3) -> bool {
    todo!("Phase 1 green: surface test")
}
