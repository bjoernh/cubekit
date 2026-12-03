//! `lifecycle-probe` — a diagnostic app that logs every lifecycle hook with a
//! millisecond timestamp, used to validate the K4 acceptance against real
//! `cubed` (cubekit-spec §13 K4): `on_pause` / `on_resume` / `on_stop` firing on
//! focus switches and blank/wake, and the shutdown budget (signal → exit).
//!
//! It draws a per-face counter so it is visibly present, and prints
//! `PROBE <event>` lines to stderr that the acceptance harness greps.

use std::time::Instant;

use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::FONT_6X10;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::text::Text;

use cubekit::app::{App, AppInfo, Ctx, Frame};
use cubekit::runtime::PauseCauses;
use cubekit::topo::Face;

struct Probe {
    start: Instant,
}

impl Probe {
    fn ms(&self) -> u128 {
        self.start.elapsed().as_millis()
    }
}

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct NoParams {}

impl App for Probe {
    type Params = NoParams;

    fn init(_ctx: &mut Ctx<NoParams>) -> anyhow::Result<Self> {
        let p = Probe {
            start: Instant::now(),
        };
        eprintln!("PROBE init t={}", p.ms());
        Ok(p)
    }

    fn frame(&mut self, f: &mut Frame<NoParams>) {
        let n = f.frame_index();
        let mut face = f.face(Face::Front);
        face.clear(Rgb565::BLACK).ok();
        let style = MonoTextStyle::new(&FONT_6X10, Rgb565::CSS_ORANGE);
        let line = format!("probe {n}");
        Text::new(&line, Point::new(2, 20), style)
            .draw(&mut face)
            .ok();
    }

    fn on_pause(&mut self, _ctx: &mut Ctx<NoParams>, causes: PauseCauses) {
        eprintln!("PROBE on_pause causes={causes:?} t={}", self.ms());
    }

    fn on_resume(&mut self, _ctx: &mut Ctx<NoParams>) {
        eprintln!("PROBE on_resume t={}", self.ms());
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<NoParams>) {
        eprintln!("PROBE on_stop t={}", self.ms());
    }
}

#[cubekit::main(app = Probe)]
const fn info() -> AppInfo {
    AppInfo {
        name: "lcprobe",
        display_name: "LC Probe",
        ..AppInfo::defaults()
    }
}
