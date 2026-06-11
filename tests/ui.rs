//! Compile-fail coverage for the `#[derive(Params)]` / `#[derive(ParamEnum)]`
//! rejections (Phase 2). Each `tests/ui/*.rs` must fail to compile with the
//! committed `.stderr` message.

#[test]
fn ui() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/*.rs");
}
