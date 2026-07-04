//! Mono-font text drawing over any `embedded-graphics` `DrawTarget` (cubekit#10).
//!
//! Every ported app hand-rolled the same three text idioms on top of
//! `embedded-graphics` `Text` + `MonoTextStyle`: a top-left line
//! ([`draw`]), a horizontally centred line ([`draw_centered`]), and a stack of
//! lines ([`draw_multiline`]). This module folds them into a small
//! [`Font`] selector over the exact mono fonts the apps use (`FONT_4X6`,
//! `FONT_5X7`, `FONT_6X10`, `FONT_10X20`) plus those three helpers, so a call
//! site is one or two calls instead of a `MonoTextStyle`/`Baseline`/`Alignment`
//! incantation.
//!
//! The helpers are generic over `DrawTarget<Color = Rgb565>`, so they work
//! unchanged on the whole [`Strip`](super::Strip) and on a per-face
//! [`FaceView`](super::FaceView) (which clips to its 64×64 region).
//!
//! All placement is **top-left / [`Baseline::Top`]**: `top_left` (or, for
//! [`draw_centered`], the `y`) is the top edge of the text cell, and a glyph
//! occupies `[y, y + font.height())`. Horizontal centring uses the font's fixed
//! advance ([`Font::text_width`]) — the monospace layout the apps computed by
//! hand (BSOD's inverse-video header bar, Tron3D's banner/scoreboard centring,
//! cubeboy's menu rows).
//!
//! [`Baseline::Top`]: embedded_graphics::text::Baseline::Top

use embedded_graphics::Drawable;
use embedded_graphics::draw_target::DrawTarget;
use embedded_graphics::geometry::Point;
use embedded_graphics::mono_font::ascii::{FONT_4X6, FONT_5X7, FONT_6X10, FONT_10X20};
use embedded_graphics::mono_font::{MonoFont, MonoTextStyle};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::text::{Baseline, Text};

/// A selector over the `embedded-graphics` mono fonts the cube apps use
/// (cubekit#10).
///
/// Each variant names its glyph cell size (`W`×`H` in pixels). The advance is
/// the cell width (all four fonts have `character_spacing == 0`), so
/// [`text_width`](Font::text_width) is exactly `chars * advance` — the fixed
/// pitch the centring math relies on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Font {
    /// `FONT_4X6` — the smallest; ~16 columns across a 64px face (BSOD body).
    F4x6,
    /// `FONT_5X7` (BSOD reboot screen).
    F5x7,
    /// `FONT_6X10` — the default body font (cubeboy menu, Tron3D banners).
    F6x10,
    /// `FONT_10X20` — big display glyphs (Tron3D countdown).
    F10x20,
}

impl Font {
    /// The underlying `embedded-graphics` [`MonoFont`].
    ///
    /// Handy for the rare call that needs a raw `MonoTextStyle` (an aligned or
    /// baselined draw the helpers here do not cover).
    #[must_use]
    pub fn mono(self) -> &'static MonoFont<'static> {
        match self {
            Font::F4x6 => &FONT_4X6,
            Font::F5x7 => &FONT_5X7,
            Font::F6x10 => &FONT_6X10,
            Font::F10x20 => &FONT_10X20,
        }
    }

    /// Horizontal advance per character, in pixels (cell width + spacing).
    #[must_use]
    pub fn advance(self) -> u32 {
        let font = self.mono();
        font.character_size.width + font.character_spacing
    }

    /// Glyph cell height, in pixels — one line's height.
    #[must_use]
    pub fn height(self) -> u32 {
        self.mono().character_size.height
    }

    /// The font's baseline offset (distance from the cell top to the alphabetic
    /// baseline), in pixels.
    #[must_use]
    pub fn baseline(self) -> u32 {
        self.mono().baseline
    }

    /// The rendered width of `s` at this font's fixed pitch: `chars * advance`
    /// (counts `char`s, not bytes).
    #[must_use]
    pub fn text_width(self, s: &str) -> u32 {
        u32::try_from(s.chars().count()).unwrap_or(u32::MAX) * self.advance()
    }
}

/// The top-left x at which a string of `s` in `font` is horizontally centred
/// within `target_width` (cubekit#10): `(target_width - text_width) / 2`.
///
/// The exact math BSOD used to place its header bar (`bar_x`) and Tron3D used
/// for `Alignment::Center`. May be negative when the text is wider than the
/// target (the draw then clips); callers that also draw a backing bar use this
/// to line the bar up with the centred text.
#[must_use]
pub fn centered_left(target_width: u32, s: &str, font: Font) -> i32 {
    let target = i32::try_from(target_width).unwrap_or(i32::MAX);
    let text = i32::try_from(font.text_width(s)).unwrap_or(i32::MAX);
    (target - text) / 2
}

/// Draw `s` with its top-left cell corner at `top_left` ([`Baseline::Top`]).
///
/// The direct replacement for BSOD's per-line
/// `Text::with_baseline(.., Baseline::Top)` and cubeboy's menu-row draws. Clips
/// to the target (a [`FaceView`](super::FaceView) drops glyphs past its 64×64
/// region); never panics on out-of-range coordinates.
///
/// [`Baseline::Top`]: embedded_graphics::text::Baseline::Top
pub fn draw<D>(
    target: &mut D,
    s: &str,
    top_left: Point,
    color: Rgb565,
    font: Font,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let style = MonoTextStyle::new(font.mono(), color);
    Text::with_baseline(s, top_left, style, Baseline::Top).draw(target)?;
    Ok(())
}

/// Draw `s` horizontally centred over the target's width, with its top edge at
/// `y` (cubekit#10).
///
/// Centring uses the target's own [`bounding_box`](embedded_graphics::geometry::Dimensions::bounding_box)
/// width and the font's fixed advance (see [`centered_left`]): on a
/// [`FaceView`](super::FaceView) it centres over the 64px face, on the whole
/// [`Strip`](super::Strip) over its 384px width. This is Tron3D's
/// `Text::with_alignment(.., Alignment::Center)` in one call.
pub fn draw_centered<D>(
    target: &mut D,
    s: &str,
    y: i32,
    color: Rgb565,
    font: Font,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let width = target.bounding_box().size.width;
    let x = centered_left(width, s, font);
    draw(target, s, Point::new(x, y), color, font)
}

/// Draw a stack of lines starting at `top_left`, advancing
/// `font.height() + line_gap` pixels between line tops (cubekit#10).
///
/// `lines` is anything iterable of string-likes, so both idioms are one call:
/// a `&[&str]` (BSOD's `PANIC_LINES`) and a newline-split `&str`
/// (`"a\nb".lines()`). Each line is drawn top-left ([`draw`]); an empty `lines`
/// draws nothing.
pub fn draw_multiline<D, I, S>(
    target: &mut D,
    lines: I,
    top_left: Point,
    color: Rgb565,
    font: Font,
    line_gap: i32,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let step = i32::try_from(font.height()).unwrap_or(i32::MAX) + line_gap;
    for (i, line) in lines.into_iter().enumerate() {
        let dy = i32::try_from(i).unwrap_or(i32::MAX).saturating_mul(step);
        draw(
            target,
            line.as_ref(),
            Point::new(top_left.x, top_left.y + dy),
            color,
            font,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Strip;
    use crate::topo::Face;
    use embedded_graphics::mono_font::ascii::{FONT_4X6, FONT_5X7, FONT_6X10, FONT_10X20};
    use embedded_graphics::pixelcolor::Rgb565;
    use embedded_graphics::prelude::RgbColor;

    const WHITE: Rgb565 = Rgb565::new(31, 63, 31);

    /// Every lit (non-black) strip pixel as `(x, y)`.
    fn lit(strip: &Strip) -> Vec<(u32, u32)> {
        let mut v = Vec::new();
        for y in 0..64u32 {
            for x in 0..384u32 {
                if strip.get(x, y) != Rgb565::BLACK {
                    v.push((x, y));
                }
            }
        }
        v
    }

    #[test]
    fn font_advance_and_height_pin_the_cells() {
        assert_eq!((Font::F4x6.advance(), Font::F4x6.height()), (4, 6));
        assert_eq!((Font::F5x7.advance(), Font::F5x7.height()), (5, 7));
        assert_eq!((Font::F6x10.advance(), Font::F6x10.height()), (6, 10));
        assert_eq!((Font::F10x20.advance(), Font::F10x20.height()), (10, 20));
    }

    #[test]
    fn font_baseline_pins() {
        assert_eq!(Font::F4x6.baseline(), 4);
        assert_eq!(Font::F5x7.baseline(), 5);
        assert_eq!(Font::F6x10.baseline(), 7);
        assert_eq!(Font::F10x20.baseline(), 15);
    }

    #[test]
    fn font_mono_returns_the_matching_embedded_graphics_font() {
        assert_eq!(Font::F4x6.mono().character_size, FONT_4X6.character_size);
        assert_eq!(Font::F5x7.mono().character_size, FONT_5X7.character_size);
        assert_eq!(Font::F6x10.mono().character_size, FONT_6X10.character_size);
        assert_eq!(
            Font::F10x20.mono().character_size,
            FONT_10X20.character_size
        );
    }

    #[test]
    fn text_width_is_char_count_times_advance() {
        assert_eq!(Font::F6x10.text_width("CUBEBOY"), 42);
        assert_eq!(Font::F4x6.text_width("Windows"), 28);
        assert_eq!(Font::F10x20.text_width("AB"), 20);
        assert_eq!(Font::F4x6.text_width(""), 0);
        // Counts chars, not UTF-8 bytes: U+00E9 is two bytes but one char.
        assert_eq!(Font::F4x6.text_width("\u{00e9}"), 4);
    }

    #[test]
    fn draw_places_the_text_box_at_top_left() {
        let mut s = Strip::new();
        draw(&mut s, "A", Point::new(10, 4), WHITE, Font::F4x6).unwrap();
        let px = lit(&s);
        assert!(!px.is_empty(), "drew nothing");
        for (x, y) in px {
            assert!(
                (10..14).contains(&x) && (4..10).contains(&y),
                "pixel ({x},{y}) outside the 4x6 cell at (10,4)"
            );
        }
    }

    #[test]
    fn draw_clips_to_a_face_view() {
        let mut s = Strip::new();
        {
            let mut fv = s.face(Face::Front);
            // 20 chars * 4px = 80px wide, past the 64px face.
            draw(
                &mut fv,
                "ABCDEFGHIJKLMNOPQRST",
                Point::new(0, 0),
                WHITE,
                Font::F4x6,
            )
            .unwrap();
        }
        // Front is strip band 1 (x in 64..128); anything past the face (x >= 128)
        // must be clipped, not leaked onto the neighbouring band.
        for y in 0..6u32 {
            for x in 128..144u32 {
                assert_eq!(
                    s.get(x, y),
                    Rgb565::BLACK,
                    "leaked past the face at ({x},{y})"
                );
            }
        }
        // But something landed inside the face band.
        let drew = (64..128u32)
            .flat_map(|x| (0..6u32).map(move |y| (x, y)))
            .any(|(x, y)| s.get(x, y) != Rgb565::BLACK);
        assert!(drew, "nothing drawn inside the face");
    }

    #[test]
    fn centered_left_matches_the_hand_rolled_math() {
        // BSOD header bar: (64 - 7*4)/2 = 18.
        assert_eq!(centered_left(64, "Windows", Font::F4x6), 18);
        // Tron3D banner: (64 - 6*6)/2 = 14.
        assert_eq!(centered_left(64, "TRON3D", Font::F6x10), 14);
        // cubeboy title: (64 - 7*6)/2 = 11.
        assert_eq!(centered_left(64, "CUBEBOY", Font::F6x10), 11);
        // Over the whole strip: (384 - 10)/2 = 187.
        assert_eq!(centered_left(384, "X", Font::F10x20), 187);
        // Wider than the target: negative offset (draw then clips), no panic.
        assert!(centered_left(64, "way too long for one face", Font::F10x20) < 0);
    }

    #[test]
    fn draw_centered_centres_over_the_target_width() {
        let mut s = Strip::new();
        draw_centered(&mut s, "Windows", 0, WHITE, Font::F4x6).unwrap();
        let px = lit(&s);
        assert!(!px.is_empty(), "drew nothing");
        // Centred over the 384px strip: start = (384 - 28)/2 = 178, box [178,206).
        let minx = px.iter().map(|p| p.0).min().unwrap();
        let maxx = px.iter().map(|p| p.0).max().unwrap();
        assert!(minx >= 178, "left edge {minx} < 178");
        assert!(maxx < 178 + 28, "right edge {maxx} >= 206");
        // The top edge sits at y = 0.
        assert!(px.iter().all(|p| p.1 < 6), "text below the 6px cell at y=0");
    }

    #[test]
    fn draw_multiline_stacks_lines_with_the_gap() {
        let mut s = Strip::new();
        draw_multiline(&mut s, ["AA", "BB"], Point::new(0, 0), WHITE, Font::F4x6, 2).unwrap();
        let px = lit(&s);
        assert!(!px.is_empty(), "drew nothing");
        // Line 0 occupies y in [0,6); line 1 (gap 2) in [8,14).
        assert!(px.iter().any(|p| p.1 < 6), "line 0 missing");
        assert!(px.iter().any(|p| (8..14).contains(&p.1)), "line 1 missing");
        // The 2px gap rows stay blank.
        assert!(!px.iter().any(|p| p.1 == 6 || p.1 == 7), "gap rows painted");
        // Two chars wide: x in [0,8).
        assert!(px.iter().all(|p| p.0 < 8), "wider than 2 chars");
    }

    #[test]
    fn draw_multiline_slice_and_newline_string_agree() {
        let mut a = Strip::new();
        draw_multiline(&mut a, ["AA", "BB"], Point::new(0, 0), WHITE, Font::F4x6, 2).unwrap();
        let mut b = Strip::new();
        draw_multiline(
            &mut b,
            "AA\nBB".lines(),
            Point::new(0, 0),
            WHITE,
            Font::F4x6,
            2,
        )
        .unwrap();
        assert_eq!(a.pixels(), b.pixels(), "slice and newline forms differ");
    }

    #[test]
    fn draw_multiline_accepts_a_str_slice_reference() {
        // The BSOD `PANIC_LINES: &[&str]` idiom, one call, at its (1, 18) origin.
        let lines: &[&str] = &["A fatal error", "has occurred in"];
        let mut s = Strip::new();
        draw_multiline(&mut s, lines, Point::new(1, 18), WHITE, Font::F4x6, 0).unwrap();
        let px = lit(&s);
        // Gap 0: line 0 in [18,24), line 1 in [24,30).
        assert!(px.iter().any(|p| (18..24).contains(&p.1)), "line 0 missing");
        assert!(px.iter().any(|p| (24..30).contains(&p.1)), "line 1 missing");
    }

    #[test]
    fn draw_multiline_empty_is_a_noop() {
        let mut s = Strip::new();
        let empty: [&str; 0] = [];
        draw_multiline(&mut s, empty, Point::new(0, 0), WHITE, Font::F4x6, 2).unwrap();
        assert!(lit(&s).is_empty(), "empty input drew something");
    }
}
