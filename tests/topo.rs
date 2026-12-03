//! Phase 1 red tests for `cubekit::topo` (cubekit-spec §6.2).
//!
//! Invariants (model-independent): edge-walk reversibility, `step` totality,
//! `to_strip` bijection onto the strip, world roundtrip + on-surface, rotation
//! algebra. Concrete fixtures pin the libcube conventions (face order, strip
//! layout `left|front|right|back|top|bottom`, world axes `front=+Z … bottom=-Y`).
#![allow(clippy::cast_possible_wrap, clippy::many_single_char_names)]

use cubekit::topo::{
    self, Dir, Edge, FACE_SIZE, Face, FacePos, MAX_INDEX, Rotation, STRIP_HEIGHT, STRIP_WIDTH,
};
use embedded_graphics::geometry::Point;
use glam::Vec3;
use proptest::prelude::*;
use std::collections::HashSet;

fn all_positions() -> impl Iterator<Item = FacePos> {
    Face::ALL.into_iter().flat_map(|f| {
        (0..FACE_SIZE)
            .flat_map(move |x| (0..FACE_SIZE).map(move |y| FacePos::new(f, x, y).unwrap()))
    })
}

/// Physical strip band index (libcube `Pack.cpp`: left|front|right|back|top|bottom).
fn strip_band(f: Face) -> i32 {
    match f {
        Face::Left => 0,
        Face::Front => 1,
        Face::Right => 2,
        Face::Back => 3,
        Face::Top => 4,
        Face::Bottom => 5,
    }
}

#[test]
fn face_indices_match_libcube_screennumber() {
    assert_eq!(Face::Front.index(), 0);
    assert_eq!(Face::Right.index(), 1);
    assert_eq!(Face::Back.index(), 2);
    assert_eq!(Face::Left.index(), 3);
    assert_eq!(Face::Top.index(), 4);
    assert_eq!(Face::Bottom.index(), 5);
    assert_eq!(Face::ALL.len(), 6);
}

#[test]
fn dir_opposite_is_an_involution() {
    for d in Dir::ALL {
        assert_eq!(d.opposite().opposite(), d);
        assert_ne!(d.opposite(), d);
    }
}

proptest! {
    #[test]
    fn facepos_new_validity(x in 0u8..=255, y in 0u8..=255, fi in 0usize..6) {
        let f = Face::ALL[fi];
        let p = FacePos::new(f, x, y);
        if x <= MAX_INDEX && y <= MAX_INDEX {
            let p = p.expect("coords in range must construct");
            prop_assert_eq!(p.face(), f);
            prop_assert_eq!(p.x(), x);
            prop_assert_eq!(p.y(), y);
        } else {
            prop_assert!(p.is_none());
        }
    }
}

#[test]
fn to_strip_band_layout() {
    for f in Face::ALL {
        for &(x, y) in &[(0u8, 0u8), (63, 0), (0, 63), (63, 63), (17, 42)] {
            let p = FacePos::new(f, x, y).unwrap();
            let expected = Point::new(strip_band(f) * 64 + i32::from(x), i32::from(y));
            assert_eq!(topo::to_strip(p), expected, "face {f:?} at ({x},{y})");
        }
    }
}

#[test]
fn to_strip_is_a_bijection_onto_the_strip() {
    let mut seen = HashSet::new();
    for p in all_positions() {
        let pt = topo::to_strip(p);
        assert!(
            (0..STRIP_WIDTH as i32).contains(&pt.x) && (0..STRIP_HEIGHT as i32).contains(&pt.y),
            "to_strip({p:?}) out of bounds: {pt:?}"
        );
        assert!(seen.insert((pt.x, pt.y)), "to_strip collision at {pt:?}");
    }
    assert_eq!(seen.len(), 6 * 64 * 64);
}

#[test]
fn step_is_total() {
    for p in all_positions() {
        for d in Dir::ALL {
            let _ = topo::step(p, d); // must not panic, returns a valid FacePos by type
        }
    }
}

#[test]
fn step_interior_moves_exactly_one_pixel() {
    let p = FacePos::new(Face::Front, 30, 30).unwrap();
    let (r, dr) = topo::step(p, Dir::Right);
    assert_eq!(
        (r.face(), r.x(), r.y(), dr),
        (Face::Front, 31, 30, Dir::Right)
    );
    let (l, dl) = topo::step(p, Dir::Left);
    assert_eq!(
        (l.face(), l.x(), l.y(), dl),
        (Face::Front, 29, 30, Dir::Left)
    );
    let (d, dd) = topo::step(p, Dir::Down);
    assert_eq!(
        (d.face(), d.x(), d.y(), dd),
        (Face::Front, 30, 31, Dir::Down)
    );
    let (u, du) = topo::step(p, Dir::Up);
    assert_eq!((u.face(), u.x(), u.y(), du), (Face::Front, 30, 29, Dir::Up));
}

#[test]
fn step_is_reversible_across_every_edge() {
    for p in all_positions() {
        for d in Dir::ALL {
            let (p2, d2) = topo::step(p, d);
            let (p3, d3) = topo::step(p2, d2.opposite());
            assert_eq!(p3, p, "position not reversed: {p:?} heading {d:?}");
            assert_eq!(
                d3,
                d.opposite(),
                "heading not reversed: {p:?} heading {d:?}"
            );
        }
    }
}

#[test]
fn front_edge_crossings_land_on_expected_faces() {
    let off = |x, y, dir| {
        topo::step(FacePos::new(Face::Front, x, y).unwrap(), dir)
            .0
            .face()
    };
    assert_eq!(off(63, 30, Dir::Right), Face::Right);
    assert_eq!(off(0, 30, Dir::Left), Face::Left);
    assert_eq!(off(30, 0, Dir::Up), Face::Top);
    assert_eq!(off(30, 63, Dir::Down), Face::Bottom);
}

#[test]
fn neighbor_is_reciprocal() {
    for f in Face::ALL {
        for e in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            let (g, e2, _r) = topo::neighbor(f, e);
            assert_ne!(g, f, "a face is not its own neighbour ({f:?}/{e:?})");
            let (back, _e3, _r2) = topo::neighbor(g, e2);
            assert_eq!(
                back, f,
                "neighbour-of-neighbour returns to origin ({f:?}/{e:?})"
            );
        }
    }
}

#[test]
fn world_roundtrip_and_on_surface() {
    for p in all_positions() {
        let w = topo::to_world(p);
        assert!(
            topo::is_on_surface(w),
            "to_world({p:?}) = {w:?} not on surface"
        );
        assert_eq!(
            topo::from_world(w),
            Some(p),
            "world roundtrip failed for {p:?}"
        );
    }
}

#[test]
fn world_axis_orientation_matches_libcube() {
    let center = |f: Face| topo::to_world(FacePos::new(f, 32, 32).unwrap());
    let dominant = |v: Vec3| -> (usize, f32) {
        let a = [v.x.abs(), v.y.abs(), v.z.abs()];
        let i = (0..3)
            .max_by(|&i, &j| a[i].partial_cmp(&a[j]).unwrap())
            .unwrap();
        (i, [v.x, v.y, v.z][i].signum())
    };
    assert_eq!(dominant(center(Face::Front)), (2, 1.0), "front = +Z");
    assert_eq!(dominant(center(Face::Back)), (2, -1.0), "back = -Z");
    assert_eq!(dominant(center(Face::Right)), (0, 1.0), "right = +X");
    assert_eq!(dominant(center(Face::Left)), (0, -1.0), "left = -X");
    assert_eq!(dominant(center(Face::Top)), (1, 1.0), "top = +Y");
    assert_eq!(dominant(center(Face::Bottom)), (1, -1.0), "bottom = -Y");
}

#[test]
fn rotation_algebra() {
    let r = Rotation::R90;
    assert_eq!(
        r.compose(r).compose(r).compose(r),
        Rotation::R0,
        "R90^4 = identity"
    );
    for x in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
        assert_eq!(Rotation::IDENTITY.compose(x), x);
        assert_eq!(x.compose(Rotation::IDENTITY), x);
    }
    for d in Dir::ALL {
        assert_eq!(Rotation::R0.apply(d), d);
        let four =
            Rotation::R90.apply(Rotation::R90.apply(Rotation::R90.apply(Rotation::R90.apply(d))));
        assert_eq!(four, d, "R90 applied four times returns the heading");
        assert_eq!(
            Rotation::R180.apply(d),
            d.opposite(),
            "R180 reverses a heading"
        );
    }
}
