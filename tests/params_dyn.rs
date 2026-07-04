//! Red tests for the runtime-declared parameter set `DynParams` (cubekit#10).
//!
//! `DynParams` must implement [`cubekit::params::Params`] with EXACTLY the
//! `#[derive(Params)]` macro's validation and schema semantics. These tests pin
//! both the absolute behaviour (clamp/reject/read-only) and — crucially — parity
//! with an equivalent derived struct: the same battery of writes must produce
//! identical accept/reject/clamp outcomes, and the two schemas must be identical.
#![allow(clippy::float_cmp)]

use cube_proto::ParamValue;
use cubekit::params::{DynParams, ParamError, ParamKind, ParamSpec, Params as _};

// ── The derived oracle ────────────────────────────────────────────────────────

/// A fieldless enum used as a schema `enum` parameter (first variant = default).
#[derive(Clone, Copy, PartialEq, Eq, Debug, cubekit::ParamEnum)]
enum Palette {
    Fire,
    Ocean,
    Mono,
}

/// The trusted oracle: a `#[derive(Params)]` struct.
///
/// It carries NO `///` doc comments on purpose — the derive records a field's
/// `///` as the schema `ui.description`, and `DynParams` (per its `ParamSpec`
/// surface) models no per-param description. Plain `//` comments are ignored by
/// the derive, so both schemas keep `description = None` and stay identical.
#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 7)]
struct DerivedParity {
    // integer with both bounds + step + a UI group
    #[param(default = 4000, min = 100, max = 20_000, step = 100, group = "sim")]
    particles: i32,
    // float with both bounds, marked shareable
    #[param(default = 1.0, min = 0.0, max = 4.0, shareable)]
    gain: f32,
    // plain bool
    #[param(default = true)]
    wrap: bool,
    // enum over Palette
    #[param(default = Palette::Fire)]
    palette: Palette,
    // read-only integer (no bounds)
    #[param(readonly, default = 42)]
    seed: i32,
    // unbounded 64-bit integer
    #[param(default = 0)]
    offset: i64,
}

/// The `DynParams` specs that must mirror [`DerivedParity`] field-for-field.
fn parity_specs() -> Vec<ParamSpec> {
    vec![
        ParamSpec {
            key: "particles".into(),
            kind: ParamKind::Int {
                min: Some(100),
                max: Some(20_000),
            },
            default: ParamValue::Int(4000),
            step: Some(ParamValue::Int(100)),
            group: Some("sim".into()),
            shareable: false,
            read_only: false,
        },
        ParamSpec {
            key: "gain".into(),
            kind: ParamKind::Float {
                min: Some(0.0),
                max: Some(4.0),
            },
            default: ParamValue::Float(1.0),
            step: None,
            group: None,
            shareable: true,
            read_only: false,
        },
        ParamSpec::new("wrap", ParamKind::Bool, ParamValue::Bool(true)),
        ParamSpec::new(
            "palette",
            ParamKind::Enum {
                variants: vec!["Fire".into(), "Ocean".into(), "Mono".into()],
            },
            ParamValue::Enum("Fire".into()),
        ),
        ParamSpec {
            key: "seed".into(),
            kind: ParamKind::Int {
                min: None,
                max: None,
            },
            default: ParamValue::Int(42),
            step: None,
            group: None,
            shareable: false,
            read_only: true,
        },
        ParamSpec::new(
            "offset",
            ParamKind::Int {
                min: None,
                max: None,
            },
            ParamValue::Int(0),
        ),
    ]
}

fn parity_dyn() -> DynParams {
    DynParams::new(parity_specs(), 7)
}

// ── DynParams: absolute behaviour ─────────────────────────────────────────────

#[test]
fn dynparams_seeds_defaults_from_specs() {
    let p = parity_dyn();
    assert_eq!(p.get("particles"), Some(ParamValue::Int(4000)));
    assert_eq!(p.get("gain"), Some(ParamValue::Float(1.0)));
    assert_eq!(p.get("wrap"), Some(ParamValue::Bool(true)));
    assert_eq!(p.get("palette"), Some(ParamValue::Enum("Fire".into())));
    assert_eq!(p.get("nope"), None);
    assert_eq!(p.schema_version(), 7);
}

#[test]
fn dynparams_keys_and_all_are_in_declaration_order() {
    let p = parity_dyn();
    assert_eq!(
        p.keys(),
        vec!["particles", "gain", "wrap", "palette", "seed", "offset"]
    );
    let all = p.all();
    assert_eq!(all.len(), 6);
    assert_eq!(all[0], ("particles", ParamValue::Int(4000)));
    assert_eq!(all[5], ("offset", ParamValue::Int(0)));
}

#[test]
fn dynparams_clamps_numeric_to_bounds() {
    let mut p = parity_dyn();
    p.set("particles", ParamValue::Int(999_999)).unwrap();
    assert_eq!(p.get("particles"), Some(ParamValue::Int(20_000)));
    p.set("particles", ParamValue::Int(1)).unwrap();
    assert_eq!(p.get("particles"), Some(ParamValue::Int(100)));
    p.set("gain", ParamValue::Float(10.0)).unwrap();
    assert_eq!(p.get("gain"), Some(ParamValue::Float(4.0)));
    p.set("gain", ParamValue::Float(-1.0)).unwrap();
    assert_eq!(p.get("gain"), Some(ParamValue::Float(0.0)));
}

#[test]
fn dynparams_unbounded_int_is_not_clamped() {
    let mut p = parity_dyn();
    p.set("offset", ParamValue::Int(9_000_000_000)).unwrap();
    assert_eq!(p.get("offset"), Some(ParamValue::Int(9_000_000_000)));
    p.set("offset", ParamValue::Int(-9_000_000_000)).unwrap();
    assert_eq!(p.get("offset"), Some(ParamValue::Int(-9_000_000_000)));
}

#[test]
fn dynparams_accepts_valid_enum_and_bool() {
    let mut p = parity_dyn();
    p.set("palette", ParamValue::Enum("Ocean".into())).unwrap();
    assert_eq!(p.get("palette"), Some(ParamValue::Enum("Ocean".into())));
    p.set("wrap", ParamValue::Bool(false)).unwrap();
    assert_eq!(p.get("wrap"), Some(ParamValue::Bool(false)));
}

#[test]
fn dynparams_rejects_unknown_key() {
    let mut p = parity_dyn();
    assert_eq!(
        p.set("ghost", ParamValue::Int(1)),
        Err(ParamError::UnknownKey("ghost".into()))
    );
}

#[test]
fn dynparams_rejects_type_mismatch_without_mutating() {
    let mut p = parity_dyn();
    assert_eq!(
        p.set("particles", ParamValue::Bool(true)),
        Err(ParamError::TypeMismatch {
            key: "particles".into()
        })
    );
    assert_eq!(
        p.set("wrap", ParamValue::Int(1)),
        Err(ParamError::TypeMismatch { key: "wrap".into() })
    );
    assert_eq!(
        p.set("palette", ParamValue::Int(0)),
        Err(ParamError::TypeMismatch {
            key: "palette".into()
        })
    );
    // nothing changed
    assert_eq!(p.get("particles"), Some(ParamValue::Int(4000)));
}

#[test]
fn dynparams_rejects_invalid_enum_variant() {
    let mut p = parity_dyn();
    assert_eq!(
        p.set("palette", ParamValue::Enum("Bogus".into())),
        Err(ParamError::BadEnum {
            key: "palette".into(),
            value: "Bogus".into()
        })
    );
}

#[test]
fn dynparams_read_only_is_rejected_before_type_check() {
    let mut p = parity_dyn();
    // A well-typed write to a read-only key is rejected as ReadOnly …
    assert_eq!(
        p.set("seed", ParamValue::Int(7)),
        Err(ParamError::ReadOnly("seed".into()))
    );
    // … and so is a type-mismatched one — read-only is checked first, exactly
    // as the derive macro does.
    assert_eq!(
        p.set("seed", ParamValue::Bool(true)),
        Err(ParamError::ReadOnly("seed".into()))
    );
    assert_eq!(p.get("seed"), Some(ParamValue::Int(42)));
}

// ── DynParams::default is empty and useless (deliverable item 4) ───────────────

#[test]
fn dynparams_default_is_empty() {
    let p = DynParams::default();
    assert!(p.keys().is_empty(), "empty default has no keys");
    assert!(p.all().is_empty(), "empty default has no values");
    assert_eq!(p.schema_version(), 0);
    assert_eq!(
        p.schema("x").params.len(),
        0,
        "empty default has an empty schema"
    );
}

// ── Parity with the derive macro ──────────────────────────────────────────────

#[test]
fn schema_parity_with_derive() {
    // `schema_to_toml` is deterministic and key-sorted, so it is an
    // order-insensitive equality oracle for two schemas.
    let derived = DerivedParity::default().schema("parity");
    let dynamic = parity_dyn().schema("parity");
    assert_eq!(
        cube_config::schema_to_toml(&derived),
        cube_config::schema_to_toml(&dynamic),
        "DynParams schema must match the equivalent derived schema exactly"
    );
    // Versions match too.
    assert_eq!(derived.schema_version, dynamic.schema_version);
}

/// Apply one write to both the derived oracle and `DynParams`, asserting the
/// `set` result AND the resulting stored value are identical.
fn assert_write_parity(
    derived: &mut DerivedParity,
    dynamic: &mut DynParams,
    key: &str,
    value: ParamValue,
) {
    let r_derived = derived.set(key, value.clone());
    let r_dynamic = dynamic.set(key, value.clone());
    assert_eq!(
        r_derived, r_dynamic,
        "set({key:?}, {value:?}) must accept/reject identically"
    );
    assert_eq!(
        derived.get(key),
        dynamic.get(key),
        "the stored value after set({key:?}, {value:?}) must match"
    );
}

#[test]
fn validation_parity_with_derive() {
    let mut derived = DerivedParity::default();
    let mut dynamic = parity_dyn();

    // Float writes use only f32-exact values so the derive's f32 round-trip
    // (`f64::from(f32)`) and DynParams' f64 storage agree bit-for-bit.
    let battery: Vec<(&str, ParamValue)> = vec![
        ("particles", ParamValue::Int(999_999)),       // clamp to max
        ("particles", ParamValue::Int(1)),             // clamp to min
        ("particles", ParamValue::Int(5000)),          // in range
        ("particles", ParamValue::Float(2.0)),         // type mismatch
        ("gain", ParamValue::Float(10.0)),             // clamp to max
        ("gain", ParamValue::Float(-1.0)),             // clamp to min
        ("gain", ParamValue::Float(2.5)),              // in range (f32-exact)
        ("gain", ParamValue::Int(3)),                  // type mismatch
        ("wrap", ParamValue::Bool(false)),             // ok
        ("wrap", ParamValue::Int(1)),                  // type mismatch
        ("palette", ParamValue::Enum("Ocean".into())), // ok
        ("palette", ParamValue::Enum("Bogus".into())), // bad enum
        ("palette", ParamValue::Int(0)),               // type mismatch
        ("seed", ParamValue::Int(7)),                  // read-only reject
        ("seed", ParamValue::Float(1.0)),              // read-only reject (precedence)
        ("offset", ParamValue::Int(123_456)),          // unbounded, no clamp
        ("offset", ParamValue::Int(-9_000)),           // unbounded negative
        ("ghost", ParamValue::Int(1)),                 // unknown key
    ];

    for (key, value) in battery {
        assert_write_parity(&mut derived, &mut dynamic, key, value);
    }
}
