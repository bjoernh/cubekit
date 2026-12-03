//! Phase 3 red tests for `cubekit::render` (cubekit-spec §6.1, §6.4, §6.5).

use core::time::Duration;
use cubekit::render::{Palette, Priority, Strip, Toast, hsv, lerp};
use cubekit::topo::{self, Face, FacePos};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

// ── Strip surface ────────────────────────────────────────────────────────────

#[test]
fn strip_starts_black_and_has_full_buffer() {
    let strip = Strip::new();
    assert_eq!(strip.pixels().len(), 384 * 64);
    assert!(strip.pixels().iter().all(|p| *p == Rgb565::BLACK));
}

#[test]
fn strip_draw_sets_pixel() {
    let mut strip = Strip::new();
    Pixel(Point::new(5, 7), Rgb565::RED)
        .draw(&mut strip)
        .unwrap();
    assert_eq!(strip.get(5, 7), Rgb565::RED);
    assert_eq!(strip.get(6, 7), Rgb565::BLACK);
}

#[test]
fn strip_draw_clips_out_of_bounds() {
    let mut strip = Strip::new();
    // Off the strip — must be silently ignored, not panic or wrap.
    Pixel(Point::new(-1, 0), Rgb565::RED)
        .draw(&mut strip)
        .unwrap();
    Pixel(Point::new(384, 0), Rgb565::RED)
        .draw(&mut strip)
        .unwrap();
    Pixel(Point::new(0, 64), Rgb565::RED)
        .draw(&mut strip)
        .unwrap();
    assert!(strip.pixels().iter().all(|p| *p == Rgb565::BLACK));
}

// ── FaceView ↔ to_strip consistency ──────────────────────────────────────────

#[test]
fn faceview_origin_matches_to_strip() {
    let mut strip = Strip::new();
    for f in Face::ALL {
        let fv = strip.face(f);
        assert_eq!(
            fv.origin(),
            topo::to_strip(FacePos::new(f, 0, 0).unwrap()),
            "{f:?}"
        );
    }
}

#[test]
fn faceview_draw_lands_where_to_strip_says() {
    for f in Face::ALL {
        for &(x, y) in &[(0u8, 0u8), (63, 0), (0, 63), (63, 63), (17, 42)] {
            let mut strip = Strip::new();
            {
                let mut fv = strip.face(f);
                Pixel(Point::new(i32::from(x), i32::from(y)), Rgb565::GREEN)
                    .draw(&mut fv)
                    .unwrap();
            }
            let at = topo::to_strip(FacePos::new(f, x, y).unwrap());
            assert_eq!(
                strip.get(u32::try_from(at.x).unwrap(), u32::try_from(at.y).unwrap()),
                Rgb565::GREEN,
                "face {f:?} local ({x},{y}) -> strip {at:?}"
            );
            // Exactly one pixel was written.
            assert_eq!(
                strip
                    .pixels()
                    .iter()
                    .filter(|p| **p == Rgb565::GREEN)
                    .count(),
                1
            );
        }
    }
}

#[test]
fn faceview_clips_to_its_own_64x64() {
    let mut strip = Strip::new();
    {
        let mut fv = strip.face(Face::Front);
        // Outside the face — must not write into a neighbouring band.
        Pixel(Point::new(64, 0), Rgb565::RED).draw(&mut fv).unwrap();
        Pixel(Point::new(-1, 0), Rgb565::RED).draw(&mut fv).unwrap();
        Pixel(Point::new(0, 64), Rgb565::RED).draw(&mut fv).unwrap();
    }
    assert!(strip.pixels().iter().all(|p| *p == Rgb565::BLACK));
}

// ── Colour utilities ─────────────────────────────────────────────────────────

#[test]
fn hsv_primaries() {
    let red = hsv(0.0, 1.0, 1.0);
    assert_eq!((red.r(), red.g(), red.b()), (31, 0, 0));
    let green = hsv(120.0, 1.0, 1.0);
    assert_eq!((green.r(), green.g(), green.b()), (0, 63, 0));
    let blue = hsv(240.0, 1.0, 1.0);
    assert_eq!((blue.r(), blue.g(), blue.b()), (0, 0, 31));
}

#[test]
fn hsv_wraps_hue_and_clamps_sv() {
    assert_eq!(hsv(360.0, 1.0, 1.0), hsv(0.0, 1.0, 1.0)); // hue wraps
    assert_eq!(hsv(0.0, 5.0, 5.0), hsv(0.0, 1.0, 1.0)); // s,v clamp to 1
    assert_eq!(hsv(0.0, 1.0, 0.0), Rgb565::BLACK); // value 0 → black
}

#[test]
fn lerp_endpoints_and_clamp() {
    assert_eq!(lerp(Rgb565::BLACK, Rgb565::WHITE, 0.0), Rgb565::BLACK);
    assert_eq!(lerp(Rgb565::BLACK, Rgb565::WHITE, 1.0), Rgb565::WHITE);
    assert_eq!(lerp(Rgb565::BLACK, Rgb565::WHITE, 2.0), Rgb565::WHITE); // clamps high
    assert_eq!(lerp(Rgb565::BLACK, Rgb565::WHITE, -1.0), Rgb565::BLACK); // clamps low
    let mid = lerp(Rgb565::BLACK, Rgb565::WHITE, 0.5);
    assert!((14..=17).contains(&mid.r()), "mid red was {}", mid.r());
}

#[test]
fn palette_sample_endpoints_and_clamp() {
    let p = Palette::fire();
    let stops = p.stops().to_vec();
    assert_eq!(p.sample(0.0), stops[0]);
    assert_eq!(p.sample(1.0), *stops.last().unwrap());
    assert_eq!(p.sample(2.0), *stops.last().unwrap()); // clamps high
    assert_eq!(p.sample(-1.0), stops[0]); // clamps low
}

// ── Toasts ───────────────────────────────────────────────────────────────────

#[test]
fn toast_priority_one_visible_and_expiry() {
    let mut q = cubekit::render::ToastQueue::new();
    q.push(Toast::banner("a").for_secs(5)); // Normal
    q.push(Toast::banner("b").for_secs(5).priority(Priority::High));

    // Highest priority shows first.
    assert_eq!(q.update(secs(0)).map(|t| t.text.as_str()), Some("b"));
    assert_eq!(q.update(secs(2)).map(|t| t.text.as_str()), Some("b")); // still b
    // "b" started at t=0, lasts 5s; at t=6 it is gone and "a" takes over.
    assert_eq!(q.update(secs(6)).map(|t| t.text.as_str()), Some("a"));
    // "a" started at t=6, lasts 5s; at t=12 nothing remains.
    assert_eq!(q.update(secs(12)).map(|t| t.text.as_str()), None);
    assert!(q.is_empty());
}

#[test]
fn toast_builders() {
    let t = Toast::fullscreen('!', "Doorbell")
        .for_secs(3)
        .priority(Priority::High);
    assert_eq!(t.text, "Doorbell");
    assert_eq!(t.icon, Some('!'));
    assert_eq!(t.priority, Priority::High);
    assert_eq!(t.duration, secs(3));
}
