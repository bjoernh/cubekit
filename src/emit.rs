//! Metadata emission (cubekit-spec §9.4): `schema.toml`, `manifest.toml`, and the
//! systemd network drop-in are generated FROM the app's `#[derive(Params)]` schema
//! and its `AppInfo`, never hand-maintained. The `#[cubekit::main]` macro invokes
//! these via the `--cubekit-emit-*` flags before constructing any backend/runtime.
//!
//! "Agree by construction" (cubekit-spec §9.4): emission goes through the same
//! `cube-config` types and serializers that the loaders consume, so the emitter
//! and loader cannot drift. `emit_schema` / `emit_manifest` build a
//! `cube_config::Schema` / `cube_config::Manifest` and delegate the TOML rendering
//! to `cube_config::schema_to_toml` / `cube_config::manifest_to_toml`.

use semver::{Version, VersionReq};

use cube_config::{
    AppSection, Manifest, ManifestCategory, OverlaySection, PowerSection, RequiresSection,
};

use crate::app::{AppInfo, Category, Input, Requires, Sensor};
use crate::params::Params;

/// The cubekit SDK version range emitted into `[requires] cubekit`. We emit the
/// crate's `MAJOR.MINOR`, which `VersionReq::parse` accepts as a caret-style
/// requirement (e.g. `"0.1"`).
fn cubekit_version_req() -> String {
    let full = env!("CARGO_PKG_VERSION");
    let mut parts = full.split('.');
    let major = parts.next().unwrap_or("0");
    let minor = parts.next().unwrap_or("0");
    format!("{major}.{minor}")
}

/// Lowercase manifest token for an [`Input`] (`[requires] inputs`).
fn input_token(input: Input) -> &'static str {
    match input {
        Input::Joystick => "joystick",
    }
}

/// Lowercase manifest token for a [`Sensor`] (`[requires] sensors`).
fn sensor_token(sensor: Sensor) -> &'static str {
    match sensor {
        Sensor::Imu => "imu",
    }
}

/// Map a cubekit [`Category`] to the manifest's [`ManifestCategory`] (`[app]
/// category`).
fn manifest_category(category: Category) -> ManifestCategory {
    match category {
        Category::Animation => ManifestCategory::Visualizer,
        Category::Game => ManifestCategory::Game,
        Category::Info => ManifestCategory::Utility,
    }
}

/// Emit `schema.toml` for `P` under `app` (the SDS §5.4 schema), parseable by
/// `cube_config::load_schema`.
#[must_use]
pub fn emit_schema<P: Params>(app: &str) -> String {
    // `schema()` is now an instance method (cubekit#10). The derived schema is
    // instance-independent, so a throwaway `P::default()` is enough to render it.
    cube_config::schema_to_toml(&P::default().schema(app))
}

/// Emit `manifest.toml` from `info` (cubekit fills `[requires] cubekit` with its
/// SDK version), parseable by `cube_config::load_manifest`.
#[must_use]
pub fn emit_manifest(info: &AppInfo) -> String {
    // `info.version` is a `&str` like "2.0.0"; emission must never panic, so an
    // unparseable version falls back to `0.0.0`.
    let version = Version::parse(info.version).unwrap_or_else(|_| Version::new(0, 0, 0));

    let Requires {
        inputs,
        sensors,
        network,
    } = info.requires;

    let manifest = Manifest {
        app: AppSection {
            name: info.name.to_owned(),
            display_name: info.display_name.to_owned(),
            version,
            category: manifest_category(info.category),
            icon: None,
            // App catalog metadata (SDS v7.1 §A1). Each is emitted only when the
            // app declares it; `manifest_to_toml` omits `None` fields.
            accent: info.accent,
            description: info.description.map(str::to_owned),
            preview: info.preview.map(str::to_owned),
            // The loader (`cube_config::load_manifest`) rejects players with
            // `min < 1` or `min > max` (SDS v7.1 §A1). Uphold that invariant by
            // construction so `load_manifest(emit_manifest(info))` never fails on
            // players bounds: surface author mistakes loudly in dev/test via a
            // `debug_assert!`, then normalize deterministically for release (the
            // emitter must never panic — cf. the version fallback above).
            players: info.players.map(|(min, max)| {
                debug_assert!(
                    min >= 1 && min <= max,
                    "AppInfo.players bounds invalid: min={min} max={max}; require 1 <= min <= max"
                );
                let min = min.max(1);
                let max = max.max(min);
                cube_config::Players { min, max }
            }),
        },
        requires: Some(RequiresSection {
            libcube: None,
            // cubekit fills its own SDK requirement; the helper yields a valid
            // caret requirement string, but fall back if it ever does not.
            cubekit: Some(VersionReq::parse(&cubekit_version_req()).unwrap_or(VersionReq::STAR)),
            cubego: None,
            inputs: inputs.iter().map(|i| input_token(*i).to_owned()).collect(),
            sensors: sensors
                .iter()
                .map(|s| sensor_token(*s).to_owned())
                .collect(),
            network,
        }),
        power: Some(PowerSection {
            idle_blank: info.idle_blank,
        }),
        // Emit `[overlay] provides = true` only when the app declares it, so
        // `cubed` grants the overlay capability (SDS v7 §5.13, R2.4/R5.3). Omit
        // the table otherwise (≡ `provides = false`).
        overlay: info
            .overlay_provides
            .then_some(OverlaySection { provides: true }),
    };

    cube_config::manifest_to_toml(&manifest)
}

/// The content of the systemd network drop-in (`50-network.conf`) for an app that
/// declares `[requires] network = true`.
const NETWORK_DROPIN: &str = "\
[Service]
# Generated by cubekit (do not edit). Grants outbound network for an app that
# declares [requires] network = true (cubekit-spec §9.4, SDS v6 §3).
IPAddressDeny=
IPAddressAllow=any
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
";

/// Emit the systemd network drop-in (`50-network.conf`) content when
/// `info.requires.network`, else `None` (cubekit-spec §9.4, SDS v6 §3).
#[must_use]
pub fn emit_network_dropin(info: &AppInfo) -> Option<String> {
    info.requires.network.then(|| NETWORK_DROPIN.to_owned())
}

/// If a `--cubekit-emit-{schema,manifest,systemd}` flag is present in the process
/// args, print the corresponding artifact to stdout and return `true` (the caller
/// must exit before constructing any backend). Otherwise return `false`.
///
/// This is the §9.4 ordering guarantee: emission happens before any backend,
/// runtime, or app construction.
#[must_use]
pub fn run_emit_if_requested<P: Params>(info: &AppInfo) -> bool {
    for arg in std::env::args() {
        match arg.as_str() {
            "--cubekit-emit-schema" => {
                print!("{}", emit_schema::<P>(info.name));
                return true;
            }
            "--cubekit-emit-manifest" => {
                print!("{}", emit_manifest(info));
                return true;
            }
            "--cubekit-emit-systemd" => {
                // No drop-in is emitted for an app that doesn't need network;
                // print nothing but still treat the flag as handled.
                if let Some(content) = emit_network_dropin(info) {
                    print!("{content}");
                }
                return true;
            }
            _ => {}
        }
    }
    false
}
