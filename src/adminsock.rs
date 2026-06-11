//! The fallback admin socket (cubekit-spec §10).
//!
//! In fallback mode there is no `cubed`, but parameter tooling must still work or
//! the dev loop lies. This hosts a real `SOCK_STREAM` Unix socket speaking JSON
//! Lines (the `cube-proto` `Request`/`Response`/`Event` codec) at
//! `$XDG_RUNTIME_DIR/cubekit/<app>.sock`, exposing a subset of the control plane
//! over the app's [`ParamStore`] and a `cube-presets` store: `hello`, `describe`,
//! `get`/`get-all`, `set`/`set-many`, `subscribe`/`unsubscribe`, `preset.*`, and a
//! minimal `status`. Unsupported commands return `EUNKNOWN`, exactly as `cubed`.
//!
//! Phase 10 skeleton: signatures pinned; logic is `todo!()` and filled by green.

use std::path::PathBuf;
use std::sync::Arc;

use crate::params::Params;
use crate::runtime::Runtime;

/// The default admin socket path for `app`: `$XDG_RUNTIME_DIR/cubekit/<app>.sock`
/// (falling back to `/tmp` when `XDG_RUNTIME_DIR` is unset).
#[must_use]
pub fn socket_path(app: &str) -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    base.join("cubekit").join(format!("{app}.sock"))
}

/// A running admin socket server. Dropping it stops the server and removes the
/// socket file.
pub struct AdminServer {
    socket_path: PathBuf,
    _task: crate::runtime::Task<()>,
}

impl AdminServer {
    /// Bind `socket_path` and start serving JSON-Lines admin requests against
    /// `store` and a preset store rooted at `presets_root`, on `runtime`.
    pub fn start<P: Params>(
        _runtime: &Runtime,
        _app_name: String,
        _socket_path: PathBuf,
        _store: Arc<crate::params::ParamStore<P>>,
        _presets_root: PathBuf,
    ) -> std::io::Result<AdminServer> {
        todo!("Phase 10 green: bind UnixListener, accept loop, JSON-Lines dispatch")
    }

    /// The bound socket path.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.socket_path
    }
}

impl Drop for AdminServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}
