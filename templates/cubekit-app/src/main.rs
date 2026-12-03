//! A minimal cubekit application — the starting point new Cube 2.0 apps copy.
//!
//! It draws a per-face label and exposes one tunable parameter, demonstrating
//! the `#[derive(Params)]` schema, the `App` trait, and the `#[cubekit::main]`
//! entry point. `#[cubekit::main]` also wires the `--cubekit-emit-{schema,
//! manifest,systemd}` flags the Debian packaging uses to generate metadata on
//! the build host (see `debian/rules`).
//!
//! Run it on your laptop with no cube attached (the fallback backend opens a
//! window):
//!
//! ```sh
//! cargo run
//! ```

use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::FONT_6X10;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::text::Text;

use cubekit::app::{App, AppInfo, Ctx, Frame};
use cubekit::topo::Face;

/// The app's tunable parameters (cubekit-spec §9.1). The derive emits a
/// `schema.toml` and seeds defaults on every backend.
#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct TemplateParams {
    /// Text brightness, 0.1–1.0.
    #[param(default = 1.0, min = 0.1, max = 1.0)]
    brightness: f32,
}

struct TemplateApp;

impl App for TemplateApp {
    type Params = TemplateParams;

    fn init(_ctx: &mut Ctx<TemplateParams>) -> anyhow::Result<Self> {
        Ok(TemplateApp)
    }

    fn frame(&mut self, f: &mut Frame<TemplateParams>) {
        let brightness = f.params().brightness.clamp(0.1, 1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let g = (63.0 * brightness).round() as u8;
        let fg = Rgb565::new(0, g, 0);

        let mut face = f.face(Face::Front);
        face.clear(Rgb565::BLACK).ok();
        let style = MonoTextStyle::new(&FONT_6X10, fg);
        Text::new("hello cube", Point::new(2, 20), style).draw(&mut face).ok();
    }
}

#[cubekit::main(app = TemplateApp)]
const fn info() -> AppInfo {
    AppInfo {
        name: "cube-app-template",
        display_name: "Cube App Template",
        // The manifest version shown to cubed and the companion; keep it in
        // step with Cargo.toml (and debian/changelog) automatically.
        version: env!("CARGO_PKG_VERSION"),
        // Set `requires: Requires { network: true, .. }` to have the packaging
        // emit and install the systemd network drop-in automatically.
        ..AppInfo::defaults()
    }
}
