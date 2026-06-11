//! Parameter persistence (cubekit-spec §9.3, SDS §5.6).
//!
//! The SDK owns the durability contract: a debounced `config.toml` writer (idle
//! timeout, forced on stop) under a per-app `flock`, with schema-default fallback
//! for missing keys at boot. The fallback backend uses XDG paths with identical
//! formats.
//!
//! Phase 8 skeleton: signatures pinned; logic is `todo!()` and filled by green.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::params::Params;

/// Default debounce idle before a dirty config is flushed (SDS §5.6: 5 minutes).
pub const DEFAULT_IDLE: Duration = Duration::from_secs(5 * 60);

/// The XDG `config.toml` path for `app`:
/// `$XDG_DATA_HOME/cubekit/<app>/config.toml` (falling back to `~/.local/share`).
#[must_use]
pub fn xdg_config_path(app: &str) -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
            home.join(".local/share")
        });
    base.join("cubekit").join(app).join("config.toml")
}

/// The XDG presets directory for `app`:
/// `$XDG_DATA_HOME/cubekit/<app>/presets/`.
#[must_use]
pub fn xdg_presets_dir(app: &str) -> PathBuf {
    xdg_config_path(app).with_file_name("presets")
}

/// Load params from `path`, falling back to schema defaults for any missing or
/// unparseable key. A missing file yields `P::default()`.
#[must_use]
pub fn load_params<P: Params>(_path: &Path) -> P {
    todo!("Phase 8 green: start from default, overlay present keys via P::set")
}

/// Atomically persist params to `path` under an exclusive `flock`: write to a
/// temp file in the same directory, `fsync`, then rename over the target.
pub fn save_params<P: Params>(_path: &Path, _params: &P) -> io::Result<()> {
    todo!("Phase 8 green: flock + write-temp + fsync + rename")
}

/// An held exclusive lock on a config file's lock sibling.
pub struct FileLock {
    _file: std::fs::File,
}

/// Try to take the exclusive lock for `path` without blocking. Returns
/// `Ok(None)` if another holder currently has it.
pub fn try_exclusive_lock(_path: &Path) -> io::Result<Option<FileLock>> {
    todo!("Phase 8 green: open <path>.lock, fs4 try_lock_exclusive")
}

/// A command to the debounced writer.
pub enum WriteCmd<P> {
    /// New params to persist (resets the idle timer).
    Update(P),
    /// Flush now (e.g. forced on stop).
    Flush,
    /// Flush and stop the writer.
    Stop,
}

/// Run the debounced writer loop: on `Update` mark dirty and (re)arm the idle
/// timer; flush when the timer elapses, on `Flush`, and on `Stop` (then return).
/// Writes go through [`save_params`]. Intended to run on the runtime thread.
pub async fn run_debounced_writer<P: Params>(
    _path: PathBuf,
    _idle: Duration,
    _rx: mpsc::UnboundedReceiver<WriteCmd<P>>,
) {
    todo!("Phase 8 green: select! over rx and the idle timer; flush on idle/flush/stop")
}
