//! cubekit: Rust-native app SDK for LED Cube 2.0 (v6-only).
//!
//! cubekit gives apps a small, batteries-included runtime on top of `cubed`'s control
//! protocol: parameter declaration and persistence, 2D/3D rendering helpers, an embedded
//! tokio runtime, a run-state machine, joystick input, and a fallback desktop backend for
//! development off-cube.
//!
//! This crate is currently a scaffold; functional modules are added in later phases.

pub mod adminsock;
pub mod app;
pub mod backend;
pub mod emit;
pub mod input;
pub mod params;
pub mod persistence;
pub mod render;
pub mod run;
pub mod runtime;
pub mod topo;

pub use app::{run_app, run_with_backend, App, AppInfo, Ctx, Frame};
pub use cubekit_macros::{ParamEnum, Params};
// `pub use cubekit_macros::main;` is added by Phase 11 green when the macro exists.

/// Implementation details used by the derive macros. Not part of the public API.
#[doc(hidden)]
pub mod __private {
    pub use indexmap::IndexMap;
}

#[cfg(test)]
mod tests {
    #[test]
    fn scaffold_smoke() {
        assert_eq!(2 + 2, 4);
    }
}
