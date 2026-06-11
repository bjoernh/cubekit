//! Metadata emission (cubekit-spec §9.4): `schema.toml`, `manifest.toml`, and the
//! systemd network drop-in are generated FROM the app's `#[derive(Params)]` schema
//! and its `AppInfo`, never hand-maintained. The `#[cubekit::main]` macro invokes
//! these via the `--cubekit-emit-*` flags before constructing any backend/runtime.
//!
//! Deviation (cubekit-spec §9.4 "agree by construction"): `cube-config`'s manifest
//! structs derive only `Deserialize`, so we serialize the TOML here with a small
//! local writer rather than round-tripping through `cube-config` types. The output
//! is verified to parse back via `cube-config`'s loaders. `// TODO(core-serialize)`:
//! delete this writer once the core structs derive `Serialize`.
//!
//! Phase 11 skeleton: signatures pinned; logic is `todo!()` and filled by green.

use crate::app::AppInfo;
use crate::params::Params;

/// Emit `schema.toml` for `P` under `app` (the SDS §5.4 schema), parseable by
/// `cube_config::load_schema`.
#[must_use]
pub fn emit_schema<P: Params>(_app: &str) -> String {
    todo!("Phase 11 green: serialize P::schema(app) to schema.toml")
}

/// Emit `manifest.toml` from `info` (cubekit fills `[requires] cubekit` with its
/// SDK version), parseable by `cube_config::load_manifest`.
#[must_use]
pub fn emit_manifest(_info: &AppInfo) -> String {
    todo!("Phase 11 green: serialize AppInfo to manifest.toml")
}

/// Emit the systemd network drop-in (`50-network.conf`) content when
/// `info.requires.network`, else `None` (cubekit-spec §9.4, SDS v6 §3).
#[must_use]
pub fn emit_network_dropin(_info: &AppInfo) -> Option<String> {
    todo!("Phase 11 green: Some(50-network.conf) iff requires.network")
}

/// If a `--cubekit-emit-{schema,manifest,systemd}` flag is present in the process
/// args, print the corresponding artifact to stdout and return `true` (the caller
/// must exit before constructing any backend). Otherwise return `false`.
#[must_use]
pub fn run_emit_if_requested<P: Params>(_info: &AppInfo) -> bool {
    todo!("Phase 11 green: scan args, print artifact, return true if handled")
}
