//! Integration tests for `render::surface` — ExternalSurface, Viewport, blit
//! (rotation, filtering, clipping), mirroring the style of `tests/render.rs`.

use cubekit::render::surface::pack_rgb;
use cubekit::render::{ExternalSurface, Filter, Rect, Strip, Viewport};
use cubekit::topo::{Face, Rotation};
use embedded_graphics::prelude::RgbColor;
use proptest::prelude::*;

/// A 64×64 surface whose pixels encode their coordinates in 565-exact
/// channels, so a 1:1 blit can be compared for strict equality.
fn coordinate_surface() -> ExternalSurface {
    let mut s = ExternalSurface::new(64, 64);
    for y in 0..64u32 {
        for x in 0..64u32 {
            s.pixels_mut()[(y * 64 + x) as usize] = exact_565(x % 32, y % 64, (x + y) % 32);
        }
    }
    s
}

/// Pack 5/6/5-bit channel values as their bit-replicated 888 expansion — the
/// form that narrows back to exactly the same 565 channels.
fn exact_565(r5: u32, g6: u32, b5: u32) -> u32 {
    let r8 = u8::try_from((r5 << 3) | (r5 >> 2)).unwrap();
    let g8 = u8::try_from((g6 << 2) | (g6 >> 4)).unwrap();
    let b8 = u8::try_from((b5 << 3) | (b5 >> 2)).unwrap();
    pack_rgb(r8, g8, b8)
}

fn full_face(face: Face, rotation: Rotation, filter: Filter) -> Viewport {
    Viewport {
        src: Rect::new(0, 0, 64, 64),
        face,
        dst: Rect::FACE,
        rotation,
        filter,
    }
}

#[test]
fn nearest_one_to_one_is_identity_on_every_face() {
    let surface = coordinate_surface();
    for face in Face::ALL {
        let mut strip = Strip::new();
        surface.blit(&mut strip, &full_face(face, Rotation::R0, Filter::Nearest));
        let origin = strip.face(face).origin();
        let (ox, oy) = (
            u32::try_from(origin.x).expect("origin is non-negative"),
            u32::try_from(origin.y).expect("origin is non-negative"),
        );
        for y in 0..64u32 {
            for x in 0..64u32 {
                let got = strip.get(ox + x, oy + y);
                let (r, g, b) = (x % 32, y % 64, (x + y) % 32);
                assert_eq!(
                    (u32::from(got.r()), u32::from(got.g()), u32::from(got.b())),
                    (r, g, b),
                    "face {face:?} pixel ({x},{y})"
                );
            }
        }
    }
}

#[test]
fn area_one_to_one_is_also_identity() {
    // At 1:1 every source span covers exactly one pixel, so Area == Nearest.
    let surface = coordinate_surface();
    let mut nearest = Strip::new();
    let mut area = Strip::new();
    surface.blit(
        &mut nearest,
        &full_face(Face::Front, Rotation::R0, Filter::Nearest),
    );
    surface.blit(
        &mut area,
        &full_face(Face::Front, Rotation::R0, Filter::Area),
    );
    assert_eq!(nearest.pixels(), area.pixels());
}

/// One white marker at (1,2); every other pixel black. Expected destination
/// under each rotation pinned by hand from the CCW convention.
#[test]
fn rotation_moves_marker_to_pinned_positions() {
    let mut surface = ExternalSurface::new(64, 64);
    surface.pixels_mut()[2 * 64 + 1] = pack_rgb(255, 255, 255);

    for (rotation, expect) in [
        (Rotation::R0, (1u32, 2u32)),
        (Rotation::R90, (2, 62)),
        (Rotation::R180, (62, 61)),
        (Rotation::R270, (61, 1)),
    ] {
        let mut strip = Strip::new();
        surface.blit(
            &mut strip,
            &full_face(Face::Front, rotation, Filter::Nearest),
        );
        let origin = strip.face(Face::Front).origin();
        let mut found = None;
        for y in 0..64u32 {
            for x in 0..64u32 {
                let p = strip.get(
                    u32::try_from(origin.x).unwrap() + x,
                    u32::try_from(origin.y).unwrap() + y,
                );
                if p.r() > 0 {
                    assert!(found.is_none(), "{rotation:?}: more than one lit pixel");
                    found = Some((x, y));
                }
            }
        }
        assert_eq!(found, Some(expect), "{rotation:?}");
    }
}

#[test]
fn four_quarter_turns_compose_to_identity() {
    // Blitting under R90 four times in sequence (surface -> strip -> surface)
    // must reproduce the original — the blit's rotation table agrees with the
    // Rotation algebra (R90 composed four times is R0).
    let surface = coordinate_surface();
    let mut current: Vec<u32> = surface.pixels().to_vec();
    for _ in 0..4 {
        let mut src = ExternalSurface::new(64, 64);
        src.pixels_mut().copy_from_slice(&current);
        let mut strip = Strip::new();
        src.blit(
            &mut strip,
            &full_face(Face::Front, Rotation::R90, Filter::Nearest),
        );
        let origin = strip.face(Face::Front).origin();
        for y in 0..64u32 {
            for x in 0..64u32 {
                let p = strip.get(
                    u32::try_from(origin.x).unwrap() + x,
                    u32::try_from(origin.y).unwrap() + y,
                );
                // Re-expand 565 to the bit-replicated 888 form.
                current[(y * 64 + x) as usize] =
                    exact_565(u32::from(p.r()), u32::from(p.g()), u32::from(p.b()));
            }
        }
    }
    assert_eq!(current, surface.pixels());
}

#[test]
fn area_constant_color_is_exact_at_fractional_ratio() {
    // 144×144 window → 64×64 face is the 2.25× fit-height mode.
    let mut surface = ExternalSurface::new(160, 144);
    surface.pixels_mut().fill(exact_565(13, 41, 7));
    let mut strip = Strip::new();
    let vp = Viewport {
        src: Rect::new(8, 0, 144, 144),
        face: Face::Front,
        dst: Rect::FACE,
        rotation: Rotation::R0,
        filter: Filter::Area,
    };
    surface.blit(&mut strip, &vp);
    let origin = strip.face(Face::Front).origin();
    for y in 0..64u32 {
        for x in 0..64u32 {
            let p = strip.get(
                u32::try_from(origin.x).unwrap() + x,
                u32::try_from(origin.y).unwrap() + y,
            );
            assert_eq!(
                (p.r(), p.g(), p.b()),
                (13, 41, 7),
                "pixel ({x},{y}) not the constant"
            );
        }
    }
}

#[test]
fn area_two_to_one_averages_2x2_blocks() {
    // 128×128 source of 2×2 blocks: each block holds two black and two white
    // pixels, so every output pixel must be the exact 50% average.
    let mut surface = ExternalSurface::new(128, 128);
    for y in 0..128u32 {
        for x in 0..128u32 {
            // Checkerboard at pixel scale: every 2×2 block has two of each.
            let white = (x + y) % 2 == 0;
            surface.pixels_mut()[(y * 128 + x) as usize] =
                if white { pack_rgb(255, 255, 255) } else { 0 };
        }
    }
    let mut strip = Strip::new();
    let vp = Viewport {
        src: Rect::new(0, 0, 128, 128),
        face: Face::Top,
        dst: Rect::FACE,
        rotation: Rotation::R0,
        filter: Filter::Area,
    };
    surface.blit(&mut strip, &vp);
    let origin = strip.face(Face::Top).origin();
    // mean channel value 127.5 → rounds to 128 in 888 → (16, 32, 16) in 565
    // ((128·31+127)/255 = 16, (128·63+127)/255 = 32).
    for y in 0..64u32 {
        for x in 0..64u32 {
            let p = strip.get(
                u32::try_from(origin.x).unwrap() + x,
                u32::try_from(origin.y).unwrap() + y,
            );
            assert_eq!((p.r(), p.g(), p.b()), (16, 32, 16), "pixel ({x},{y})");
        }
    }
}

#[test]
fn clipping_writes_only_the_intersection() {
    let mut surface = ExternalSurface::new(64, 64);
    surface.pixels_mut().fill(pack_rgb(255, 255, 255));
    let mut strip = Strip::new();
    // dst hangs off the face on all four sides at some point of this list.
    for dst in [
        Rect::new(-32, -32, 64, 64),
        Rect::new(32, 32, 64, 64),
        Rect::new(-100, 0, 64, 64),
        Rect::new(0, 60, 64, 64),
    ] {
        let vp = Viewport {
            src: Rect::new(0, 0, 64, 64),
            face: Face::Front,
            dst,
            rotation: Rotation::R0,
            filter: Filter::Area,
        };
        surface.blit(&mut strip, &vp);
    }
    // Every lit pixel must lie inside the Front band; all other faces black.
    let front_origin = strip.face(Face::Front).origin();
    for face in Face::ALL {
        if face == Face::Front {
            continue;
        }
        let origin = strip.face(face).origin();
        for y in 0..64u32 {
            for x in 0..64u32 {
                let p = strip.get(
                    u32::try_from(origin.x).unwrap() + x,
                    u32::try_from(origin.y).unwrap() + y,
                );
                assert_eq!((p.r(), p.g(), p.b()), (0, 0, 0), "{face:?} ({x},{y}) lit");
            }
        }
    }
    // And the in-face intersection of the first dst is actually lit.
    let p = strip.get(
        u32::try_from(front_origin.x).unwrap(),
        u32::try_from(front_origin.y).unwrap(),
    );
    assert_eq!(
        (p.r(), p.g(), p.b()),
        (31, 63, 31),
        "front (0,0) should be lit"
    );
}

#[test]
fn empty_and_degenerate_viewports_are_no_ops() {
    let surface = coordinate_surface();
    let mut strip = Strip::new();
    let cases = [
        Rect::new(0, 0, 0, 0),     // empty dst
        Rect::new(64, 64, 8, 8),   // fully off-face
        Rect::new(-64, -64, 8, 8), // fully off-face, negative
    ];
    for dst in cases {
        let vp = Viewport {
            src: Rect::new(0, 0, 64, 64),
            face: Face::Front,
            dst,
            rotation: Rotation::R90,
            filter: Filter::Area,
        };
        surface.blit(&mut strip, &vp);
    }
    // src fully outside the surface is also a no-op.
    let vp = Viewport {
        src: Rect::new(200, 200, 32, 32),
        face: Face::Front,
        dst: Rect::FACE,
        rotation: Rotation::R0,
        filter: Filter::Area,
    };
    surface.blit(&mut strip, &vp);
    assert!(
        strip
            .pixels()
            .iter()
            .all(|p| (p.r(), p.g(), p.b()) == (0, 0, 0)),
        "no pixel may be written by degenerate viewports"
    );
}

/// Mean luminance of a grayscale region, in 888 units.
fn mean_888(values: impl Iterator<Item = u32>) -> f64 {
    let (sum, n) = values.fold((0u64, 0u64), |(s, n), v| (s + u64::from(v), n + 1));
    #[allow(
        clippy::cast_precision_loss,
        reason = "test-scale sums fit f64 exactly"
    )]
    {
        sum as f64 / n as f64
    }
}

proptest! {
    /// Energy conservation: a full-face Area blit of any grayscale window
    /// preserves the window's mean brightness within one 888 step. Full-face
    /// destinations make the fixed-point steps exact ((w<<8)/64 has no
    /// remainder), so no edge slivers are dropped.
    #[test]
    fn area_blit_preserves_mean_brightness(
        w in 1u32..=200,
        h in 1u32..=144,
        seed in any::<u64>(),
    ) {
        let mut surface = ExternalSurface::new(w, h);
        // Cheap deterministic PRNG (xorshift) — grayscale pixels.
        let mut state = seed | 1;
        for p in surface.pixels_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let v = u8::try_from(state & 0xff).expect("masked to a byte");
            *p = pack_rgb(v, v, v);
        }

        let mut strip = Strip::new();
        let vp = Viewport {
            src: Rect::new(0, 0, w, h),
            face: Face::Front,
            dst: Rect::FACE,
            rotation: Rotation::R0,
            filter: Filter::Area,
        };
        surface.blit(&mut strip, &vp);

        let src_mean = mean_888(surface.pixels().iter().map(|p| p & 0xff));
        let origin = strip.face(Face::Front).origin();
        let mut dst_values = Vec::with_capacity(64 * 64);
        for y in 0..64u32 {
            for x in 0..64u32 {
                let p = strip.get(
                    u32::try_from(origin.x).expect("non-negative") + x,
                    u32::try_from(origin.y).expect("non-negative") + y,
                );
                // Expand the green channel (6 bits, finest) back to 888.
                let g = u32::from(p.g());
                dst_values.push((g << 2) | (g >> 4));
            }
        }
        let dst_mean = mean_888(dst_values.into_iter());
        // One 888 step of slack for the 565 quantization, plus a hair of
        // fixed-point rounding.
        prop_assert!(
            (src_mean - dst_mean).abs() <= 2.5,
            "src mean {src_mean:.2} vs dst mean {dst_mean:.2} (w={w}, h={h})"
        );
    }

    /// A marker blitted under rotation `r` then the surface re-blitted under
    /// the rotation that composes with it to R0 returns to its start.
    #[test]
    fn rotation_and_its_inverse_cancel(x in 0u32..64, y in 0u32..64, turns in 0u8..4) {
        let rot = match turns {
            0 => Rotation::R0,
            1 => Rotation::R90,
            2 => Rotation::R180,
            _ => Rotation::R270,
        };
        let inverse = match turns {
            0 => Rotation::R0,
            1 => Rotation::R270,
            2 => Rotation::R180,
            _ => Rotation::R90,
        };
        prop_assert_eq!(rot.compose(inverse), Rotation::R0);

        let mut surface = ExternalSurface::new(64, 64);
        surface.pixels_mut()[(y * 64 + x) as usize] = pack_rgb(255, 255, 255);

        // Forward rotation.
        let mut strip = Strip::new();
        surface.blit(&mut strip, &full_face(Face::Front, rot, Filter::Nearest));
        // Read back into a new surface.
        let origin = strip.face(Face::Front).origin();
        let mut mid = ExternalSurface::new(64, 64);
        for yy in 0..64u32 {
            for xx in 0..64u32 {
                let p = strip.get(
                    u32::try_from(origin.x).expect("non-negative") + xx,
                    u32::try_from(origin.y).expect("non-negative") + yy,
                );
                if p.r() > 0 {
                    mid.pixels_mut()[(yy * 64 + xx) as usize] = pack_rgb(255, 255, 255);
                }
            }
        }
        // Inverse rotation.
        let mut strip2 = Strip::new();
        mid.blit(&mut strip2, &full_face(Face::Front, inverse, Filter::Nearest));
        let p = strip2.get(
            u32::try_from(origin.x).expect("non-negative") + x,
            u32::try_from(origin.y).expect("non-negative") + y,
        );
        prop_assert!(p.r() > 0, "marker did not return to ({x},{y}) under {rot:?}/{inverse:?}");
    }
}
