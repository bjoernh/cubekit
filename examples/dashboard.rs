//! `dashboard` — the Phase 12 / K1 example (cubekit-spec §13): a small
//! "system stats" dashboard that exercises params, a polled [`Resource`],
//! drawing via `embedded-graphics`, toasts, and `idle_blank`.
//!
//! Run with `cargo run --example dashboard` (needs a display; the fallback
//! backend opens a window). `F1`/`F2`/`F3` simulate the overlay / focus /
//! blank toggles (see [`cubekit::backend::fallback`]).

use std::time::Duration;

use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::FONT_6X10;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::text::Text;

use cubekit::app::{App, AppInfo, Ctx, Frame};
use cubekit::params::ParamEnum;
use cubekit::render::{Priority, Toast};
use cubekit::topo::Face;

/// Which color theme the dashboard draws in.
#[derive(Clone, Copy, PartialEq, Eq, Debug, cubekit::ParamEnum)]
enum Theme {
    Mono,
    Fire,
    Ocean,
}

/// The dashboard's tunable parameters (cubekit-spec §9.1).
#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct DashboardParams {
    /// Color theme for the readout.
    #[param(default = Theme::Mono)]
    theme: Theme,

    /// Display brightness multiplier for the drawn text.
    #[param(default = 1.0, min = 0.1, max = 1.0)]
    brightness: f32,

    /// How often (in seconds) the fake "load" stat is refreshed.
    #[param(default = 2, min = 1, max = 60)]
    poll_secs: u32,
}

/// A fake system stat fetched periodically by a [`cubekit::runtime::Resource`].
struct LoadStat {
    /// A monotonically increasing sample counter (stands in for "load").
    sample: u64,
}

/// The dashboard app: a front-face readout of the polled stat plus the current
/// theme and brightness, with an occasional toast when the sample updates.
struct Dashboard {
    load: cubekit::runtime::Resource<LoadStat>,
    last_sample_seen: u64,
}

impl App for Dashboard {
    type Params = DashboardParams;

    fn init(ctx: &mut Ctx<DashboardParams>) -> anyhow::Result<Self> {
        let poll_secs = u64::from(ctx.params().snapshot().params.poll_secs);

        // A recurring "fetch" that just counts how many times it has run; a
        // real app would hit a sensor, an HTTP endpoint, etc. (cubekit-spec
        // §7.3 resources).
        let load = ctx.resource(Duration::from_secs(poll_secs.max(1)), None, || async {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let sample = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            Ok::<_, anyhow::Error>(LoadStat { sample })
        });

        Ok(Self {
            load,
            last_sample_seen: 0,
        })
    }

    fn frame(&mut self, f: &mut Frame<DashboardParams>) {
        let params = f.params().clone();

        let fg = theme_color(params.theme, params.brightness);

        // Toast once when a new sample arrives.
        if let Some(stat) = self.load.get()
            && stat.sample != self.last_sample_seen
        {
            self.last_sample_seen = stat.sample;
            f.toast(
                Toast::banner(format!("sample #{}", stat.sample))
                    .priority(Priority::Low)
                    .for_secs(2),
            );
        }

        let sample = self.load.get().map_or(0, |s| s.sample);
        let frame_index = f.frame_index();

        // Clear and draw a small readout on the front face.
        let mut face = f.face(Face::Front);
        face.clear(Rgb565::BLACK).ok();

        let style = MonoTextStyle::new(&FONT_6X10, fg);
        let theme_line = format!("theme {}", params.theme.as_param_str());
        let sample_line = format!("load  {sample}");
        let frame_line = format!("frame {frame_index}");

        Text::new(&theme_line, Point::new(2, 10), style)
            .draw(&mut face)
            .ok();
        Text::new(&sample_line, Point::new(2, 24), style)
            .draw(&mut face)
            .ok();
        Text::new(&frame_line, Point::new(2, 38), style)
            .draw(&mut face)
            .ok();
    }
}

/// Map the theme + brightness param pair to a foreground color.
fn theme_color(theme: Theme, brightness: f32) -> Rgb565 {
    let scale = brightness.clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let chan = |max: u8| -> u8 { (f32::from(max) * scale).round() as u8 };
    match theme {
        Theme::Mono => Rgb565::new(chan(31), chan(63), chan(31)),
        Theme::Fire => Rgb565::new(chan(31), chan(20), 0),
        Theme::Ocean => Rgb565::new(0, chan(40), chan(31)),
    }
}

#[cubekit::main(app = Dashboard)]
const fn info() -> AppInfo {
    AppInfo {
        name: "dashboard",
        display_name: "Dashboard",
        idle_blank: true,
        ..AppInfo::defaults()
    }
}
