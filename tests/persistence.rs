//! Phase 8 red tests for `cubekit::persistence` (cubekit-spec §9.3, SDS §5.6).
#![allow(clippy::float_cmp)]

use std::time::Duration;

use cube_proto::ParamValue;
use cubekit::params::Params as _;
use cubekit::persistence::{
    WriteCmd, load_params, run_debounced_writer, save_params, try_exclusive_lock, xdg_config_path,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, cubekit::ParamEnum)]
pub enum Mode {
    Calm,
    Wild,
}

#[derive(Clone, Debug, PartialEq, cubekit::Params)]
#[params(schema_version = 1)]
pub struct Cfg {
    #[param(default = 4000, min = 0, max = 100_000)]
    pub particles: u32,
    #[param(default = 1.0, min = 0.0, max = 8.0)]
    pub gain: f32,
    #[param(default = true)]
    pub wrap: bool,
    #[param(default = Mode::Calm)]
    pub mode: Mode,
}

// ── XDG path ─────────────────────────────────────────────────────────────────

#[test]
fn xdg_config_path_layout() {
    let p = xdg_config_path("myapp");
    assert!(
        p.ends_with("cubekit/myapp/config.toml"),
        "got {}",
        p.display()
    );
}

// ── load: schema-default fallback + roundtrip ────────────────────────────────

#[test]
fn missing_file_yields_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let cfg: Cfg = load_params(&path);
    assert_eq!(cfg, Cfg::default());
}

#[test]
fn missing_keys_fall_back_to_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    // Only `particles` present; the rest must default.
    std::fs::write(&path, "particles = 500\n").unwrap();
    let cfg: Cfg = load_params(&path);
    assert_eq!(cfg.particles, 500);
    assert_eq!(cfg.gain, 1.0);
    assert!(cfg.wrap);
    assert_eq!(cfg.mode, Mode::Calm);
}

#[test]
fn save_then_load_roundtrips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut cfg = Cfg::default();
    cfg.set("particles", ParamValue::Int(1234)).unwrap();
    cfg.set("gain", ParamValue::Float(2.5)).unwrap();
    cfg.set("wrap", ParamValue::Bool(false)).unwrap();
    cfg.set("mode", ParamValue::Enum("Wild".into())).unwrap();
    save_params(&path, &cfg).unwrap();
    assert!(path.exists());
    let loaded: Cfg = load_params(&path);
    assert_eq!(loaded, cfg);
}

// ── flock ────────────────────────────────────────────────────────────────────

#[test]
fn exclusive_lock_is_mutually_exclusive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let first = try_exclusive_lock(&path).unwrap();
    assert!(first.is_some(), "first lock acquired");
    let second = try_exclusive_lock(&path).unwrap();
    assert!(second.is_none(), "second lock blocked while first held");
    drop(first);
    let third = try_exclusive_lock(&path).unwrap();
    assert!(third.is_some(), "lock reacquired after release");
}

// ── debounce timing ──────────────────────────────────────────────────────────

#[tokio::test(start_paused = true)]
async fn debounce_flushes_only_after_idle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let idle = Duration::from_secs(300);
    let handle = tokio::spawn(run_debounced_writer::<Cfg>(path.clone(), idle, rx));

    tx.send(WriteCmd::Update(Cfg::default())).unwrap();
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::task::yield_now().await;
    assert!(!path.exists(), "must not flush before the idle window");

    tokio::time::advance(Duration::from_secs(300)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(path.exists(), "must flush after the idle window");

    tx.send(WriteCmd::Stop).unwrap();
    let _ = handle.await;
}

#[tokio::test(start_paused = true)]
async fn stop_forces_an_immediate_flush() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = tokio::spawn(run_debounced_writer::<Cfg>(
        path.clone(),
        Duration::from_secs(300),
        rx,
    ));

    tx.send(WriteCmd::Update(Cfg::default())).unwrap();
    tx.send(WriteCmd::Stop).unwrap();
    let _ = handle.await; // returns after the forced flush
    assert!(
        path.exists(),
        "stop forces a flush regardless of the idle timer"
    );
}
