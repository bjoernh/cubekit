//! cubekit: Rust-native app SDK for LED Cube 2.0 (v6-only).
//!
//! cubekit gives apps a small, batteries-included runtime on top of `cubed`'s control
//! protocol: parameter declaration and persistence, 2D/3D rendering helpers, an embedded
//! tokio runtime, a run-state machine, joystick input, and a fallback desktop backend for
//! development off-cube.
//!
//! This crate is currently a scaffold; functional modules are added in later phases.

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
pub mod imu;
pub mod input;
pub mod params;
pub mod persistence;
pub mod render;
pub mod run;
pub mod runtime;
pub mod topo;

pub use app::{run_app, run_with_backend, App, AppInfo, Ctx, Frame};
pub use backend::OverlayError;
pub use cubekit_macros::{main, ParamEnum, Params};

// The compositor overlay + transition wire vocabulary (SDS v7 §5.13, §6.1),
// re-exported at the crate root so apps use `cubekit::TransitionKind` etc.
// directly instead of the `__private`-only path (R5.4).
pub use cube_proto::event::OverlayDismissReason;
pub use cube_proto::{OverlayInputMode, TransitionKind, TransitionSpec};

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
