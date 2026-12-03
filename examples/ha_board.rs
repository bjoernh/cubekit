//! `ha-board` — a home-automation status board (cubekit-spec §13): the full
//! "real app" archetype. It polls two background [`Resource`]s (standing in for
//! networked sensors), draws their state on the front face, toasts on change,
//! opts into idle-blanking, and — crucially — declares `[requires] network =
//! true`, which makes its emitted `manifest.toml` drive the systemd network
//! drop-in (cubekit-spec §9.4). This is the example that exercises the drop-in
//! emission end to end.
//!
//! Run with `cargo run --example ha_board`. Emit its metadata with
//! `cargo run --example ha_board -- --cubekit-emit-manifest`.

use std::time::Duration;

use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::FONT_6X10;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use embedded_graphics::text::Text;

use cubekit::app::{App, AppInfo, Ctx, Frame};
use cubekit::render::{Priority, Toast};
use cubekit::runtime::Resource;
use cubekit::topo::Face;

/// A polled sensor reading (a fake one — a real board would hit an HTTP/MQTT
/// endpoint over the network its manifest grants it).
struct Reading {
    /// Temperature in °C, oscillating so the display visibly moves.
    temp_c: f32,
    /// Whether presence is detected (toggles on each poll).
    presence: bool,
    /// Monotonic sample counter.
    sample: u64,
}

/// The board app.
struct HaBoard {
    sensor: Resource<Reading>,
    last_presence: bool,
    seeded: bool,
}

impl App for HaBoard {
    type Params = HaBoardParams;

    fn init(ctx: &mut Ctx<HaBoardParams>) -> anyhow::Result<Self> {
        let poll = u64::from(ctx.params().snapshot().params.poll_secs.max(1));
        let sensor = ctx.resource(Duration::from_secs(poll), None, || async {
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let sample = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            // A deterministic oscillation so the readout animates without a clock.
            #[allow(clippy::cast_precision_loss, reason = "sample is small")]
            let temp_c = 20.0 + ((sample % 12) as f32) * 0.5;
            Ok::<_, anyhow::Error>(Reading {
                temp_c,
                presence: sample.is_multiple_of(2),
                sample,
            })
        });
        Ok(Self {
            sensor,
            last_presence: false,
            seeded: false,
        })
    }

    fn frame(&mut self, f: &mut Frame<HaBoardParams>) {
        let params = f.params().clone();

        // Toast when presence flips (skip the very first sample so we don't toast
        // on startup).
        if let Some(r) = self.sensor.get() {
            if self.seeded && r.presence != self.last_presence {
                let msg = if r.presence {
                    "presence detected"
                } else {
                    "room empty"
                };
                f.toast(Toast::banner(msg).priority(Priority::Normal).for_secs(2));
            }
            self.last_presence = r.presence;
            self.seeded = true;
        }

        let (temp, presence, sample) = self
            .sensor
            .get()
            .map_or((0.0, false, 0), |r| (r.temp_c, r.presence, r.sample));

        let accent = if presence {
            Rgb565::GREEN
        } else {
            Rgb565::CSS_DIM_GRAY
        };

        let mut face = f.face(Face::Front);
        face.clear(Rgb565::BLACK).ok();

        let style = MonoTextStyle::new(&FONT_6X10, Rgb565::WHITE);
        let temp_line = format!("temp {temp:.1}C");
        let pres_line = format!("pres {}", if presence { "yes" } else { "no" });
        let poll_line = format!("poll {}s #{sample}", params.poll_secs);
        Text::new(&temp_line, Point::new(2, 10), style)
            .draw(&mut face)
            .ok();
        Text::new(&pres_line, Point::new(2, 24), style)
            .draw(&mut face)
            .ok();
        Text::new(&poll_line, Point::new(2, 38), style)
            .draw(&mut face)
            .ok();

        // A presence accent bar along the bottom.
        Rectangle::new(Point::new(0, 60), Size::new(64, 4))
            .into_styled(PrimitiveStyle::with_fill(accent))
            .draw(&mut face)
            .ok();
    }
}

/// Tunables (cubekit-spec §9.1).
#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct HaBoardParams {
    /// Sensor poll interval in seconds.
    #[param(default = 3, min = 1, max = 120)]
    poll_secs: u32,
}

#[cubekit::main(app = HaBoard)]
const fn info() -> AppInfo {
    use cubekit::app::{Category, Requires};
    AppInfo {
        name: "ha-board",
        display_name: "HA Board",
        category: Category::Info,
        idle_blank: true,
        // The defining feature: this app needs outbound network, so its manifest
        // grants it and the packaging emits the systemd network drop-in.
        requires: Requires {
            inputs: &[],
            sensors: &[],
            network: true,
        },
        ..AppInfo::defaults()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use cubekit::backend::Backend;
    use cubekit::input::RawEvent;
    use cubekit::render::Strip;
    use cubekit::run::Event;

    #[test]
    fn emits_a_manifest_that_grants_network_and_parses_back() {
        // The board's whole point: its manifest declares network, and the
        // emission round-trips through cube-config's loader (the §9.4 contract).
        let manifest = cubekit::emit::emit_manifest(&info());
        assert!(
            manifest.contains("network = true"),
            "manifest grants network:\n{manifest}"
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.toml");
        std::fs::write(&path, &manifest).unwrap();
        let loaded =
            cube_config::load_manifest(&path).expect("emitted manifest parses via cube-config");
        let requires = loaded.requires.expect("manifest has a [requires] section");
        assert!(requires.network, "loaded manifest still grants network");
        assert!(
            requires.cubekit.is_some(),
            "manifest declares the cubekit SDK requirement"
        );
    }

    #[test]
    fn network_app_emits_a_systemd_dropin() {
        let dropin =
            cubekit::emit::emit_network_dropin(&info()).expect("a network app emits a drop-in");
        assert!(
            dropin.contains("IPAddressAllow=any"),
            "the drop-in opens outbound network"
        );
    }

    /// A headless backend that runs `frames` iterations then asks to stop.
    struct Scripted {
        frames_left: u32,
        primed: bool,
        pending_accept: bool,
    }
    impl Backend for Scripted {
        fn poll_events(&mut self) -> Vec<Event> {
            if self.pending_accept {
                self.pending_accept = false;
                return vec![Event::PresentAccepted];
            }
            if self.frames_left == 0 {
                return vec![Event::Sigterm];
            }
            Vec::new()
        }
        fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
            Vec::new()
        }
        fn present(&mut self, _strip: &Strip) {
            self.frames_left = self.frames_left.saturating_sub(1);
            if !self.primed {
                self.primed = true;
                self.pending_accept = true;
            }
        }
        fn wait_next(&mut self, _fps: f32, _running: bool) {}
    }

    #[test]
    fn runs_through_the_loop_without_panicking() {
        let info = AppInfo {
            name: "ha-board",
            ..AppInfo::defaults()
        };
        let backend = Scripted {
            frames_left: 20,
            primed: false,
            pending_accept: false,
        };
        cubekit::app::run_with_backend::<HaBoard, _>(info, backend).unwrap();
    }
}
