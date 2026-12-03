//! `overlay-menu` — a `#[cubekit::main]` app that demonstrates the compositor
//! **client-overlay** surface (SDS v7 §5.13, §5.7.1, §6.1 — remediation R5).
//!
//! The base layer runs a continuous animation (a sweeping bar) that MUST NOT
//! drop a frame while an overlay is up. Pressing **Start** acquires a *modal*
//! overlay over the app's own base and draws a translucent menu panel into it
//! every frame; pressing **B** (or the daemon dismissing it) releases the
//! overlay and returns to the plain animation. Dismissal is delivered through
//! [`App::on_overlay_dismissed`].
//!
//! Because base presents flow through the loop's `present` path and overlay
//! presents flow through the per-layer double-buffer (R5.1/R5.2), the base
//! animation keeps its cadence regardless of overlay activity — the property the
//! R5 gate asserts. The overlay path requires `[overlay] provides = true`, which
//! `overlay_provides: true` in `info()` emits into the app's `manifest.toml` so
//! `cubed` grants the capability.
//!
//! Run off-cube with the fallback window (`cargo run --example overlay_menu`):
//! the overlay verbs report `OverlayError::NotSupported` there, which the app
//! logs once and ignores — the base animation still runs. On the cube (local
//! backend) the full overlay lifecycle is live.

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;

use cubekit::app::{App, AppInfo, Ctx, Frame, Input, Requires};
use cubekit::input::Button;
use cubekit::topo::{Face, STRIP_HEIGHT, STRIP_WIDTH};
use cubekit::{OverlayDismissReason, OverlayError, OverlayInputMode};

/// Opaque ARGB8888 helper (`0xAARRGGBB`).
const fn argb(a: u8, r: u8, g: u8, b: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

struct OverlayMenu {
    /// The acquired overlay layer id while the menu is shown, else `None`.
    layer: Option<u32>,
    /// Whether we already warned that this backend has no overlay support.
    warned_unsupported: bool,
    /// Scratch ARGB8888 buffer for the overlay frame (one strip).
    overlay_buf: Vec<u32>,
    /// Highlighted menu row (driven by Up/Down while modal).
    selection: u8,
}

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct NoParams {}

impl OverlayMenu {
    /// Paint the modal menu panel into `self.overlay_buf` (ARGB8888): a
    /// translucent dark panel with three rows, the selected one highlighted.
    #[allow(
        clippy::many_single_char_names,
        reason = "geometry + ARGB channel locals"
    )]
    fn paint_menu(&mut self) {
        let w = STRIP_WIDTH as usize;
        let h = STRIP_HEIGHT as usize;
        for px in &mut self.overlay_buf {
            *px = 0; // fully transparent everywhere outside the panel
        }
        // A centred panel occupying the middle rows, ~75% opaque.
        let panel_top = h / 4;
        let panel_bot = h - h / 4;
        for y in panel_top..panel_bot {
            let row = ((y - panel_top) * 3) / (panel_bot - panel_top); // 0..3
            let highlighted = row == usize::from(self.selection);
            let (a, r, g, b) = if highlighted {
                (0xE0, 0x20, 0x80, 0xFF) // bright blue-ish selected row
            } else {
                (0xC0, 0x10, 0x10, 0x18) // dim panel
            };
            for x in 0..w {
                self.overlay_buf[y * w + x] = argb(a, r, g, b);
            }
        }
    }
}

impl App for OverlayMenu {
    type Params = NoParams;

    fn init(_ctx: &mut Ctx<NoParams>) -> anyhow::Result<Self> {
        Ok(Self {
            layer: None,
            warned_unsupported: false,
            overlay_buf: vec![0u32; (STRIP_WIDTH * STRIP_HEIGHT) as usize],
            selection: 0,
        })
    }

    fn frame(&mut self, f: &mut Frame<NoParams>) {
        // ── Base animation: a bar sweeping across the front face every frame.
        //    This is what MUST keep flowing while the overlay animates.
        let n = f.frame_index();
        {
            let mut face = f.face(Face::Front);
            face.clear(Rgb565::new(0, 0, 4)).ok();
            let x = (n % 64) as i32;
            let bar = (0..64).map(|y| Pixel(Point::new(x, y), Rgb565::CSS_ORANGE));
            face.draw_iter(bar).ok();
        }

        // ── Input: Start toggles the modal menu on; B/Down/Up drive it.
        let input = f.input();
        let open = input.just_pressed(Button::Start);
        let close = input.just_pressed(Button::B);
        let down = input.just_pressed(Button::DPadDown);
        let up = input.just_pressed(Button::DPadUp);

        if open && self.layer.is_none() {
            match f.acquire_overlay(OverlayInputMode::Modal, Some(1)) {
                Ok(layer) => {
                    self.layer = Some(layer);
                    self.selection = 0;
                }
                Err(OverlayError::NotSupported) => {
                    if !self.warned_unsupported {
                        self.warned_unsupported = true;
                        eprintln!("overlay-menu: overlays unsupported on this backend; base only");
                    }
                }
                Err(e) => eprintln!("overlay-menu: acquire failed: {e}"),
            }
        }

        if let Some(layer) = self.layer {
            if close {
                if let Err(e) = f.release_overlay(layer) {
                    eprintln!("overlay-menu: release failed: {e}");
                }
                self.layer = None;
            } else {
                if down {
                    self.selection = (self.selection + 1) % 3;
                }
                if up {
                    self.selection = (self.selection + 2) % 3;
                }
                self.paint_menu();
                let buf = std::mem::take(&mut self.overlay_buf);
                match f.present_overlay(layer, &buf) {
                    Ok(()) => {}
                    // The daemon dismissed it between frames (also delivered to
                    // `on_overlay_dismissed`); stop presenting into it.
                    Err(OverlayError::Dismissed(_)) => self.layer = None,
                    Err(e) => {
                        eprintln!("overlay-menu: overlay present failed: {e}");
                        self.layer = None;
                    }
                }
                self.overlay_buf = buf;
            }
        }
    }

    fn on_overlay_dismissed(
        &mut self,
        _ctx: &mut Ctx<NoParams>,
        layer: u32,
        reason: OverlayDismissReason,
    ) {
        // The daemon took our overlay away (focus lost, blanked, or released):
        // stop presenting into it. An unrecognised token arrives as
        // `OverlayDismissReason::Unknown` — still stop.
        if self.layer == Some(layer) {
            self.layer = None;
            eprintln!("overlay-menu: overlay {layer} dismissed ({reason:?})");
        }
    }
}

#[cubekit::main(app = OverlayMenu)]
const fn info() -> AppInfo {
    AppInfo {
        name: "overlay-menu",
        display_name: "Overlay Menu",
        requires: Requires {
            inputs: &[Input::Joystick],
            sensors: &[],
            network: false,
        },
        overlay_provides: true,
        ..AppInfo::defaults()
    }
}
