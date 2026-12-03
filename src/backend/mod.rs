//! Backends — the three transports (Local, Remote, Fallback) behind one
//! [`Backend`] trait, plus the §4 selection table.
//!
//! Selection is explicit and ambiguity is fatal (cubekit-spec §4, deviation
//! report A9 — refuse to guess). The trait is the seam the [`crate::app`] main
//! loop drives: lifecycle events in, input in, frames out, pacing per iteration.

#[cfg(feature = "fallback")]
pub mod fallback;

#[cfg(all(feature = "local", target_os = "linux"))]
pub mod local;

#[cfg(feature = "remote")]
pub mod remote;

/// Which transport an app binary will use this run (cubekit-spec §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind {
    /// Production: on the Pi, supervised by `cubed` via `/run/cube/ctl`.
    Local,
    /// Dev: another machine on the LAN, control over a forwarded admin socket.
    Remote,
    /// Dev: a desktop window, no cubed / DRM / Pi.
    Fallback,
}

/// A typed overlay / transition control-plane error (SDS v7 §5.13, §6.1 —
/// remediation R5.6). Replaces the string-matched `anyhow` the overlay API used
/// to return, so apps can branch on `NotPermitted` / `Busy` / `Dismissed`
/// without inspecting message text. Feature-symmetric with libcube's overlay
/// error taxonomy (`OverlayNotPermittedError` etc.).
#[derive(Debug, thiserror::Error)]
pub enum OverlayError {
    /// `overlay.acquire` was rejected with `EPERM`: this app lacks overlay
    /// capability (≡ libcube's `OverlayNotPermittedError`).
    #[error("overlay.acquire denied: this app lacks overlay capability (EPERM)")]
    NotPermitted,
    /// The layer id is not (or no longer) a live overlay this connection owns —
    /// e.g. a `present`/`release` for a never-acquired or already-released layer
    /// (`ENOENT`/`EINVAL`, or a local unknown-layer guard).
    #[error("overlay layer {0} is not a live overlay owned by this connection")]
    InvalidLayer(u32),
    /// The overlay budget is exhausted (`EBUSY`): too many overlays per
    /// connection or globally (SDS v7 D2).
    #[error("overlay.acquire denied: overlay budget exhausted (EBUSY)")]
    Busy,
    /// The overlay was dismissed by the daemon (`overlay.dismissed`); the owner
    /// MUST stop presenting into it. Presenting after dismissal errors here
    /// rather than silently sending into a torn-down layer (R5.7).
    #[error("overlay layer {0} was dismissed; stop presenting into it")]
    Dismissed(u32),
    /// This backend does not implement the overlay/transition surface (the
    /// fallback window and remote-UDP transports).
    #[error("this backend does not support overlays / transitions")]
    NotSupported,
    /// A transport or protocol failure: the connection closed, the daemon hung
    /// past the request timeout, or the response was malformed.
    #[error("overlay control-plane transport error: {0}")]
    Transport(String),
}

/// A fatal backend-selection error: the environment is ambiguous or names an
/// unknown backend (cubekit-spec §4). The message names the matched table row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ConfigError {}

/// Resolve the backend from the environment, per the cubekit-spec §4 table.
///
/// `backend` is `CUBE_BACKEND`, `host` is `CUBE_HOST`, `frame_host` is
/// `CUBE_FRAME_HOST`, and `ctl_exists` is whether `/run/cube/ctl` exists.
///
/// An explicit `CUBE_BACKEND` always wins (an unknown value is fatal). When it
/// is unset, both host vars set → Remote; both unset → Local if the control
/// socket exists else Fallback; exactly one set → a `ConfigError` (A9: refuse to
/// guess a half-specified remote config).
pub fn select_backend(
    backend: Option<&str>,
    host: Option<&str>,
    frame_host: Option<&str>,
    ctl_exists: bool,
) -> Result<BackendKind, ConfigError> {
    match backend {
        Some("local") => Ok(BackendKind::Local),
        Some("remote") => Ok(BackendKind::Remote),
        Some("fallback") => Ok(BackendKind::Fallback),
        Some(other) => Err(ConfigError(format!(
            "CUBE_BACKEND=\"{other}\" is not a known backend \
             (expected one of: local, remote, fallback)"
        ))),
        None => match (host.is_some(), frame_host.is_some()) {
            // Row: (unset) set set → Remote.
            (true, true) => Ok(BackendKind::Remote),
            // Row: (unset) unset unset → Local if /run/cube/ctl exists, else Fallback.
            (false, false) => {
                if ctl_exists {
                    Ok(BackendKind::Local)
                } else {
                    Ok(BackendKind::Fallback)
                }
            }
            // Row: (unset) set unset → ConfigError — refuse to guess.
            (true, false) => Err(ConfigError(
                "CUBE_HOST is set but CUBE_FRAME_HOST is not: a remote backend \
                 needs both — refusing to guess (deviation A9)"
                    .to_owned(),
            )),
            // Row: (unset) unset set → ConfigError.
            (false, true) => Err(ConfigError(
                "CUBE_FRAME_HOST is set but CUBE_HOST is not: a remote backend \
                 needs both — refusing to guess (deviation A9)"
                    .to_owned(),
            )),
        },
    }
}

/// The transport seam the main loop drives (cubekit-spec §4, §5.1).
///
/// One iteration of the loop: [`wait_next`](Backend::wait_next) for pacing,
/// drain lifecycle [`poll_events`](Backend::poll_events) and
/// [`poll_input`](Backend::poll_input), then (while running)
/// [`present`](Backend::present) a rendered strip.
pub trait Backend {
    /// Drain any pending lifecycle events (focus / power / stop / present-acks).
    fn poll_events(&mut self) -> Vec<crate::run::Event>;

    /// Drain any pending semantic input events for this iteration, each tagged
    /// with the originating `player` slot (cube-gamepad spec §"Wire-format
    /// changes"). The control-plane backend reads `player` off `input.event`;
    /// single-source backends (keyboard / local pad) report player `0`.
    fn poll_input(&mut self) -> Vec<(u8, crate::input::RawEvent)>;

    /// Drain this iteration's input as one **ordered** stream of incremental
    /// events and absolute `input.snapshot` resyncs, in wire arrival order.
    /// The main loop drives this method (not [`poll_input`](Backend::poll_input)
    /// directly), so a snapshot is applied exactly between the events that
    /// preceded and followed it — reordering would let a pre-snapshot press
    /// re-create the stuck state the snapshot cleared. Backends without a
    /// snapshot source keep the default: every [`poll_input`](Backend::poll_input)
    /// event, in order, with no snapshots.
    fn poll_input_ordered(&mut self) -> Vec<crate::input::InputMsg> {
        self.poll_input()
            .into_iter()
            .map(|(player, raw)| crate::input::InputMsg::Event(player, raw))
            .collect()
    }

    /// Drain any parameter changes cubed has pushed to this app since the last
    /// call, as `(key, value)` pairs in arrival order (SDS §5.4). The main loop
    /// applies each to the app's [`crate::params::ParamStore`] so a live
    /// `cubectl set <app> <key> <value>` (or a companion/MIDI edit, or a
    /// `preset.load`) reaches the running animation.
    ///
    /// Only the local control-plane backend produces these — cubed auto-delivers
    /// `param.changed` / `params.changed` over the app's own control connection
    /// (its startup `get-all` seed lands through the same channel). The fallback
    /// backend mutates the store directly through the SDK-hosted admin socket, so
    /// it (and the remote backend) keep the default: no pushed changes.
    fn poll_param_changes(&mut self) -> Vec<(String, cube_proto::ParamValue)> {
        Vec::new()
    }

    /// Present a rendered strip (SEQPACKET present / UDP sendto / window blit).
    fn present(&mut self, strip: &crate::render::Strip);

    /// Block until the next frame is due (running) or a wake-up arrives (paused).
    /// `fps` is the current target rate; `running` is the current run state.
    fn wait_next(&mut self, fps: f32, running: bool);

    /// Whether the SDK should host the fallback admin socket (§4.3, §10) for this
    /// backend. The fallback (window) backend returns `true` so `cubectl`/MIDI can
    /// tweak params with no `cubed`; local/remote rely on `cubed`'s control plane.
    fn wants_admin_socket(&self) -> bool {
        false
    }

    // ── Compositor overlay + transition surface (SDS v7 §5.13, §5.7.1, §6.1) ──
    //
    // Reachable from apps through `Frame` (see `crate::app`). Only the local
    // control-plane backend implements them; the others report `NotSupported`.

    /// Acquire a client overlay layer over this connection's own base
    /// (`overlay.acquire`). `input` selects the input mode
    /// ([`OverlayInputMode::Modal`] grabs non-reserved controller input to the
    /// owner while the overlay is shown; [`OverlayInputMode::None`] is purely
    /// visual). `z` is the optional stacking order (daemon default when `None`).
    /// Returns the daemon-assigned `layer` id.
    ///
    /// # Errors
    /// [`OverlayError::NotPermitted`] without overlay capability,
    /// [`OverlayError::Busy`] over the overlay budget, or a transport failure.
    fn acquire_overlay(
        &mut self,
        _input: cube_proto::OverlayInputMode,
        _z: Option<i32>,
    ) -> Result<u32, OverlayError> {
        Err(OverlayError::NotSupported)
    }

    /// Present an `ARGB8888` frame into an overlay `layer` (from
    /// [`acquire_overlay`](Backend::acquire_overlay)). `pixels` is one
    /// `STRIP_WIDTH × STRIP_HEIGHT` strip in `0xAARRGGBB` order.
    ///
    /// # Errors
    /// [`OverlayError::InvalidLayer`] for an unknown layer,
    /// [`OverlayError::Dismissed`] once the daemon has dismissed it, or a
    /// transport failure.
    fn present_overlay(&mut self, _layer: u32, _pixels: &[u32]) -> Result<(), OverlayError> {
        Err(OverlayError::NotSupported)
    }

    /// Release an overlay layer acquired with
    /// [`acquire_overlay`](Backend::acquire_overlay) (`overlay.release`).
    ///
    /// # Errors
    /// A daemon error (e.g. [`OverlayError::NotPermitted`] releasing a foreign
    /// layer) or a transport failure.
    fn release_overlay(&mut self, _layer: u32) -> Result<(), OverlayError> {
        Err(OverlayError::NotSupported)
    }

    /// Request a focus change to `app`, optionally carrying a transition hint
    /// (`launch`). `None` ⇒ the daemon's configured default.
    ///
    /// # Errors
    /// A daemon error or a transport failure.
    fn launch_app(
        &mut self,
        _app: &str,
        _transition: Option<cube_proto::TransitionSpec>,
    ) -> Result<(), OverlayError> {
        Err(OverlayError::NotSupported)
    }

    /// Request a focus change to an already-running `app`, optionally carrying a
    /// transition hint (`focus`).
    ///
    /// # Errors
    /// A daemon error or a transport failure.
    fn focus_app(
        &mut self,
        _app: &str,
        _transition: Option<cube_proto::TransitionSpec>,
    ) -> Result<(), OverlayError> {
        Err(OverlayError::NotSupported)
    }
}
