//! Red tests for the `cubekit::persistence` data-dir blob helpers (cubekit#10):
//! `xdg_data_dir`, `load_blob`, and the atomic `save_atomic`.
//!
//! `load_blob` / `save_atomic` derive their path from `$XDG_DATA_HOME`, so these
//! tests point it at a `tempfile::tempdir()` (env override) the way the existing
//! persistence tests use a temp dir. Env is process-global, so [`DataHome`]
//! serialises the env-mutating tests behind a mutex and restores the previous
//! value (even on a panic) when it drops.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

use cubekit::persistence::{load_blob, save_atomic, xdg_data_dir};

/// Serialises every test that mutates `XDG_DATA_HOME` (env is process-global and
/// tests run on multiple threads). Poisoning is recovered so one panicking red
/// test does not cascade the rest into lock-panics.
static ENV_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// An RAII scope that repoints `XDG_DATA_HOME` at a fresh temp dir for the
/// duration of a test, holding [`ENV_LOCK`] and restoring the prior value on drop.
struct DataHome {
    _lock: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    prev: Option<OsString>,
    path: PathBuf,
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
        let path = dir.path().to_path_buf();
        DataHome {
            _lock: lock,
            _dir: dir,
            prev,
            path,
        }
    }

    /// The temp dir now standing in for `$XDG_DATA_HOME`.
    fn root(&self) -> &Path {
        &self.path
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

// ── xdg_data_dir ──────────────────────────────────────────────────────────────

#[test]
fn data_dir_layout() {
    let p = xdg_data_dir("myapp");
    assert!(p.ends_with("cubekit/myapp"), "got {}", p.display());
}

#[test]
fn data_dir_honours_xdg_data_home() {
    let home = DataHome::new();
    assert_eq!(xdg_data_dir("myapp"), home.root().join("cubekit/myapp"));
}

// ── load_blob ─────────────────────────────────────────────────────────────────

#[test]
fn load_missing_blob_is_none() {
    let _home = DataHome::new();
    assert_eq!(load_blob("myapp", "save.bin"), None);
}

// ── save_atomic → load_blob roundtrip ─────────────────────────────────────────

#[test]
fn save_then_load_roundtrips() {
    let _home = DataHome::new();
    let bytes = b"cube-high-score:4242".to_vec();
    save_atomic("myapp", "save.bin", &bytes).unwrap();
    assert_eq!(load_blob("myapp", "save.bin"), Some(bytes));
}

#[test]
fn save_creates_the_data_dir_tree() {
    let home = DataHome::new();
    // The per-app dir does not exist yet under the fresh temp root.
    let app_dir = home.root().join("cubekit/myapp");
    assert!(!app_dir.exists(), "precondition: app dir absent");
    save_atomic("myapp", "blob.dat", b"hi").unwrap();
    assert!(
        app_dir.join("blob.dat").exists(),
        "blob written under a created tree"
    );
}

#[test]
fn save_overwrites_previous_blob() {
    let _home = DataHome::new();
    save_atomic("myapp", "state", b"first").unwrap();
    save_atomic("myapp", "state", b"second").unwrap();
    assert_eq!(load_blob("myapp", "state"), Some(b"second".to_vec()));
}

#[test]
fn save_leaves_no_temp_file_behind() {
    let _home = DataHome::new();
    save_atomic("myapp", "state.bin", b"payload").unwrap();
    let dir = xdg_data_dir("myapp");
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n.to_string_lossy().contains(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "atomic rename must clean up temp files: {leftovers:?}"
    );
}

#[test]
fn save_empty_blob_roundtrips_as_present() {
    let _home = DataHome::new();
    // An explicitly-saved empty blob is a present file, distinct from "missing".
    save_atomic("myapp", "empty.bin", b"").unwrap();
    assert_eq!(load_blob("myapp", "empty.bin"), Some(Vec::new()));
}

#[test]
fn save_returns_ok() {
    let _home = DataHome::new();
    let r = save_atomic("myapp", "ok.bin", b"data");
    assert!(r.is_ok(), "save_atomic should succeed: {r:?}");
}
