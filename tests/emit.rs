//! Phase 11 red tests for metadata emission (cubekit-spec §9.4). Emitted TOML is
//! verified by round-tripping through the `cube-config` loaders (the
//! "agree by construction" promise), plus a golden for the network drop-in.

use cube_config::Accent;
use cubekit::app::{AppInfo, Category, Input, Requires, Sensor};
use cubekit::emit::{emit_manifest, emit_network_dropin, emit_schema};

#[derive(Clone, Copy, PartialEq, Eq, Debug, cubekit::ParamEnum)]
pub enum Mode {
    Calm,
    Wild,
}

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 3)]
pub struct Cfg {
    /// Number of grains.
    #[param(default = 4000, min = 100, max = 20_000, step = 100, group = "sim")]
    pub particles: u32,
    #[param(default = Mode::Calm)]
    pub mode: Mode,
}

fn net_app() -> AppInfo {
    AppInfo {
        name: "voxel-sand",
        display_name: "Voxel Sand",
        version: "2.0.0",
        category: Category::Animation,
        idle_blank: true,
        requires: Requires {
            inputs: &[Input::Joystick],
            sensors: &[Sensor::Imu],
            network: true,
        },
        ..AppInfo::defaults()
    }
}

/// An app that declares the SDS v7.1 §A1 catalog metadata (accent, description,
/// preview, players).
fn catalog_app() -> AppInfo {
    AppInfo {
        name: "snake",
        display_name: "Snake",
        version: "2.0.0",
        category: Category::Game,
        accent: Some(Accent::Green),
        description: Some("Classic snake, six faces"),
        preview: Some("preview.gif"),
        players: Some((1, 2)),
        ..AppInfo::defaults()
    }
}

/// An app declaring `players` with the given bounds (F2 emitter-loader invariant).
fn players_app(players: (u32, u32)) -> AppInfo {
    AppInfo {
        name: "players-app",
        display_name: "Players App",
        version: "2.0.0",
        category: Category::Game,
        players: Some(players),
        ..AppInfo::defaults()
    }
}

/// Emit a manifest and load it back through `cube_config`, returning the parsed
/// `(min, max)` players tuple (the loader would reject invalid bounds).
fn roundtrip_players(info: &AppInfo) -> Option<(u32, u32)> {
    let toml = emit_manifest(info);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("manifest.toml");
    std::fs::write(&path, &toml).unwrap();
    let m = cube_config::load_manifest(&path).expect("emitted manifest must load");
    m.app.players.map(|p| (p.min, p.max))
}

#[test]
fn manifest_roundtrips_through_cube_config() {
    let toml = emit_manifest(&net_app());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("manifest.toml");
    std::fs::write(&path, &toml).unwrap();

    let m = cube_config::load_manifest(&path).expect("emitted manifest must parse");
    assert_eq!(m.app.name, "voxel-sand");
    assert_eq!(m.app.version.to_string(), "2.0.0");
    let req = m.requires.expect("requires section");
    assert!(req.network, "network capability preserved");
    assert!(req.cubekit.is_some(), "cubekit SDK version filled in");
    assert!(req.libcube.is_none(), "exactly one of libcube/cubekit");
    assert!(req.inputs.iter().any(|i| i == "joystick"));
    assert!(req.sensors.iter().any(|s| s == "imu"));
    assert!(
        m.power.expect("power section").idle_blank,
        "idle_blank preserved"
    );
}

#[test]
fn catalog_metadata_renders_and_roundtrips() {
    let toml = emit_manifest(&catalog_app());

    // The four §A1 fields render in the emitted TOML.
    assert!(
        toml.contains("accent = \"green\""),
        "accent token emitted: {toml}"
    );
    assert!(
        toml.contains("description = \"Classic snake, six faces\""),
        "description emitted: {toml}"
    );
    assert!(
        toml.contains("preview = \"preview.gif\""),
        "preview emitted: {toml}"
    );
    // `players` emits as an inline table (not an `[app.players]` sub-section).
    assert!(
        toml.contains("players = {") && toml.contains("min = 1") && toml.contains("max = 2"),
        "players inline table emitted: {toml}"
    );
    assert!(
        !toml.contains("[app.players]"),
        "players not a sub-section: {toml}"
    );

    // And they round-trip through the cube-config loader.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("manifest.toml");
    std::fs::write(&path, &toml).unwrap();
    let m = cube_config::load_manifest(&path).expect("emitted manifest must parse");
    assert_eq!(m.app.accent, Some(Accent::Green));
    assert_eq!(
        m.app.description.as_deref(),
        Some("Classic snake, six faces")
    );
    assert_eq!(m.app.preview.as_deref(), Some("preview.gif"));
    assert_eq!(m.app.players.map(|p| (p.min, p.max)), Some((1, 2)));
}

#[test]
fn valid_players_bounds_roundtrip() {
    // (a) A valid `players: Some((1, 4))` round-trips through `load_manifest`.
    assert_eq!(roundtrip_players(&players_app((1, 4))), Some((1, 4)));
}

// (b) Invalid `AppInfo.players` bounds must never yield a manifest the loader
// rejects. The emitter's `debug_assert!` surfaces the author mistake loudly in
// dev/test builds, then normalizes so release output always loads.

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "AppInfo.players bounds invalid")]
fn invalid_players_min_zero_debug_asserts() {
    // `min < 1` trips the debug_assert in dev/test builds.
    let _ = emit_manifest(&players_app((0, 4)));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "AppInfo.players bounds invalid")]
fn invalid_players_min_gt_max_debug_asserts() {
    // `min > max` trips the debug_assert in dev/test builds.
    let _ = emit_manifest(&players_app((2, 1)));
}

#[cfg(not(debug_assertions))]
#[test]
fn invalid_players_bounds_normalized_to_loadable() {
    // In release (no debug_assert) the emitter normalizes deterministically so
    // `load_manifest(emit_manifest(info))` still accepts the manifest:
    //   (0, 4) -> (1, 4)   and   (2, 1) -> (2, 2)
    assert_eq!(roundtrip_players(&players_app((0, 4))), Some((1, 4)));
    assert_eq!(roundtrip_players(&players_app((2, 1))), Some((2, 2)));
}

#[test]
fn catalog_metadata_omitted_when_unset() {
    // A plain app declaring none of the four fields emits none of the keys.
    let toml = emit_manifest(&net_app());
    assert!(!toml.contains("accent"), "no accent key when unset: {toml}");
    assert!(
        !toml.contains("description"),
        "no description key when unset: {toml}"
    );
    assert!(
        !toml.contains("preview"),
        "no preview key when unset: {toml}"
    );
    assert!(
        !toml.contains("players"),
        "no players key when unset: {toml}"
    );
}

#[test]
fn schema_roundtrips_through_cube_config() {
    let toml = emit_schema::<Cfg>("voxel-sand");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("schema.toml");
    std::fs::write(&path, &toml).unwrap();

    let s = cube_config::load_schema(&path).expect("emitted schema must parse");
    assert_eq!(s.schema_version, 3);
    let p = s.params.get("particles").expect("particles param");
    assert_eq!(p.ty, cube_config::ParamType::Int);
    assert_eq!(p.default, cube_proto::ParamValue::Int(4000));
    assert_eq!(p.min, Some(cube_proto::ParamValue::Int(100)));
    assert_eq!(p.max, Some(cube_proto::ParamValue::Int(20_000)));
    assert!(s.params.contains_key("mode"));
    assert_eq!(s.params["mode"].ty, cube_config::ParamType::Enum);
}

#[test]
fn network_dropin_only_when_required() {
    // Present + non-empty when network is required.
    let with = emit_network_dropin(&net_app()).expect("drop-in when requires.network");
    assert!(with.contains("[Service]"), "valid systemd drop-in: {with}");

    // Absent when network is not required.
    let plain = AppInfo {
        name: "x",
        ..AppInfo::defaults()
    };
    assert!(
        emit_network_dropin(&plain).is_none(),
        "no drop-in without network"
    );
}
