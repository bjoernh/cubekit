//! Phase 2 red tests for `cubekit` parameters (cubekit-spec §9.1–9.3):
//! `#[derive(Params)]`, `#[derive(ParamEnum)]`, and the `ParamStore`.
#![allow(clippy::float_cmp, clippy::field_reassign_with_default)]

use cube_config::ParamType;
use cube_proto::ParamValue;
use cubekit::params::{ParamEnum as _, ParamError, ParamStore, Params as _};

/// A fieldless enum used as a schema `enum` parameter. First variant is the default.
#[derive(Clone, Copy, PartialEq, Eq, Debug, cubekit::ParamEnum)]
pub enum Palette {
    Fire,
    Ocean,
    Mono,
}

/// The canonical example parameter set (mirrors cubekit-spec §9.1).
#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 2)]
pub struct SandParams {
    /// Number of simulated grains.
    #[param(
        default = 4000,
        min = 100,
        max = 20_000,
        step = 100,
        group = "simulation"
    )]
    pub particles: u32,

    /// Gravity multiplier applied to the IMU vector.
    #[param(default = 1.0, min = 0.0, max = 4.0, shareable)]
    pub gravity_scale: f32,

    /// Colour palette.
    #[param(default = Palette::Fire, shareable)]
    pub palette: Palette,

    /// Whether the simulation wraps around cube edges.
    #[param(default = true)]
    pub wrap: bool,

    /// Build identifier (read-only).
    #[param(readonly, default = "dev")]
    pub build: String,
}

// ── ParamEnum ────────────────────────────────────────────────────────────────

#[test]
fn param_enum_variants_and_roundtrip() {
    assert_eq!(Palette::variants(), &["Fire", "Ocean", "Mono"]);
    assert_eq!(Palette::Ocean.as_param_str(), "Ocean");
    assert_eq!(Palette::from_param_str("Mono"), Some(Palette::Mono));
    assert_eq!(Palette::from_param_str("Nope"), None);
    assert_eq!(Palette::default(), Palette::Fire); // first variant
}

// ── Default generated from attributes ────────────────────────────────────────

#[test]
fn default_comes_from_param_attributes() {
    let p = SandParams::default();
    assert_eq!(p.particles, 4000);
    assert_eq!(p.gravity_scale, 1.0);
    assert_eq!(p.palette, Palette::Fire);
    assert!(p.wrap);
    assert_eq!(p.build, "dev");
    assert_eq!(p.schema_version(), 2);
}

// ── Schema emission as cube_config::Schema ───────────────────────────────────

#[test]
fn schema_matches_declarations() {
    let s = SandParams::default().schema("sand");
    assert_eq!(s.app, "sand");
    assert_eq!(s.schema_version, 2);

    let keys: Vec<&str> = s.params.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["particles", "gravity_scale", "palette", "wrap", "build"]
    );

    let particles = &s.params["particles"];
    assert_eq!(particles.ty, ParamType::Int);
    assert_eq!(particles.default, ParamValue::Int(4000));
    assert_eq!(particles.min, Some(ParamValue::Int(100)));
    assert_eq!(particles.max, Some(ParamValue::Int(20_000)));
    assert_eq!(particles.step, Some(ParamValue::Int(100)));
    assert_eq!(particles.ui.group.as_deref(), Some("simulation"));
    assert_eq!(
        particles.ui.description.as_deref(),
        Some("Number of simulated grains.")
    );

    let gravity = &s.params["gravity_scale"];
    assert_eq!(gravity.ty, ParamType::Float);
    assert_eq!(gravity.default, ParamValue::Float(1.0));
    assert!(gravity.shareable);

    let palette = &s.params["palette"];
    assert_eq!(palette.ty, ParamType::Enum);
    assert_eq!(palette.default, ParamValue::Enum("Fire".to_string()));
    assert_eq!(
        palette.enum_values.as_deref(),
        Some(["Fire".to_string(), "Ocean".to_string(), "Mono".to_string()].as_slice())
    );

    assert_eq!(s.params["wrap"].ty, ParamType::Bool);
    assert_eq!(s.params["wrap"].default, ParamValue::Bool(true));

    let build = &s.params["build"];
    assert_eq!(build.ty, ParamType::String);
    assert!(build.readonly);
}

// ── get / all ────────────────────────────────────────────────────────────────

#[test]
fn get_reads_typed_values() {
    let p = SandParams::default();
    assert_eq!(p.get("particles"), Some(ParamValue::Int(4000)));
    assert_eq!(p.get("palette"), Some(ParamValue::Enum("Fire".to_string())));
    assert_eq!(p.get("nope"), None);
    assert_eq!(p.all().len(), 5);
}

// ── set: clamp / validate ────────────────────────────────────────────────────

#[test]
fn set_clamps_numeric_to_range() {
    let mut p = SandParams::default();
    p.set("particles", ParamValue::Int(999_999)).unwrap();
    assert_eq!(p.particles, 20_000);
    p.set("particles", ParamValue::Int(1)).unwrap();
    assert_eq!(p.particles, 100);
    p.set("gravity_scale", ParamValue::Float(10.0)).unwrap();
    assert_eq!(p.gravity_scale, 4.0);
}

#[test]
fn set_rejects_type_mismatch_without_mutating() {
    let mut p = SandParams::default();
    let err = p.set("particles", ParamValue::Float(2.0)).unwrap_err();
    assert_eq!(
        err,
        ParamError::TypeMismatch {
            key: "particles".into()
        }
    );
    assert_eq!(p.particles, 4000);
}

#[test]
fn set_rejects_readonly_and_unknown() {
    let mut p = SandParams::default();
    assert_eq!(
        p.set("build", ParamValue::String("x".into())).unwrap_err(),
        ParamError::ReadOnly("build".into())
    );
    assert_eq!(
        p.set("ghost", ParamValue::Int(1)).unwrap_err(),
        ParamError::UnknownKey("ghost".into())
    );
}

#[test]
fn set_validates_enum_variant() {
    let mut p = SandParams::default();
    p.set("palette", ParamValue::Enum("Ocean".into())).unwrap();
    assert_eq!(p.palette, Palette::Ocean);
    assert_eq!(
        p.set("palette", ParamValue::Enum("Bogus".into()))
            .unwrap_err(),
        ParamError::BadEnum {
            key: "palette".into(),
            value: "Bogus".into()
        }
    );
}

// ── ParamStore: snapshot / seq / atomicity ──────────────────────────────────

#[test]
fn store_publishes_snapshots_and_bumps_seq() {
    let store = ParamStore::new(SandParams::default());
    assert_eq!(store.seq(), 0);
    assert_eq!(store.snapshot().params.particles, 4000);

    let seq = store.set("particles", ParamValue::Int(500)).unwrap();
    assert_eq!(seq, 1);
    assert_eq!(store.seq(), 1);
    assert_eq!(store.snapshot().params.particles, 500);
}

#[test]
fn store_set_error_leaves_snapshot_unchanged() {
    let store = ParamStore::new(SandParams::default());
    let _ = store.set("particles", ParamValue::Int(500)).unwrap();
    let err = store
        .set("build", ParamValue::String("x".into()))
        .unwrap_err();
    assert_eq!(err, ParamError::ReadOnly("build".into()));
    assert_eq!(store.seq(), 1, "failed write must not bump seq");
    assert_eq!(store.snapshot().params.particles, 500);
}

#[test]
fn store_set_many_is_atomic() {
    let store = ParamStore::new(SandParams::default());
    // One bad write in the batch ⇒ none applied.
    let err = store
        .set_many(vec![
            ("particles".into(), ParamValue::Int(200)),
            ("build".into(), ParamValue::String("x".into())),
        ])
        .unwrap_err();
    assert_eq!(err, ParamError::ReadOnly("build".into()));
    assert_eq!(store.seq(), 0);
    assert_eq!(store.snapshot().params.particles, 4000);

    // All-good batch ⇒ single publish.
    let seq = store
        .set_many(vec![
            ("particles".into(), ParamValue::Int(300)),
            ("gravity_scale".into(), ParamValue::Float(2.0)),
        ])
        .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(store.snapshot().params.particles, 300);
    assert_eq!(store.snapshot().params.gravity_scale, 2.0);
}

#[test]
fn store_replace_swaps_whole_snapshot() {
    let store = ParamStore::new(SandParams::default());
    let mut other = SandParams::default();
    other.palette = Palette::Mono;
    other.particles = 7777;
    let seq = store.replace(other);
    assert_eq!(seq, 1);
    assert_eq!(store.snapshot().params.particles, 7777);
    assert_eq!(store.snapshot().params.palette, Palette::Mono);
}
