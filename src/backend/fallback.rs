//! The fallback backend (cubekit-spec §4.3): a `winit` + `softbuffer` desktop
//! window that shows the unwrapped 384×64 strip at an integer scale, so
//! `git clone && cargo run` shows pixels with no cubed, no DRM, no Pi.
//!
//! All `winit` / `softbuffer` usage is confined to this file so that
//! `--no-default-features` (no `fallback`) still builds the rest of the crate.
//! The loop integrates winit via [`pump_app_events`] (poll mode) rather than
//! `run_app`, so the [`Backend`] trait keeps control of the thread each
//! iteration.
//!
//! Keyboard input maps through [`crate::input::map_key`] to the shared
//! [`crate::input::Joystick`]. Three function keys simulate lifecycle without a
//! cube: `F1` toggles the face-boundary overlay, `F2` toggles focus
//! (lost/gained), `F3` toggles blank/wake — surfaced as [`Event`]s.
//!
//! The committed Phase 9 unit tests drive a scripted headless backend, so this
//! file is glue, not exercised by the unit gate. Headless limitation: opening a
//! window needs a display server; on a truly headless host
//! [`FallbackBackend::new`] returns an error (the caller falls back / reports).

use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::RgbColor;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::platform::pump_events::{EventLoopExtPumpEvents, PumpStatus};
use winit::window::{Window, WindowId};

use crate::input::{RawEvent, map_key};
use crate::render::Strip;
use crate::run::Event;
use crate::topo::{STRIP_HEIGHT, STRIP_WIDTH};

/// Default integer scale factor for the window (each strip pixel → N×N).
const DEFAULT_SCALE: u32 = 8;

/// The winit/softbuffer fallback backend.
pub struct FallbackBackend {
    event_loop: EventLoop<()>,
    app: WindowApp,
    last_frame: Instant,
    /// Whether a stop event has already been synthesized from a window close.
    emitted_stop: bool,
}

/// The winit `ApplicationHandler` half: owns the window + softbuffer surface and
/// accumulates events/input for the backend to drain.
#[allow(
    clippy::struct_excessive_bools,
    reason = "these are independent simulated lifecycle toggles, not a config record"
)]
struct WindowApp {
    title: String,
    scale: u32,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    /// The most recently presented strip, kept so redraw requests can repaint.
    last_strip: Vec<u32>,
    /// Pending lifecycle events for `poll_events`.
    events: Vec<Event>,
    /// Pending input events for `poll_input`.
    input: Vec<RawEvent>,
    /// Simulated focus / power / overlay toggles.
    focused: bool,
    blanked: bool,
    overlay: bool,
    /// Set when the OS asked us to close (mapped to a stop).
    close_requested: bool,
}

impl FallbackBackend {
    /// Open the fallback window at the default scale.
    pub fn new(title: &str) -> anyhow::Result<Self> {
        Self::with_scale(title, DEFAULT_SCALE)
    }

    /// Open the fallback window at an explicit integer scale.
    pub fn with_scale(title: &str, scale: u32) -> anyhow::Result<Self> {
        let event_loop = EventLoop::new()
            .map_err(|e| anyhow::anyhow!("fallback: cannot create winit event loop: {e}"))?;
        let app = WindowApp {
            title: title.to_owned(),
            scale: scale.max(1),
            window: None,
            surface: None,
            last_strip: vec![0u32; (STRIP_WIDTH * STRIP_HEIGHT) as usize],
            events: Vec::new(),
            input: Vec::new(),
            focused: true,
            blanked: false,
            overlay: false,
            close_requested: false,
        };
        Ok(Self {
            event_loop,
            app,
            last_frame: Instant::now(),
            emitted_stop: false,
        })
    }

    /// Pump pending winit events into the app's buffers (non-blocking).
    fn pump(&mut self) {
        let status = self
            .event_loop
            .pump_app_events(Some(Duration::ZERO), &mut self.app);
        if let PumpStatus::Exit(_) = status {
            self.app.close_requested = true;
        }
        if self.app.close_requested && !self.emitted_stop {
            self.app.events.push(Event::Sigterm);
            self.emitted_stop = true;
        }
    }
}

impl super::Backend for FallbackBackend {
    fn poll_events(&mut self) -> Vec<Event> {
        self.pump();
        std::mem::take(&mut self.app.events)
    }

    fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
        // The keyboard is a single, player-0 source.
        std::mem::take(&mut self.app.input)
            .into_iter()
            .map(|raw| (0, raw))
            .collect()
    }

    fn present(&mut self, strip: &Strip) {
        self.app.store_strip(strip);
        self.app.redraw();
    }

    fn wait_next(&mut self, fps: f32, _running: bool) {
        // Simulated vblank: sleep until the frame period elapses since the last
        // present. No busy-wait.
        let fps = if fps.is_finite() && fps > 0.0 {
            fps
        } else {
            30.0
        };
        let period = Duration::from_secs_f32(1.0 / fps);
        let elapsed = self.last_frame.elapsed();
        if let Some(remaining) = period.checked_sub(elapsed)
            && !remaining.is_zero()
        {
            std::thread::sleep(remaining);
        }
        self.last_frame = Instant::now();
        // Keep the window responsive even when no present happened this tick.
        self.pump();
    }

    fn wants_admin_socket(&self) -> bool {
        // No `cubed` in fallback mode, so the SDK hosts the admin socket itself
        // (cubekit-spec §4.3, §10) so `cubectl`/MIDI can still tweak params.
        true
    }
}

impl WindowApp {
    /// Convert + store the strip as ARGB for the softbuffer surface.
    fn store_strip(&mut self, strip: &Strip) {
        for (dst, src) in self.last_strip.iter_mut().zip(strip.pixels()) {
            *dst = rgb565_to_argb(*src);
        }
        if self.overlay {
            self.draw_overlay();
        }
    }

    /// Overlay 1px face boundaries (every 64 columns) in dim grey.
    fn draw_overlay(&mut self) {
        let grey = 0x0040_4040u32;
        for face in 1..6 {
            let x = face * 64;
            if x < STRIP_WIDTH {
                for y in 0..STRIP_HEIGHT {
                    self.last_strip[(y * STRIP_WIDTH + x) as usize] = grey;
                }
            }
        }
    }

    /// Blit the stored strip to the window, scaled by integer nearest-neighbour.
    fn redraw(&mut self) {
        let (Some(window), Some(surface)) = (self.window.as_ref(), self.surface.as_mut()) else {
            return;
        };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };
        let win_w = size.width;
        let win_h = size.height;
        for wy in 0..win_h {
            let sy = (wy / self.scale).min(STRIP_HEIGHT - 1);
            for wx in 0..win_w {
                let sx = (wx / self.scale).min(STRIP_WIDTH - 1);
                buffer[(wy * win_w + wx) as usize] =
                    self.last_strip[(sy * STRIP_WIDTH + sx) as usize];
            }
        }
        let _ = buffer.present();
    }

    /// Translate a key press/release into lifecycle or input events.
    fn handle_key(&mut self, key: &KeyEvent) {
        let pressed = key.state == ElementState::Pressed;
        match &key.logical_key {
            Key::Named(NamedKey::F1) => {
                if pressed {
                    self.overlay = !self.overlay;
                }
            }
            Key::Named(NamedKey::F2) => {
                if pressed {
                    self.focused = !self.focused;
                    self.events.push(if self.focused {
                        Event::FocusGained
                    } else {
                        Event::FocusLost
                    });
                }
            }
            Key::Named(NamedKey::F3) => {
                if pressed {
                    self.blanked = !self.blanked;
                    self.events.push(if self.blanked {
                        Event::PowerBlanked
                    } else {
                        Event::PowerActive
                    });
                }
            }
            other => {
                if let Some(name) = key_name(other)
                    && let Some(raw) = map_key(name, pressed)
                {
                    self.input.push(raw);
                }
            }
        }
    }
}

impl ApplicationHandler for WindowApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let logical = LogicalSize::new(STRIP_WIDTH * self.scale, STRIP_HEIGHT * self.scale);
        let attrs = Window::default_attributes()
            .with_title(self.title.clone())
            .with_inner_size(logical);
        let Ok(window) = event_loop.create_window(attrs) else {
            return;
        };
        let window = Rc::new(window);
        if let Ok(context) = softbuffer::Context::new(window.clone())
            && let Ok(surface) = softbuffer::Surface::new(&context, window.clone())
        {
            self.surface = Some(surface);
        }
        self.window = Some(window);
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.close_requested = true;
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.handle_key(&event);
            }
            WindowEvent::RedrawRequested => {
                self.redraw();
            }
            _ => {}
        }
    }
}

/// Map a winit logical key to the key names understood by [`map_key`].
fn key_name(key: &Key) -> Option<&'static str> {
    match key {
        Key::Named(NamedKey::ArrowUp) => Some("up"),
        Key::Named(NamedKey::ArrowDown) => Some("down"),
        Key::Named(NamedKey::ArrowLeft) => Some("left"),
        Key::Named(NamedKey::ArrowRight) => Some("right"),
        Key::Named(NamedKey::Enter) => Some("enter"),
        Key::Named(NamedKey::Shift) => Some("shift"),
        Key::Character(s) => match s.as_str() {
            "w" | "W" => Some("w"),
            "a" | "A" => Some("a"),
            "s" | "S" => Some("s"),
            "d" | "D" => Some("d"),
            "z" | "Z" => Some("z"),
            "x" | "X" => Some("x"),
            _ => None,
        },
        _ => None,
    }
}

/// Convert an `Rgb565` pixel to a 0x00RRGGBB ARGB word for softbuffer.
fn rgb565_to_argb(c: Rgb565) -> u32 {
    // Expand 5/6/5-bit channels to 8 bits.
    let r = (u32::from(c.r()) * 255 + 15) / 31;
    let g = (u32::from(c.g()) * 255 + 31) / 63;
    let b = (u32::from(c.b()) * 255 + 15) / 31;
    (r << 16) | (g << 8) | b
}
