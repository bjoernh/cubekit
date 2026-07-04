//! Red tests for `run_with_backend_seeded` (cubekit#10).
//!
//! The seeded entry seeds the [`cubekit::params::ParamStore`] from a caller-
//! provided value instead of `A::Params::default()`, and persisted `config.toml`
//! still overlays it per key. These tests drive the loop with a scripted headless
//! backend (like `tests/loop_drive.rs`) and observe the first rendered frame's
//! parameters.
//!
//! `run_with_backend_seeded` reads/writes `config.toml` under `$XDG_DATA_HOME`, so
//! the tests repoint it at a `tempfile::tempdir()` — the way `tests/persistence.rs`
//! and `tests/persistence_blob.rs` do — via a [`DataHome`] guard that serialises
//! the (process-global) env mutation behind a mutex and restores the prior value
//! on drop.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::sync::{LazyLock, Mutex, MutexGuard};

use cubekit::app::{App, AppInfo, Ctx, Frame, run_with_backend_seeded};
use cubekit::backend::Backend;
use cubekit::input::RawEvent;
use cubekit::render::Strip;
use cubekit::run::Event;

// ── env isolation ─────────────────────────────────────────────────────────────

/// Serialises every test that mutates `XDG_DATA_HOME` (env is process-global and
/// tests run on multiple threads). Poisoning is recovered so a panicking red test
/// does not cascade the rest into lock-panics.
static ENV_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// An RAII scope that repoints `XDG_DATA_HOME` at a fresh temp dir for the
/// duration of a test, holding [`ENV_LOCK`] and restoring the prior value on drop.
struct DataHome {
    _lock: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    prev: Option<OsString>,
}

impl DataHome {
    fn new() -> DataHome {
        let lock = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let prev = std::env::var_os("XDG_DATA_HOME");
        // SAFETY: env access is serialised by ENV_LOCK for the DataHome lifetime.
        unsafe {
            std::env::set_var("XDG_DATA_HOME", dir.path());
        }
        DataHome {
            _lock: lock,
            _dir: dir,
            prev,
        }
    }
}

impl Drop for DataHome {
    fn drop(&mut self) {
        // SAFETY: still holding ENV_LOCK; runs before the temp dir is removed.
        unsafe {
            match self.prev.take() {
                Some(v) => std::env::set_var("XDG_DATA_HOME", v),
                None => std::env::remove_var("XDG_DATA_HOME"),
            }
        }
    }
}

// ── app + scripted backend ────────────────────────────────────────────────────

/// The first rendered frame's `(a, b)`, captured from `App::frame`.
static OBSERVED: LazyLock<Mutex<Option<(i32, i32)>>> = LazyLock::new(|| Mutex::new(None));

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct SeedTP {
    #[param(default = 0, min = 0, max = 1000)]
    a: i32,
    #[param(default = 0, min = 0, max = 1000)]
    b: i32,
}

struct SeedApp;

impl App for SeedApp {
    type Params = SeedTP;

    fn init(_ctx: &mut Ctx<SeedTP>) -> anyhow::Result<Self> {
        Ok(SeedApp)
    }

    fn frame(&mut self, f: &mut Frame<SeedTP>) {
        let mut o = OBSERVED.lock().unwrap();
        if o.is_none() {
            let p = f.params();
            *o = Some((p.a, p.b));
        }
    }
}

/// A scripted, headless backend: prime one frame, then `Sigterm` to stop.
struct ScriptedBackend {
    script: VecDeque<Vec<Event>>,
    first_present_done: bool,
    pending_accept: bool,
}

impl Backend for ScriptedBackend {
    fn poll_events(&mut self) -> Vec<Event> {
        if self.pending_accept {
            self.pending_accept = false;
            return vec![Event::PresentAccepted];
        }
        self.script.pop_front().unwrap_or_default()
    }

    fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
        Vec::new()
    }

    fn present(&mut self, _strip: &Strip) {
        if !self.first_present_done {
            self.first_present_done = true;
            self.pending_accept = true;
        }
    }

    fn wait_next(&mut self, _fps: f32, _running: bool) {
        // Headless: never blocks.
    }
}

fn scripted() -> ScriptedBackend {
    ScriptedBackend {
        script: VecDeque::from(vec![
            vec![],               // priming: render+present one frame before focus
            vec![Event::Sigterm], // stop
        ]),
        first_present_done: false,
        pending_accept: false,
    }
}

// ── tests ─────────────────────────────────────────────────────────────────────

#[test]
fn seeded_run_uses_initial_when_no_config() {
    let _home = DataHome::new();
    *OBSERVED.lock().unwrap() = None;

    let info = AppInfo {
        name: "seed-noconf",
        ..AppInfo::defaults()
    };
    // No config.toml exists under the fresh temp home, so the seed is the whole
    // story: the observed frame must see the seeded values, NOT the (0, 0) default.
    run_with_backend_seeded::<SeedApp, _>(info, scripted(), SeedTP { a: 42, b: 99 }).unwrap();

    assert_eq!(
        *OBSERVED.lock().unwrap(),
        Some((42, 99)),
        "seed is the base when there is no persisted config"
    );
}

#[test]
fn seeded_run_lets_persisted_config_overlay_the_seed() {
    let _home = DataHome::new();
    *OBSERVED.lock().unwrap() = None;

    // Persist only `a`; `b` is silent in the config file.
    let app = "seed-conf";
    let cfg = cubekit::persistence::xdg_config_path(app);
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, "a = 7\n").unwrap();

    let info = AppInfo {
        name: app,
        ..AppInfo::defaults()
    };
    run_with_backend_seeded::<SeedApp, _>(info, scripted(), SeedTP { a: 42, b: 99 }).unwrap();

    // `a` is present in config → overrides the seed; `b` is absent → the seeded
    // value survives. (Plain `run_with_backend` would give `(7, 0)`; that `b == 99`
    // is what proves the seed is the base that config overlays, not a replacement.)
    assert_eq!(
        *OBSERVED.lock().unwrap(),
        Some((7, 99)),
        "persisted config overlays the seed per key"
    );
}
