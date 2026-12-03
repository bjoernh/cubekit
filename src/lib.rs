//! cubekit: Rust-native app SDK for LED Cube 2.0 (v6-only).
//!
//! cubekit gives apps a small, batteries-included runtime on top of `cubed`'s control
//! protocol: parameter declaration and persistence, 2D/3D rendering helpers, an embedded
//! tokio runtime, a run-state machine, joystick input, and a fallback desktop backend for
//! development off-cube.

// Lets the `#[derive(Params)]` / `#[derive(ParamEnum)]` macros' `::cubekit::…`
// paths resolve when the derive is used *inside* this crate (the macros target
// external app crates, where `::cubekit` is the SDK dependency).
extern crate self as cubekit;

pub mod adminsock;
pub mod app;
#[cfg(feature = "audio")]
pub mod audio;
pub mod backend;
pub mod emit;
pub mod game;
pub mod imu;
pub mod input;
pub mod math;
pub mod noise;
pub mod params;
pub mod persistence;
pub mod render;
pub mod rng;
pub mod run;
pub mod runtime;
pub mod time;
pub mod topo;

pub use app::{App, AppInfo, Ctx, Frame, run_app, run_with_backend, run_with_backend_seeded};
pub use backend::OverlayError;
pub use cubekit_macros::{ParamEnum, Params, main};

// The compositor overlay + transition wire vocabulary (SDS v7 §5.13, §6.1),
// re-exported at the crate root so apps use `cubekit::TransitionKind` etc.
// directly instead of the `__private`-only path (R5.4).
pub use cube_proto::event::OverlayDismissReason;
pub use cube_proto::{OverlayInputMode, TransitionKind, TransitionSpec};

/// The closed, core-owned accent palette — the element type of
/// [`AppInfo::accent`](app::AppInfo) (cubekit#10, deliverable C6).
///
/// Re-exported at the crate root so apps name a variant as `cubekit::Accent::Cyan`
/// and depend only on `cubekit`, never on the transitive `cube-config` crate. This
/// replaces the doc-hidden [`__private::cube_config::Accent`] incantation Pongcube
/// reached for (`cubekit::__private::cube_config::Accent::Cyan`); both paths name
/// the very same type.
pub use cube_config::Accent;

/// Implementation details used by the derive macros. Not part of the public API.
///
/// The `#[derive(Params)]` / `#[derive(ParamEnum)]` macros reference these
/// re-exports (e.g. `::cubekit::__private::cube_proto`) rather than bare
/// `::cube_proto` / `::cube_config` paths, so an app crate that derives `Params`
/// does NOT need to depend on the SDK's transitive `cube-proto` / `cube-config`
/// crates directly — depending on `cubekit` is enough.
#[doc(hidden)]
pub mod __private {
    pub use cube_config;
    pub use cube_proto;
    pub use indexmap::IndexMap;
}

#[cfg(test)]
mod tests {
    #[test]
    fn scaffold_smoke() {
        assert_eq!(2 + 2, 4);
    }
}
