//! Regression test for `#[derive(Params)]` wide-integer support.
//!
//! The derive accepts `u64`/`usize`/`isize`/`i64` as integer field types, but
//! the generated `get`/`all`/`schema` code originally used `i64::from(..)`,
//! which has no `From` impl for those wider types and so failed to compile.
//! The contract test (`tests/params.rs`) only exercises `u32`, so this gap was
//! invisible. This test derives `Params` on a struct using `u64`, `i64`, and
//! `usize` fields and asserts `get`/`set`/`schema` work end to end — it would
//! fail to *compile* under the old `i64::from(..)` codegen.
#![allow(clippy::float_cmp)]

use cube_config::ParamType;
use cube_proto::ParamValue;
use cubekit::params::Params as _;

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
pub struct WideIntParams {
    /// An unsigned 64-bit field — `i64::from(u64)` does not exist.
    #[param(default = 1000, min = 0, max = 1_000_000, step = 10)]
    pub big_unsigned: u64,

    /// A signed 64-bit field.
    #[param(default = -5, min = -100, max = 100)]
    pub signed: i64,

    /// A pointer-sized unsigned field — `i64::from(usize)` does not exist.
    #[param(default = 42, min = 0, max = 256)]
    pub pointer_sized: usize,
}

#[test]
fn defaults_from_attributes() {
    let p = WideIntParams::default();
    assert_eq!(p.big_unsigned, 1000);
    assert_eq!(p.signed, -5);
    assert_eq!(p.pointer_sized, 42);
}

#[test]
fn schema_emits_int_scalars() {
    let s = WideIntParams::default().schema("wideint");

    let big = &s.params["big_unsigned"];
    assert_eq!(big.ty, ParamType::Int);
    assert_eq!(big.default, ParamValue::Int(1000));
    assert_eq!(big.min, Some(ParamValue::Int(0)));
    assert_eq!(big.max, Some(ParamValue::Int(1_000_000)));
    assert_eq!(big.step, Some(ParamValue::Int(10)));

    let signed = &s.params["signed"];
    assert_eq!(signed.default, ParamValue::Int(-5));
    assert_eq!(signed.min, Some(ParamValue::Int(-100)));

    let ptr = &s.params["pointer_sized"];
    assert_eq!(ptr.default, ParamValue::Int(42));
}

#[test]
fn get_returns_int_param_value() {
    let p = WideIntParams::default();
    assert_eq!(p.get("big_unsigned"), Some(ParamValue::Int(1000)));
    assert_eq!(p.get("signed"), Some(ParamValue::Int(-5)));
    assert_eq!(p.get("pointer_sized"), Some(ParamValue::Int(42)));
}

#[test]
fn all_lists_every_field() {
    let p = WideIntParams::default();
    let all = p.all();
    assert_eq!(all.len(), 3);
    assert!(
        all.iter()
            .any(|(k, v)| *k == "big_unsigned" && *v == ParamValue::Int(1000))
    );
}

#[test]
fn set_roundtrips_a_value() {
    let mut p = WideIntParams::default();
    p.set("big_unsigned", ParamValue::Int(500_000)).unwrap();
    assert_eq!(p.big_unsigned, 500_000);
    assert_eq!(p.get("big_unsigned"), Some(ParamValue::Int(500_000)));
}

#[test]
fn set_clamps_to_max() {
    let mut p = WideIntParams::default();
    // Above max (1_000_000) — the `set` path clamps via `as i64` arithmetic.
    p.set("big_unsigned", ParamValue::Int(9_999_999)).unwrap();
    assert_eq!(p.big_unsigned, 1_000_000);
}
