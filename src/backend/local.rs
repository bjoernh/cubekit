//! The local backend — the production transport on the Pi (cubekit-spec §4.1,
//! SDS §5.1/§6.1). Speaks the `/run/cube/ctl` SEQPACKET control protocol to
//! `cubed`: `hello` (with the v6 version gate) → `register` → register a ring of
//! three sealed `memfd` buffers (passed by `SCM_RIGHTS`) → per-frame `present`
//! → recycle on `buffer.release`.
//!
//! The [`Backend`](super::Backend) trait is synchronous and owns the loop
//! thread, but the protocol is async I/O. We bridge with a dedicated I/O thread
//! running a current-thread tokio runtime that owns the connection and the
//! memfds; channels carry frames out and events in.
//!
//! Pacing is exact triple-buffering: the loop thread holds a free-list of
//! buffer ids (all three free at startup). [`present`](LocalBackend::present)
//! pops a free id, ships the pixels to the I/O thread, and — when all three are
//! in flight — **blocks on `buffer.release`**. The ring never grows to a fourth
//! buffer (cubekit-spec §4.1, the K2 back-pressure criterion).

use std::collections::{HashMap, VecDeque};
use std::io::IoSlice;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use cube_proto::{
    CubeErrno, Event as WireEvent, Format, HelloResult, OverlayInputMode, ParamValue, Request,
    Response, ResponseBody, TransitionSpec,
};
use embedded_graphics::pixelcolor::IntoStorage;
use nix::fcntl::{FcntlArg, SealFlag, fcntl};
use nix::sys::memfd::{MemFdCreateFlag, memfd_create};
use nix::unistd::ftruncate;
use tokio::sync::mpsc as tmpsc;
use tokio_seqpacket::UnixSeqpacket;
use tokio_seqpacket::ancillary::AncillaryMessageWriter;

use crate::backend::OverlayError;
use crate::input::{Axis, Button, InputMsg, InputSnapshot, RawEvent};
use crate::render::Strip;
use crate::run::Event;
use crate::topo::{STRIP_HEIGHT, STRIP_WIDTH};

/// Number of buffers in the present ring (cubekit-spec §4.1).
const NUM_BUFFERS: u32 = 3;
/// Buffers per overlay layer — double-buffered so the app can write one while
/// the daemon copies the other (no single-buffer tearing; R5.2).
const OVERLAY_BUFFERS_PER_LAYER: u32 = 2;
/// How long a correlated `request()` waits for the daemon's response before
/// giving up, so a hung `cubed` cannot wedge the render loop past systemd's stop
/// window (R5.7).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// How many times to retry a `register` that fails with EBADREQ while cubed
/// waits for the supervised unit's MainPID (SDS §5.2). 10 × 50 ms ≈ 0.5 s.
const REGISTER_ATTEMPTS: u32 = 10;
const REGISTER_RETRY_DELAY: Duration = Duration::from_millis(50);
const STRIDE: u32 = STRIP_WIDTH * 2; // RGB565 = 2 bytes/px
/// Bytes in one frame buffer (RGB565, 384×64).
const BUFFER_SIZE: u32 = STRIDE * STRIP_HEIGHT;
/// Overlay layers are ARGB8888 (real alpha for `over` compositing — SDS v7
/// §5.13). 4 bytes/px.
const OVERLAY_STRIDE: u32 = STRIP_WIDTH * 4;
const OVERLAY_BUFFER_SIZE: u32 = OVERLAY_STRIDE * STRIP_HEIGHT;
/// First buffer id handed to overlay layers — past the three base ring ids so
/// overlay buffers never collide with the base triple-buffer.
const FIRST_OVERLAY_BUFFER_ID: u32 = NUM_BUFFERS;

/// A command from the loop thread to the I/O thread.
enum Cmd {
    /// Write `pixels` into buffer `buffer_id` and `present` it at `seq`.
    Present {
        buffer_id: u32,
        seq: u64,
        pixels: Box<[u8]>,
    },
    /// Register the two ARGB8888 double-buffers for a freshly-acquired overlay
    /// `layer` (SDS v7 §5.13, R5.2). The loop thread allocates the ids; the I/O
    /// thread creates the sealed memfds, `buffer.register`s them, records the
    /// `buffer_id → layer` reverse map (for release routing), and replies.
    RegisterOverlayBuffers {
        layer: u32,
        buffer_ids: [u32; OVERLAY_BUFFERS_PER_LAYER as usize],
        reply: mpsc::Sender<anyhow::Result<()>>,
    },
    /// Present an ARGB8888 frame into `buffer_id` of overlay `layer` and send
    /// `present { layer }` (SDS v7 §5.13). The buffer was registered by
    /// [`Cmd::RegisterOverlayBuffers`]; pacing/back-pressure is the loop thread's
    /// job (per-layer free list), so this is a straight write + send.
    PresentOverlay {
        layer: u32,
        buffer_id: u32,
        seq: u64,
        pixels: Box<[u8]>,
    },
    /// Drop an overlay layer's memfds and reverse-map entries on release /
    /// dismissal (resource hygiene, R5.7). Idempotent.
    DropOverlayBuffers {
        buffer_ids: [u32; OVERLAY_BUFFERS_PER_LAYER as usize],
    },
    /// A request that expects a single correlated OK/Err response
    /// (`overlay.acquire` / `overlay.release` / `launch` / `focus`). The I/O
    /// thread assigns the request id, awaits the matching response, and replies.
    Request {
        kind: ReqKind,
        reply: mpsc::Sender<anyhow::Result<Response>>,
    },
    /// Tear down: stop the loop and close the connection.
    Shutdown,
}

/// Loop-thread bookkeeping for one acquired overlay layer (R5.2). Owns the two
/// double-buffer ids and the free-list that paces overlay presents; the memfds
/// themselves live on the I/O thread.
struct OverlayLayer {
    /// The two buffer ids registered for this layer.
    buffer_ids: [u32; OVERLAY_BUFFERS_PER_LAYER as usize],
    /// Buffer ids ready to write into (both free after acquire; refilled as the
    /// daemon releases them).
    free: VecDeque<u32>,
    /// The daemon dismissed this layer (`overlay.dismissed`); presenting into it
    /// is now an error, not a silent send (R5.7).
    dismissed: bool,
    /// Per-layer present sequence (independent of the base ring's `seq`).
    seq: u64,
}

/// The id-less payload of a [`Cmd::Request`]; the I/O thread stamps the request
/// id when it serializes it (keeping id allocation in one place).
enum ReqKind {
    OverlayAcquire {
        z: Option<i32>,
        input: OverlayInputMode,
    },
    OverlayRelease {
        layer: u32,
    },
    Launch {
        app: String,
        transition: Option<TransitionSpec>,
    },
    Focus {
        app: String,
        transition: Option<TransitionSpec>,
    },
}

impl ReqKind {
    /// Build the wire [`Request`] for this payload with the I/O thread's id.
    fn into_request(self, id: u64) -> Request {
        match self {
            ReqKind::OverlayAcquire { z, input } => Request::OverlayAcquire {
                id,
                z,
                input: Some(input),
            },
            ReqKind::OverlayRelease { layer } => Request::OverlayRelease { id, layer },
            ReqKind::Launch { app, transition } => Request::Launch {
                id,
                app,
                transition,
            },
            ReqKind::Focus { app, transition } => Request::Focus {
                id,
                app,
                transition,
            },
        }
    }
}

/// The production SEQPACKET backend (cubekit-spec §4.1).
pub struct LocalBackend {
    cmd_tx: tmpsc::Sender<Cmd>,
    /// Buffer ids `cubed` has released and are free to reuse.
    free_rx: Receiver<u32>,
    event_rx: Receiver<Event>,
    input_rx: Receiver<InputMsg>,
    /// Parameter changes cubed has pushed for this app: the startup `get-all`
    /// seed, then every `param.changed` / `params.changed` fan-out over the
    /// control connection. Drained by [`poll_param_changes`](super::Backend::poll_param_changes).
    param_rx: Receiver<(String, ParamValue)>,
    /// One token per inbound message — lets [`wait_next`](Self::wait_next) park
    /// while paused and wake promptly on any event.
    wake_rx: Receiver<()>,
    io: Option<JoinHandle<()>>,
    /// Locally-held free buffer ids (all three at startup).
    free: VecDeque<u32>,
    seq: u64,
    /// Overlay layers this connection has acquired, keyed by the daemon-assigned
    /// layer id (SDS v7 §5.13). Each owns its double-buffer free-list.
    overlays: HashMap<u32, OverlayLayer>,
    /// Next overlay buffer id to hand out — past the base ring so overlay buffers
    /// never collide with the base triple-buffer.
    next_overlay_buffer_id: u32,
    /// Overlay buffer ids the daemon has released, to refill the per-layer free
    /// lists. Kept **separate** from the base `free_rx` so an overlay release can
    /// never poison the base ring (R5.1 — the free-ring poisoning fix).
    overlay_free_rx: Receiver<u32>,
}

impl LocalBackend {
    /// Connect using the environment: `CUBE_HOST`/`CUBE_SOCKET` for the socket
    /// path (default `/run/cube/ctl`) and `CUBE_REGISTER_MODE` for the register
    /// mode (default `supervised`, i.e. launched by `cubed`).
    ///
    /// # Errors
    /// Fails if the socket cannot be reached, the daemon is pre-v6, or
    /// registration is rejected.
    pub fn new(app_name: &str) -> anyhow::Result<Self> {
        let path = resolve_socket_path();
        let mode = std::env::var("CUBE_REGISTER_MODE").unwrap_or_else(|_| "supervised".to_owned());
        Self::connect(app_name, path, mode)
    }

    /// Connect to an explicit socket path with an explicit register mode (the
    /// seam the mock-cubed tests drive).
    ///
    /// # Errors
    /// As [`new`](Self::new).
    pub fn connect(app_name: &str, socket_path: PathBuf, mode: String) -> anyhow::Result<Self> {
        let (cmd_tx, cmd_rx) = tmpsc::channel::<Cmd>(NUM_BUFFERS as usize + 1);
        let (free_tx, free_rx) = mpsc::channel::<u32>();
        let (overlay_free_tx, overlay_free_rx) = mpsc::channel::<u32>();
        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let (input_tx, input_rx) = mpsc::channel::<InputMsg>();
        let (param_tx, param_rx) = mpsc::channel::<(String, ParamValue)>();
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<anyhow::Result<()>>();

        let name = app_name.to_owned();
        let io = std::thread::Builder::new()
            .name("cubekit-local-io".to_owned())
            .spawn(move || {
                io_main(
                    socket_path,
                    name,
                    mode,
                    cmd_rx,
                    &free_tx,
                    &overlay_free_tx,
                    &event_tx,
                    &input_tx,
                    &param_tx,
                    &wake_tx,
                    &ready_tx,
                );
            })
            .context("spawning the local backend I/O thread")?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                cmd_tx,
                free_rx,
                event_rx,
                input_rx,
                param_rx,
                wake_rx,
                io: Some(io),
                free: (0..NUM_BUFFERS).collect(),
                seq: 0,
                overlays: HashMap::new(),
                next_overlay_buffer_id: NUM_BUFFERS,
                overlay_free_rx,
            }),
            Ok(Err(e)) => {
                let _ = io.join();
                Err(e)
            }
            Err(_) => {
                let _ = io.join();
                bail!("local backend I/O thread exited before signalling readiness")
            }
        }
    }
}

/// Private helpers backing the compositor overlay + transition API (SDS v7
/// §5.13, §5.7.1, §6.1). The public surface lives on the [`super::Backend`]
/// impl; these keep the id allocation, per-layer pacing, and request/response
/// correlation in one place.
impl LocalBackend {
    /// Reclaim every overlay buffer id the daemon has released since the last
    /// call, distributing each into its owning layer's free-list (R5.1: overlay
    /// releases feed **this** channel, never the base ring). Stale ids for
    /// dropped layers are ignored.
    fn reclaim_overlay_free(&mut self) {
        while let Ok(buffer_id) = self.overlay_free_rx.try_recv() {
            self.return_overlay_buffer(buffer_id);
        }
    }

    /// Pop a free double-buffer id for `layer`, blocking on the overlay release
    /// channel when both are in flight (R5.2 back-pressure). Releases for other
    /// layers seen while waiting are distributed, not dropped. `None` only if the
    /// I/O thread is gone.
    fn next_overlay_buffer(&mut self, layer: u32) -> Option<u32> {
        self.reclaim_overlay_free();
        loop {
            if let Some(state) = self.overlays.get_mut(&layer)
                && let Some(id) = state.free.pop_front()
            {
                return Some(id);
            }
            // Both buffers in flight — wait for the daemon to release one.
            match self.overlay_free_rx.recv() {
                Ok(buffer_id) => self.return_overlay_buffer(buffer_id),
                Err(_) => return None,
            }
        }
    }

    /// Push a released overlay buffer id back onto its owning layer's free-list.
    fn return_overlay_buffer(&mut self, buffer_id: u32) {
        for layer in self.overlays.values_mut() {
            if layer.buffer_ids.contains(&buffer_id) {
                if !layer.free.contains(&buffer_id) {
                    layer.free.push_back(buffer_id);
                }
                return;
            }
        }
    }

    /// Send a correlated request to the I/O thread and block for its response,
    /// bounded by [`REQUEST_TIMEOUT`] so a hung daemon cannot wedge the loop.
    fn request(&mut self, kind: ReqKind) -> anyhow::Result<Response> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.cmd_tx
            .blocking_send(Cmd::Request {
                kind,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("local backend I/O thread is gone"))?;
        match reply_rx.recv_timeout(REQUEST_TIMEOUT) {
            Ok(res) => res,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(anyhow!(
                "cubed did not answer within {REQUEST_TIMEOUT:?} (daemon hung?)"
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(anyhow!("local backend I/O thread dropped the reply"))
            }
        }
    }
}

/// Map a daemon error/transport failure from a correlated overlay request into
/// the typed [`OverlayError`] taxonomy (R5.6). `label` names the verb for the
/// transport variant.
fn overlay_error(resp: Response, label: &str) -> OverlayError {
    match resp.body {
        ResponseBody::Result { .. } => {
            OverlayError::Transport(format!("{label}: server replied not-ok"))
        }
        ResponseBody::Error { error } => match error.code {
            CubeErrno::EPERM => OverlayError::NotPermitted,
            CubeErrno::EBUSY => OverlayError::Busy,
            CubeErrno::ENOENT => OverlayError::InvalidLayer(0),
            code => OverlayError::Transport(format!("{label}: {code:?}: {}", error.message)),
        },
    }
}

impl std::fmt::Debug for LocalBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalBackend")
            .field("free", &self.free)
            .field("seq", &self.seq)
            .finish_non_exhaustive()
    }
}

impl super::Backend for LocalBackend {
    fn poll_events(&mut self) -> Vec<Event> {
        let events: Vec<Event> = self.event_rx.try_iter().collect();
        // Resource hygiene (R5.7): a dismissed overlay's buffers are useless —
        // mark the layer dismissed (so a later present errors instead of silently
        // sending into a torn-down layer) and drop its memfds on the I/O thread.
        for ev in &events {
            if let Event::OverlayDismissed { layer, .. } = ev
                && let Some(state) = self.overlays.get_mut(layer)
                && !state.dismissed
            {
                state.dismissed = true;
                let buffer_ids = state.buffer_ids;
                let _ = self
                    .cmd_tx
                    .blocking_send(Cmd::DropOverlayBuffers { buffer_ids });
            }
        }
        events
    }

    fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
        // Raw-event view: snapshots are dropped. The main loop drives
        // `poll_input_ordered`, which preserves them (and their ordering).
        self.input_rx
            .try_iter()
            .filter_map(|msg| match msg {
                InputMsg::Event(player, raw) => Some((player, raw)),
                InputMsg::Snapshot(..) => None,
            })
            .collect()
    }

    fn poll_input_ordered(&mut self) -> Vec<InputMsg> {
        self.input_rx.try_iter().collect()
    }

    fn poll_param_changes(&mut self) -> Vec<(String, ParamValue)> {
        self.param_rx.try_iter().collect()
    }

    fn acquire_overlay(
        &mut self,
        input: OverlayInputMode,
        z: Option<i32>,
    ) -> Result<u32, OverlayError> {
        // 1) Ask the daemon for a layer over our own base.
        let resp = self
            .request(ReqKind::OverlayAcquire { z, input })
            .map_err(|e| OverlayError::Transport(e.to_string()))?;
        let layer = match resp.body {
            ResponseBody::Result { result } if resp.ok => {
                let result = result.ok_or_else(|| {
                    OverlayError::Transport("overlay.acquire OK without a result body".to_owned())
                })?;
                let layer = result
                    .get("layer")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| {
                        OverlayError::Transport(
                            "overlay.acquire result missing a `layer` id".to_owned(),
                        )
                    })?;
                u32::try_from(layer).map_err(|_| {
                    OverlayError::Transport("overlay.acquire layer id out of range".to_owned())
                })?
            }
            _ => return Err(overlay_error(resp, "overlay.acquire")),
        };

        // 2) Register the two double-buffers for this layer up front (R5.2). On
        //    failure, best-effort release the acquired layer so we don't leak it.
        let buffer_ids = [self.next_overlay_buffer_id, self.next_overlay_buffer_id + 1];
        self.next_overlay_buffer_id += OVERLAY_BUFFERS_PER_LAYER;
        let (reply_tx, reply_rx) = mpsc::channel();
        self.cmd_tx
            .blocking_send(Cmd::RegisterOverlayBuffers {
                layer,
                buffer_ids,
                reply: reply_tx,
            })
            .map_err(|_| OverlayError::Transport("local backend I/O thread is gone".to_owned()))?;
        match reply_rx.recv_timeout(REQUEST_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = self.request(ReqKind::OverlayRelease { layer });
                return Err(OverlayError::Transport(format!(
                    "registering overlay buffers: {e}"
                )));
            }
            Err(_) => {
                let _ = self.request(ReqKind::OverlayRelease { layer });
                return Err(OverlayError::Transport(
                    "registering overlay buffers timed out".to_owned(),
                ));
            }
        }

        self.overlays.insert(
            layer,
            OverlayLayer {
                buffer_ids,
                free: buffer_ids.iter().copied().collect(),
                dismissed: false,
                seq: 0,
            },
        );
        Ok(layer)
    }

    fn present_overlay(&mut self, layer: u32, pixels: &[u32]) -> Result<(), OverlayError> {
        let expected = (STRIP_WIDTH * STRIP_HEIGHT) as usize;
        if pixels.len() != expected {
            tracing::warn!(
                got = pixels.len(),
                expected,
                "present_overlay: wrong frame length, dropping"
            );
            return Ok(());
        }
        // Guard: a dismissed or never-acquired layer must error, not silently
        // send into a torn-down layer (R5.7).
        match self.overlays.get(&layer) {
            None => return Err(OverlayError::InvalidLayer(layer)),
            Some(state) if state.dismissed => return Err(OverlayError::Dismissed(layer)),
            Some(_) => {}
        }
        // Pacing (R5.2): pop a free double-buffer, blocking on an overlay release
        // when both are in flight. Never touches the base ring.
        let Some(buffer_id) = self.next_overlay_buffer(layer) else {
            return Err(OverlayError::Transport(
                "local backend I/O thread is gone".to_owned(),
            ));
        };
        let seq = {
            let state = self.overlays.get_mut(&layer).expect("layer present");
            state.seq += 1;
            state.seq
        };
        let bytes = argb_to_bytes(pixels);
        self.cmd_tx
            .blocking_send(Cmd::PresentOverlay {
                layer,
                buffer_id,
                seq,
                pixels: bytes,
            })
            .map_err(|_| OverlayError::Transport("local backend I/O thread is gone".to_owned()))
    }

    fn release_overlay(&mut self, layer: u32) -> Result<(), OverlayError> {
        let resp = self
            .request(ReqKind::OverlayRelease { layer })
            .map_err(|e| OverlayError::Transport(e.to_string()))?;
        if !resp.ok || matches!(resp.body, ResponseBody::Error { .. }) {
            return Err(overlay_error(resp, "overlay.release"));
        }
        // Drop the layer's local state + memfds (R5.7).
        if let Some(state) = self.overlays.remove(&layer) {
            let _ = self.cmd_tx.blocking_send(Cmd::DropOverlayBuffers {
                buffer_ids: state.buffer_ids,
            });
        }
        Ok(())
    }

    fn launch_app(
        &mut self,
        app: &str,
        transition: Option<TransitionSpec>,
    ) -> Result<(), OverlayError> {
        let resp = self
            .request(ReqKind::Launch {
                app: app.to_owned(),
                transition,
            })
            .map_err(|e| OverlayError::Transport(e.to_string()))?;
        if !resp.ok || matches!(resp.body, ResponseBody::Error { .. }) {
            return Err(overlay_error(resp, "launch"));
        }
        Ok(())
    }

    fn focus_app(
        &mut self,
        app: &str,
        transition: Option<TransitionSpec>,
    ) -> Result<(), OverlayError> {
        let resp = self
            .request(ReqKind::Focus {
                app: app.to_owned(),
                transition,
            })
            .map_err(|e| OverlayError::Transport(e.to_string()))?;
        if !resp.ok || matches!(resp.body, ResponseBody::Error { .. }) {
            return Err(overlay_error(resp, "focus"));
        }
        Ok(())
    }

    fn present(&mut self, strip: &Strip) {
        // Reclaim everything cubed has released since the last present.
        while let Ok(id) = self.free_rx.try_recv() {
            self.free.push_back(id);
        }
        // Back-pressure: if all three buffers are in flight, block until cubed
        // releases one. The ring never allocates a fourth buffer.
        let buffer_id = match self.free.pop_front() {
            Some(id) => id,
            None => match self.free_rx.recv() {
                Ok(id) => id,
                // I/O thread gone — drop the frame.
                Err(_) => return,
            },
        };
        self.seq += 1;
        let pixels = strip_to_bytes(strip);
        // Channel is bounded at NUM_BUFFERS+1 and we never have more than
        // NUM_BUFFERS in flight, so this does not block in practice.
        let _ = self.cmd_tx.blocking_send(Cmd::Present {
            buffer_id,
            seq: self.seq,
            pixels,
        });
    }

    fn wait_next(&mut self, _fps: f32, running: bool) {
        if running {
            // Paced by buffer releases inside `present`; just drain stale wake
            // tokens so they do not accumulate.
            while self.wake_rx.try_recv().is_ok() {}
        } else {
            // Paused: park until the next inbound event (focus/power) or a short
            // timeout, so resume is prompt without busy-waiting.
            let _ = self.wake_rx.recv_timeout(Duration::from_millis(100));
        }
    }
}

impl Drop for LocalBackend {
    fn drop(&mut self) {
        let _ = self.cmd_tx.blocking_send(Cmd::Shutdown);
        if let Some(io) = self.io.take() {
            let _ = io.join();
        }
    }
}

/// Resolve the control-socket path from the environment, mirroring
/// `submit-test-frame`: `CUBE_HOST` (stripping a leading `unix:`), then
/// `CUBE_SOCKET`, then the well-known `/run/cube/ctl`.
fn resolve_socket_path() -> PathBuf {
    if let Ok(host) = std::env::var("CUBE_HOST") {
        let p = host.strip_prefix("unix:").unwrap_or(&host);
        return PathBuf::from(p);
    }
    if let Ok(sock) = std::env::var("CUBE_SOCKET") {
        return PathBuf::from(sock);
    }
    PathBuf::from("/run/cube/ctl")
}

/// Pack a rendered strip into a little-endian RGB565 byte buffer.
fn strip_to_bytes(strip: &Strip) -> Box<[u8]> {
    let mut bytes = Vec::with_capacity(BUFFER_SIZE as usize);
    for px in strip.pixels() {
        bytes.extend_from_slice(&px.into_storage().to_le_bytes());
    }
    bytes.into_boxed_slice()
}

// ─────────────────────────────────────────────────────────────────────────────
// I/O thread
// ─────────────────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments, reason = "internal thread entry point")]
fn io_main(
    socket_path: PathBuf,
    name: String,
    mode: String,
    mut cmd_rx: tmpsc::Receiver<Cmd>,
    free_tx: &mpsc::Sender<u32>,
    overlay_free_tx: &mpsc::Sender<u32>,
    event_tx: &mpsc::Sender<Event>,
    input_tx: &mpsc::Sender<InputMsg>,
    param_tx: &mpsc::Sender<(String, ParamValue)>,
    wake_tx: &mpsc::Sender<()>,
    ready_tx: &mpsc::Sender<anyhow::Result<()>>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = ready_tx.send(Err(anyhow!("building the local backend runtime: {e}")));
            return;
        }
    };

    rt.block_on(async move {
        let (conn, memfds) = match setup(&socket_path, &name, &mode, param_tx).await {
            Ok(x) => x,
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };
        let _ = ready_tx.send(Ok(()));
        run_loop(
            &conn,
            &memfds,
            &mut cmd_rx,
            free_tx,
            overlay_free_tx,
            event_tx,
            input_tx,
            param_tx,
            wake_tx,
        )
        .await;
    });
}

/// Connect, handshake (with the v6 gate), register, and register the three
/// sealed memfd buffers. Returns the live connection and the owned memfds.
async fn setup(
    socket_path: &std::path::Path,
    name: &str,
    mode: &str,
    param_tx: &mpsc::Sender<(String, ParamValue)>,
) -> anyhow::Result<(UnixSeqpacket, Vec<OwnedFd>)> {
    let conn = UnixSeqpacket::connect(socket_path)
        .await
        .with_context(|| format!("connecting to {}", socket_path.display()))?;

    // hello + v6 version gate (cubekit-spec §3.5).
    send_json(
        &conn,
        &Request::Hello {
            id: 1,
            protocol_version: cube_proto::PROTOCOL_VERSION.to_owned(),
        },
    )
    .await?;
    let hello = recv_response(&conn).await?;
    let result = expect_ok(hello, "hello")?;
    let hello: HelloResult = serde_json::from_value(result.unwrap_or(serde_json::Value::Null))
        .context("decoding hello result")?;
    let minor = parse_minor(&hello.protocol_version)
        .ok_or_else(|| anyhow!("cubed sent an unparseable protocol version: {hello:?}"))?;
    if minor < 1 {
        bail!(
            "cubed speaks protocol {} but cubekit requires v6 (protocol 1.1+); \
             upgrade cubed",
            hello.protocol_version
        );
    }

    // register. A supervised register transiently fails with EBADREQ while
    // `cubed` waits for systemd to publish the launched unit's MainPID, which it
    // checks against the connection's peer PID (SDS §5.2). cubekit apps start
    // fast and often register before that PID is known, so retry briefly; the
    // race clears within a few tens of milliseconds once MainPID is published.
    let mut last_detail: Option<String> = None;
    let mut registered = false;
    for _ in 0..REGISTER_ATTEMPTS {
        send_json(
            &conn,
            &Request::Register {
                id: 2,
                name: name.to_owned(),
                mode: mode.to_owned(),
                session_token: None,
            },
        )
        .await?;
        let reg = recv_response(&conn).await?;
        match &reg.body {
            ResponseBody::Error { error } if error.code == CubeErrno::EBADREQ => {
                last_detail = Some(error.message.clone());
                tokio::time::sleep(REGISTER_RETRY_DELAY).await;
            }
            _ => {
                expect_ok(reg, "register")?;
                registered = true;
                break;
            }
        }
    }
    if !registered {
        bail!(
            "cubed rejected register with EBADREQ after {REGISTER_ATTEMPTS} attempts \
             ({}). Either the app is not running as the `cube-app` user (for a dev \
             run: `sudo -u cube-app CUBE_REGISTER_MODE=dev <binary>`), or cubed never \
             published the supervised unit's MainPID.",
            last_detail.as_deref().unwrap_or("no detail")
        );
    }

    // Register the three sealed memfd buffers via SCM_RIGHTS.
    let mut memfds = Vec::with_capacity(NUM_BUFFERS as usize);
    for buffer_id in 0..NUM_BUFFERS {
        let fd = make_sealed_memfd(BUFFER_SIZE)
            .with_context(|| format!("creating buffer {buffer_id}"))?;
        send_json_with_fd(
            &conn,
            &Request::BufferRegister {
                id: 3 + u64::from(buffer_id),
                buffer_id,
                format: Format::Rgb565,
                width: STRIP_WIDTH,
                height: STRIP_HEIGHT,
                stride: STRIDE,
                size: BUFFER_SIZE,
            },
            &fd,
        )
        .await?;
        expect_ok(recv_response(&conn).await?, "buffer.register")?;
        memfds.push(fd);
    }

    seed_params(&conn, name, param_tx).await;

    Ok((conn, memfds))
}

/// Seed the app's ParamStore from cubed's authoritative values (SDS §5.4;
/// libcube's `fetchInitialParams` does the same). cubed owns the persisted
/// parameter store and validated any `set` issued while this app was stopped;
/// `get-all` pulls that current snapshot so the first frame renders with the
/// right values, and the subsequent `param.changed` fan-out keeps it live.
///
/// Best-effort and bounded by [`REQUEST_TIMEOUT`] (as every other correlated
/// request here): a daemon — real or, in tests, an intentionally minimal mock —
/// that never answers `get-all` must not hang [`setup`] forever; a failure or
/// timeout is logged and the app falls back to its schema/persisted defaults.
async fn seed_params(
    conn: &UnixSeqpacket,
    name: &str,
    param_tx: &mpsc::Sender<(String, ParamValue)>,
) {
    match tokio::time::timeout(REQUEST_TIMEOUT, seed_params_via_get_all(conn, name)).await {
        Ok(Ok(seed)) => {
            for (key, value) in seed {
                let _ = param_tx.send((key, value));
            }
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "get-all param seed failed; using local defaults");
        }
        Err(_) => {
            tracing::warn!(
                timeout = ?REQUEST_TIMEOUT,
                "get-all param seed timed out; using local defaults"
            );
        }
    }
}

/// Issue `get-all` for `name` and return cubed's current `(key, value)` snapshot.
/// The response body is `{ "seq": u64, "values": { key: ParamValue } }`
/// (`cubed` packet_dispatch `GetAll`).
async fn seed_params_via_get_all(
    conn: &UnixSeqpacket,
    name: &str,
) -> anyhow::Result<Vec<(String, ParamValue)>> {
    send_json(
        conn,
        &Request::GetAll {
            id: 100,
            app: name.to_owned(),
        },
    )
    .await?;
    let result = expect_ok(recv_response(conn).await?, "get-all")?;
    let values = result
        .as_ref()
        .and_then(|v| v.get("values"))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let map: std::collections::BTreeMap<String, ParamValue> =
        serde_json::from_value(values).context("decoding get-all values")?;
    Ok(map.into_iter().collect())
}

/// The steady-state I/O loop: forward `present` commands and route inbound
/// events until the loop thread asks to shut down or the connection closes.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "internal I/O loop entry point — one select over every cmd + event"
)]
async fn run_loop(
    conn: &UnixSeqpacket,
    memfds: &[OwnedFd],
    cmd_rx: &mut tmpsc::Receiver<Cmd>,
    free_tx: &mpsc::Sender<u32>,
    overlay_free_tx: &mpsc::Sender<u32>,
    event_tx: &mpsc::Sender<Event>,
    input_tx: &mpsc::Sender<InputMsg>,
    param_tx: &mpsc::Sender<(String, ParamValue)>,
    wake_tx: &mpsc::Sender<()>,
) {
    let mut next_id: u64 = 1000;
    // Overlay double-buffers, keyed by buffer id (the loop thread allocates the
    // ids and paces presents; SDS v7 §5.13, R5.2). `overlay_layer_of` is the
    // reverse map so a `buffer.release` can be routed to the right layer even if
    // the daemon omits the `layer` field.
    let mut overlay_fds: HashMap<u32, OwnedFd> = HashMap::new();
    let mut overlay_layer_of: HashMap<u32, u32> = HashMap::new();
    // Supervised stop reaches the app as a bare `SIGTERM` from systemd
    // (`cube-app@.service` sets `KillSignal=SIGTERM`, SDS §5.2). Catch it so the
    // run loop can fire `on_stop` within the stop budget; without a handler the
    // default disposition terminates the process before the control-socket EOF
    // (the only other `Event::Sigterm` source) is ever observed. Registration
    // only fails in pathological environments — fall back to the EOF path.
    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    loop {
        tokio::select! {
            biased;
            () = async {
                match sigterm.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {
                // Treat as a supervised stop (cubekit-spec §3.2 "bare SIGTERM").
                let _ = event_tx.send(Event::Sigterm);
                let _ = wake_tx.send(());
                break;
            }
            cmd = cmd_rx.recv() => match cmd {
                Some(Cmd::Present { buffer_id, seq, pixels }) => {
                    let Some(fd) = memfds.get(buffer_id as usize) else { continue };
                    if let Err(e) = nix::sys::uio::pwrite(fd, &pixels, 0) {
                        tracing::warn!(error = %e, buffer_id, "pwrite into memfd failed");
                        continue;
                    }
                    next_id += 1;
                    if let Err(e) = send_json(conn, &Request::Present {
                        id: next_id,
                        seq,
                        buffer_id,
                        damage: None, // TODO(damage): Strip does not track damage yet.
                        layer: None,  // base layer (v6 behaviour); overlays land in the backend API.
                    }).await {
                        tracing::warn!(error = %e, "sending present failed");
                    }
                }
                Some(Cmd::RegisterOverlayBuffers { layer, buffer_ids, reply }) => {
                    let result = register_overlay_buffers_io(
                        conn,
                        &mut overlay_fds,
                        &mut overlay_layer_of,
                        &mut next_id,
                        layer,
                        buffer_ids,
                        free_tx,
                        overlay_free_tx,
                        event_tx,
                        input_tx,
                        param_tx,
                        wake_tx,
                    )
                    .await;
                    let _ = reply.send(result);
                }
                Some(Cmd::PresentOverlay { layer, buffer_id, seq, pixels }) => {
                    let Some(fd) = overlay_fds.get(&buffer_id) else {
                        tracing::warn!(layer, buffer_id, "overlay present into an unknown buffer, dropping");
                        continue;
                    };
                    if let Err(e) = nix::sys::uio::pwrite(fd, &pixels, 0) {
                        tracing::warn!(error = %e, layer, buffer_id, "pwrite into overlay memfd failed");
                        continue;
                    }
                    next_id += 1;
                    if let Err(e) = send_json(conn, &Request::Present {
                        id: next_id,
                        seq,
                        buffer_id,
                        damage: None,
                        layer: Some(layer),
                    }).await {
                        tracing::warn!(error = %e, layer, "sending overlay present failed");
                    }
                }
                Some(Cmd::DropOverlayBuffers { buffer_ids }) => {
                    for id in buffer_ids {
                        overlay_fds.remove(&id);
                        overlay_layer_of.remove(&id);
                    }
                }
                Some(Cmd::Request { kind, reply }) => {
                    next_id += 1;
                    let req = kind.into_request(next_id);
                    let result = send_request(
                        conn, next_id, &req, free_tx, overlay_free_tx, event_tx, input_tx,
                        param_tx, wake_tx, &overlay_layer_of,
                    )
                    .await;
                    // If the request hit the wire but the connection then died,
                    // surface that to the waiting caller instead of hanging.
                    let _ = reply.send(result);
                }
                Some(Cmd::Shutdown) | None => break,
            },
            res = recv_packet(conn) => {
                if let Ok(bytes) = res {
                    route_packet(&bytes, free_tx, overlay_free_tx, &overlay_layer_of, event_tx, input_tx, param_tx, wake_tx);
                } else {
                    // cubed closed the connection — treat as a supervised stop.
                    let _ = event_tx.send(Event::Sigterm);
                    let _ = wake_tx.send(());
                    break;
                }
            },
        }
    }
}

/// Decode one inbound packet and fan it out to the loop-thread channels.
///
/// `overlay_layer_of` is the I/O thread's `buffer_id → layer` reverse map, used
/// to route a `buffer.release` for an overlay buffer to the overlay free channel
/// instead of the base ring (R5.1).
#[allow(clippy::too_many_arguments, reason = "internal packet router")]
fn route_packet(
    bytes: &[u8],
    free_tx: &mpsc::Sender<u32>,
    overlay_free_tx: &mpsc::Sender<u32>,
    overlay_layer_of: &HashMap<u32, u32>,
    event_tx: &mpsc::Sender<Event>,
    input_tx: &mpsc::Sender<InputMsg>,
    param_tx: &mpsc::Sender<(String, ParamValue)>,
    wake_tx: &mpsc::Sender<()>,
) {
    // Events carry an `"event"` discriminator; responses carry `"id"`/`"ok"`.
    let is_event = serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .is_some_and(|v| v.get("event").is_some());
    if !is_event {
        // A response to one of our requests. Surface errors, otherwise ignore.
        if let Ok(resp) = serde_json::from_slice::<Response>(bytes)
            && let ResponseBody::Error { error } = &resp.body
        {
            tracing::warn!(code = ?error.code, "cubed returned an error response");
        }
        return;
    }

    let Ok(event) = serde_json::from_slice::<WireEvent>(bytes) else {
        // A genuinely unparseable packet — dropped. Note an `overlay.dismissed`
        // with a `reason` token this build does not know no longer lands here:
        // `OverlayDismissReason::Unknown` (`#[serde(other)]`)
        // makes that strict decode always succeed, so the former tolerant
        // recovery path (R5.5) is no longer needed.
        return;
    };
    let send_event = |e: Event| {
        let _ = event_tx.send(e);
    };
    match event {
        WireEvent::PresentDisplayed { .. } => send_event(Event::PresentAccepted),
        // R5.1: route by the `layer` field (R4.1) or, defensively, by the id
        // range the backend itself allocated. Overlay releases feed the overlay
        // free channel; only true base-ring ids refill the base triple-buffer, so
        // an overlay release can never poison the base ring and silently drop base
        // frames.
        WireEvent::BufferRelease {
            buffer_id, layer, ..
        } => {
            let is_overlay = layer.is_some()
                || overlay_layer_of.contains_key(&buffer_id)
                || buffer_id >= FIRST_OVERLAY_BUFFER_ID;
            if is_overlay {
                let _ = overlay_free_tx.send(buffer_id);
            } else {
                let _ = free_tx.send(buffer_id);
            }
        }
        WireEvent::FocusGained => send_event(Event::FocusGained),
        WireEvent::FocusLost { reason } => {
            use cube_proto::event::FocusLostReason;
            send_event(if reason == FocusLostReason::Stopping {
                Event::Stopping
            } else {
                Event::FocusLost
            });
        }
        WireEvent::PowerState { state, .. } => {
            use cube_proto::event::PowerState;
            send_event(match state {
                PowerState::Active => Event::PowerActive,
                PowerState::Blanked => Event::PowerBlanked,
            });
        }
        WireEvent::InputEvent {
            kind,
            code,
            value,
            player,
            ..
        } => {
            for raw in map_input(&kind, &code, value) {
                let _ = input_tx.send(InputMsg::Event(player, raw));
            }
        }
        // The per-player connect/disconnect events (cube-gamepad §"Wire-format
        // changes") are `RawEvent::Connected`'s wire source. `InputDeviceState`
        // is the pre-multiplayer spelling, kept for back-compat → player 0.
        WireEvent::InputPlayerConnected { player, .. } => {
            let _ = input_tx.send(InputMsg::Event(player, RawEvent::Connected(true)));
        }
        WireEvent::InputPlayerDisconnected { player } => {
            let _ = input_tx.send(InputMsg::Event(player, RawEvent::Connected(false)));
        }
        WireEvent::InputDeviceState { connected, .. } => {
            let _ = input_tx.send(InputMsg::Event(0, RawEvent::Connected(connected)));
        }
        // A client overlay this app acquired is no longer composed; surface it so
        // the app stops presenting into that layer (SDS v7 §5.13, §6.1).
        WireEvent::OverlayDismissed { layer, reason } => {
            send_event(Event::OverlayDismissed { layer, reason });
        }
        // Parameter fan-out: cubed auto-subscribes each registered app to its own
        // `param.changed` / `params.changed` and delivers them here (SDS §5.4).
        // Forward the (key, value) pairs so the main loop applies them to the
        // app's ParamStore — without this a `cubectl set` never reaches the
        // running animation. The `app`/`seq`/`source` fields are cubed's routing
        // metadata; the app store is single-writer here and needs only the value.
        WireEvent::ParamChanged { key, value, .. } => {
            let _ = param_tx.send((key, value));
        }
        WireEvent::ParamsChanged { values, .. } => {
            for (key, value) in values {
                let _ = param_tx.send((key, value));
            }
        }
        // An `input.snapshot` is an ABSOLUTE resync (post-`input.dropped`
        // recovery, focus-gain seam): forward it as such, so the joystick
        // clears any stuck button whose release was dropped and does not
        // fabricate press edges for standing state. (Replaying the held set as
        // press events — the old behaviour — could neither release stale keys
        // nor avoid spurious `just_pressed` edges.)
        WireEvent::InputSnapshot {
            keys, abs, player, ..
        } => {
            let _ = input_tx.send(InputMsg::Snapshot(player, snapshot_to_input(&keys, &abs)));
        }
        _ => {} // other events are not surfaced to the app
    }
    // Every inbound packet wakes a paused loop.
    let _ = wake_tx.send(());
}

/// Convert a wire `input.snapshot` (held key names + abs axis state) into the
/// SDK's absolute [`InputSnapshot`] resync. Held keys map through the same
/// `button_for` table as live events; a raw hat axis folds into the held dpad
/// buttons, and the stick axes normalize like live `abs` events.
fn snapshot_to_input(
    keys: &std::collections::BTreeMap<String, i32>,
    abs: &std::collections::BTreeMap<String, i32>,
) -> InputSnapshot {
    let mut held: Vec<Button> = keys
        .iter()
        .filter(|&(_, value)| *value != 0)
        .filter_map(|(code, _)| button_for(code))
        .collect();
    let mut axes = Vec::new();
    for (code, value) in abs {
        match code.as_str() {
            "abs_hat0x" if *value < 0 => held.push(Button::DPadLeft),
            "abs_hat0x" if *value > 0 => held.push(Button::DPadRight),
            "abs_hat0y" if *value < 0 => held.push(Button::DPadUp),
            "abs_hat0y" if *value > 0 => held.push(Button::DPadDown),
            "abs_x" => axes.push((Axis::LeftX, normalize_axis(*value))),
            "abs_y" => axes.push((Axis::LeftY, normalize_axis(*value))),
            _ => {}
        }
    }
    InputSnapshot { held, axes }
}

/// Map a `cubed` `input.event` (evdev wire name + value) to cubekit input
/// events. Controller code→button assignments are the standard gamepad layout;
/// they are validated against the real controller at K2.
fn map_input(kind: &str, code: &str, value: i32) -> Vec<RawEvent> {
    match kind {
        // cube-input renders keyboard keys as "key" and gamepad buttons
        // (the evdev BTN_* range — what the controller actually sends) as
        // "btn"; both carry button semantics for apps.
        "key" | "btn" => {
            let pressed = value != 0;
            match button_for(code) {
                Some(b) => vec![RawEvent::Button(b, pressed)],
                None => Vec::new(),
            }
        }
        "abs" => match code {
            // D-pad hat: one axis, two directions; value 0 releases both.
            "abs_hat0x" => vec![
                RawEvent::Button(Button::DPadLeft, value < 0),
                RawEvent::Button(Button::DPadRight, value > 0),
            ],
            "abs_hat0y" => vec![
                RawEvent::Button(Button::DPadUp, value < 0),
                RawEvent::Button(Button::DPadDown, value > 0),
            ],
            "abs_x" => vec![RawEvent::Axis(Axis::LeftX, normalize_axis(value))],
            "abs_y" => vec![RawEvent::Axis(Axis::LeftY, normalize_axis(value))],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn button_for(code: &str) -> Option<Button> {
    Some(match code {
        "btn_a" | "btn_south" => Button::A,
        "btn_b" | "btn_east" => Button::B,
        "btn_x" | "btn_west" => Button::X,
        "btn_y" | "btn_north" => Button::Y,
        "btn_tl" => Button::ShoulderLeft,
        "btn_tr" => Button::ShoulderRight,
        "btn_thumbl" => Button::StickLeft,
        "btn_thumbr" => Button::StickRight,
        "btn_start" => Button::Start,
        "btn_select" => Button::Select,
        "btn_mode" => Button::Guide,
        // cube-input renders the canonical dpad by its bare wire name
        // (`Button::wire_name`: "up"/"down"/"left"/"right") — including the
        // axis→dpad fold for stick/0..255 pads (e.g. 8BitDo Zero). Decode those
        // here, with `btn_dpad_*` kept as aliases for raw hat-button devices.
        // (libcube's `btnFromWireName` got the same fix in libcube 2.1.1.)
        "up" | "btn_dpad_up" => Button::DPadUp,
        "down" | "btn_dpad_down" => Button::DPadDown,
        "left" | "btn_dpad_left" => Button::DPadLeft,
        "right" | "btn_dpad_right" => Button::DPadRight,
        _ => return None,
    })
}

/// Normalize a raw signed evdev axis value to `-1.0..=1.0` (assuming the
/// common 16-bit signed range; refined per device at K2).
#[allow(
    clippy::cast_precision_loss,
    reason = "evdev axis values are well within f32's exact integer range"
)]
fn normalize_axis(value: i32) -> f32 {
    (value as f32 / 32767.0).clamp(-1.0, 1.0)
}

/// Parse the minor of a `"<major>.<minor>"` protocol string.
fn parse_minor(version: &str) -> Option<u32> {
    version.split('.').nth(1)?.parse().ok()
}

// ─────────────────────────────────────────────────────────────────────────────
// Protocol helpers
// ─────────────────────────────────────────────────────────────────────────────

async fn send_json<T: serde::Serialize>(conn: &UnixSeqpacket, value: &T) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec(value).context("serializing request")?;
    conn.send(&bytes).await.context("send")?;
    Ok(())
}

async fn send_json_with_fd<T: serde::Serialize>(
    conn: &UnixSeqpacket,
    value: &T,
    fd: &OwnedFd,
) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec(value).context("serializing request")?;
    let mut anc_buf = [0u8; 64];
    let mut anc = AncillaryMessageWriter::new(&mut anc_buf);
    anc.add_fds(&[fd.as_fd()]).context("add_fds")?;
    let bufs = [IoSlice::new(&bytes)];
    conn.send_vectored_with_ancillary(&bufs, &mut anc)
        .await
        .context("send_vectored_with_ancillary")?;
    Ok(())
}

async fn recv_packet(conn: &UnixSeqpacket) -> anyhow::Result<Vec<u8>> {
    let mut buf = vec![0u8; cube_proto::MAX_MESSAGE_BYTES];
    let n = conn.recv(&mut buf).await.context("recv")?;
    if n == 0 {
        bail!("connection closed");
    }
    buf.truncate(n);
    Ok(buf)
}

/// Receive packets until a `Response` (skipping async `Event` broadcasts).
async fn recv_response(conn: &UnixSeqpacket) -> anyhow::Result<Response> {
    loop {
        let bytes = recv_packet(conn).await?;
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && v.get("event").is_some()
        {
            continue;
        }
        return serde_json::from_slice::<Response>(&bytes)
            .with_context(|| format!("decoding response: {:?}", String::from_utf8_lossy(&bytes)));
    }
}

/// Assert `ok` and return the optional result payload.
fn expect_ok(resp: Response, label: &str) -> anyhow::Result<Option<serde_json::Value>> {
    match resp.body {
        ResponseBody::Result { result } if resp.ok => Ok(result),
        ResponseBody::Result { .. } => bail!("{label}: server replied not-ok"),
        ResponseBody::Error { error } => {
            bail!("{label}: server error {:?}: {}", error.code, error.message)
        }
    }
}

/// Read inbound packets until the response with matching `id` arrives, routing
/// any events / `buffer.release`s seen in the meantime so input and back-pressure
/// keep flowing during a synchronous round-trip. Stray responses for other ids
/// are skipped.
#[allow(
    clippy::too_many_arguments,
    reason = "internal correlated-request helper"
)]
async fn recv_correlated_response(
    conn: &UnixSeqpacket,
    id: u64,
    free_tx: &mpsc::Sender<u32>,
    overlay_free_tx: &mpsc::Sender<u32>,
    overlay_layer_of: &HashMap<u32, u32>,
    event_tx: &mpsc::Sender<Event>,
    input_tx: &mpsc::Sender<InputMsg>,
    param_tx: &mpsc::Sender<(String, ParamValue)>,
    wake_tx: &mpsc::Sender<()>,
) -> anyhow::Result<Response> {
    loop {
        let bytes = recv_packet(conn).await?;
        if serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .is_some_and(|v| v.get("event").is_some())
        {
            route_packet(
                &bytes,
                free_tx,
                overlay_free_tx,
                overlay_layer_of,
                event_tx,
                input_tx,
                param_tx,
                wake_tx,
            );
            continue;
        }
        let resp: Response = serde_json::from_slice(&bytes)
            .with_context(|| format!("decoding response: {:?}", String::from_utf8_lossy(&bytes)))?;
        if resp.id == id {
            return Ok(resp);
        }
    }
}

/// Send a correlated request (no fd) and await its response, routing interleaved
/// events (`overlay.acquire` / `overlay.release` / `launch` / `focus`).
#[allow(
    clippy::too_many_arguments,
    reason = "internal correlated-request helper"
)]
async fn send_request(
    conn: &UnixSeqpacket,
    id: u64,
    req: &Request,
    free_tx: &mpsc::Sender<u32>,
    overlay_free_tx: &mpsc::Sender<u32>,
    event_tx: &mpsc::Sender<Event>,
    input_tx: &mpsc::Sender<InputMsg>,
    param_tx: &mpsc::Sender<(String, ParamValue)>,
    wake_tx: &mpsc::Sender<()>,
    overlay_layer_of: &HashMap<u32, u32>,
) -> anyhow::Result<Response> {
    send_json(conn, req).await?;
    recv_correlated_response(
        conn,
        id,
        free_tx,
        overlay_free_tx,
        overlay_layer_of,
        event_tx,
        input_tx,
        param_tx,
        wake_tx,
    )
    .await
}

/// Register the two ARGB8888 double-buffers for a freshly-acquired overlay layer
/// (SDS v7 §5.13, R5.2). Each is a sealed memfd; the reverse `buffer_id → layer`
/// map is populated so a later `buffer.release` routes to the overlay free
/// channel. On any failure the caller (acquire) releases the layer.
#[allow(
    clippy::too_many_arguments,
    reason = "internal overlay-register helper"
)]
async fn register_overlay_buffers_io(
    conn: &UnixSeqpacket,
    overlay_fds: &mut HashMap<u32, OwnedFd>,
    overlay_layer_of: &mut HashMap<u32, u32>,
    next_id: &mut u64,
    layer: u32,
    buffer_ids: [u32; OVERLAY_BUFFERS_PER_LAYER as usize],
    free_tx: &mpsc::Sender<u32>,
    overlay_free_tx: &mpsc::Sender<u32>,
    event_tx: &mpsc::Sender<Event>,
    input_tx: &mpsc::Sender<InputMsg>,
    param_tx: &mpsc::Sender<(String, ParamValue)>,
    wake_tx: &mpsc::Sender<()>,
) -> anyhow::Result<()> {
    for buffer_id in buffer_ids {
        let fd = make_sealed_memfd(OVERLAY_BUFFER_SIZE)
            .with_context(|| format!("creating overlay buffer {buffer_id} for layer {layer}"))?;
        *next_id += 1;
        let reg_id = *next_id;
        send_json_with_fd(
            conn,
            &Request::BufferRegister {
                id: reg_id,
                buffer_id,
                format: Format::Argb8888,
                width: STRIP_WIDTH,
                height: STRIP_HEIGHT,
                stride: OVERLAY_STRIDE,
                size: OVERLAY_BUFFER_SIZE,
            },
            &fd,
        )
        .await?;
        expect_ok(
            recv_correlated_response(
                conn,
                reg_id,
                free_tx,
                overlay_free_tx,
                overlay_layer_of,
                event_tx,
                input_tx,
                param_tx,
                wake_tx,
            )
            .await?,
            "overlay buffer.register",
        )?;
        overlay_fds.insert(buffer_id, fd);
        overlay_layer_of.insert(buffer_id, layer);
    }
    Ok(())
}

/// Create a `memfd`, size it, fill it with zeros, and seal it
/// `SHRINK|GROW|SEAL` (no `F_SEAL_WRITE` — cubed needs to map it; the app keeps
/// writing pixels, SDS §5.1).
fn make_sealed_memfd(size: u32) -> anyhow::Result<OwnedFd> {
    let fd = memfd_create(c"cubekit-frame", MemFdCreateFlag::MFD_ALLOW_SEALING)
        .context("memfd_create")?;
    ftruncate(&fd, i64::from(size)).context("ftruncate")?;
    let seals = SealFlag::F_SEAL_SHRINK | SealFlag::F_SEAL_GROW | SealFlag::F_SEAL_SEAL;
    fcntl(fd.as_raw_fd(), FcntlArg::F_ADD_SEALS(seals)).context("F_ADD_SEALS")?;
    Ok(fd)
}

/// Pack an `ARGB8888` overlay frame (`0xAARRGGBB` per pixel) into a
/// little-endian byte buffer — the DRM `ARGB8888` memory layout (`B,G,R,A`).
fn argb_to_bytes(pixels: &[u32]) -> Box<[u8]> {
    let mut bytes = Vec::with_capacity(OVERLAY_BUFFER_SIZE as usize);
    for px in pixels {
        bytes.extend_from_slice(&px.to_le_bytes());
    }
    bytes.into_boxed_slice()
}

#[cfg(test)]
mod tests {
    use super::{button_for, map_input, snapshot_to_input};
    use crate::input::{Axis, Button, RawEvent};
    use std::collections::BTreeMap;

    /// A wire `input.snapshot` converts to an ABSOLUTE resync: held keys map
    /// through the live-event button table, a raw hat folds into held dpad
    /// buttons, stick axes normalize — and zero-valued keys are not held.
    #[test]
    fn snapshot_converts_to_absolute_resync() {
        let keys: BTreeMap<String, i32> = [
            ("btn_a".to_owned(), 1),
            ("up".to_owned(), 1),
            ("btn_b".to_owned(), 0),
        ]
        .into_iter()
        .collect();
        let abs: BTreeMap<String, i32> =
            [("abs_hat0x".to_owned(), -1), ("abs_x".to_owned(), 16384)]
                .into_iter()
                .collect();
        let snap = snapshot_to_input(&keys, &abs);
        assert!(
            snap.held.contains(&Button::A),
            "held key maps to its button"
        );
        assert!(
            snap.held.contains(&Button::DPadUp),
            "bare canonical dpad name decodes"
        );
        assert!(
            snap.held.contains(&Button::DPadLeft),
            "hat -1 folds to DPadLeft"
        );
        assert!(!snap.held.contains(&Button::B), "value 0 is not held");
        let (axis, value) = snap.axes[0];
        assert_eq!(axis, Axis::LeftX);
        assert!(
            (value - 0.5).abs() < 0.01,
            "abs_x normalizes like a live event"
        );
    }

    /// An empty snapshot (nothing held) still converts — the resync that clears
    /// stuck state after `input.dropped`.
    #[test]
    fn empty_snapshot_converts_to_empty_resync() {
        let snap = snapshot_to_input(&BTreeMap::new(), &BTreeMap::new());
        assert!(snap.held.is_empty());
        assert!(snap.axes.is_empty());
    }

    /// Regression (on-cube dpad decode gap): cube-input forwards
    /// the canonical dpad — including the axis→dpad fold for stick/0..255 pads
    /// (8BitDo Zero) — as `kind="btn"` with the *bare* wire name `"up"`/`"down"`/
    /// `"left"`/`"right"`. The on-cube `button_for` previously knew only the
    /// `btn_dpad_*` aliases, so every cubekit app dropped the folded dpad (A/B
    /// worked, dpad was dead). It must decode both spellings.
    #[test]
    fn button_for_decodes_bare_canonical_dpad_names() {
        assert_eq!(button_for("up"), Some(Button::DPadUp));
        assert_eq!(button_for("down"), Some(Button::DPadDown));
        assert_eq!(button_for("left"), Some(Button::DPadLeft));
        assert_eq!(button_for("right"), Some(Button::DPadRight));
        // The raw-hat aliases still resolve.
        assert_eq!(button_for("btn_dpad_up"), Some(Button::DPadUp));
        // A real face button is unaffected.
        assert_eq!(button_for("btn_a"), Some(Button::A));
    }

    /// an `overlay.dismissed` whose `reason` token this build
    /// does not know now decodes *strictly* through `WireEvent` to
    /// `OverlayDismissReason::Unknown` (the `#[serde(other)]` catch-all) — the
    /// former tolerant recovery path is gone. Known reasons still decode to their
    /// variants.
    #[test]
    fn overlay_dismissed_unknown_reason_decodes_strictly_to_unknown() {
        use cube_proto::Event as WireEvent;
        use cube_proto::event::OverlayDismissReason;

        let unknown: WireEvent = serde_json::from_slice(
            br#"{"event":"overlay.dismissed","layer":9,"reason":"supernova"}"#,
        )
        .expect("an unknown reason must decode, not fail strict decode");
        assert!(matches!(
            unknown,
            WireEvent::OverlayDismissed {
                layer: 9,
                reason: OverlayDismissReason::Unknown
            }
        ));

        let known: WireEvent = serde_json::from_slice(
            br#"{"event":"overlay.dismissed","layer":3,"reason":"released"}"#,
        )
        .expect("a known reason decodes to its variant");
        assert!(matches!(
            known,
            WireEvent::OverlayDismissed {
                layer: 3,
                reason: OverlayDismissReason::Released
            }
        ));
    }

    /// The full on-cube event path: a folded-dpad `btn`/`up` event decodes to a
    /// `DPadUp` press, exactly as `cubed` sends it for the 8BitDo Zero.
    #[test]
    fn map_input_folds_btn_up_to_dpad_up_press() {
        assert_eq!(
            map_input("btn", "up", 1),
            vec![RawEvent::Button(Button::DPadUp, true)]
        );
        assert_eq!(
            map_input("btn", "up", 0),
            vec![RawEvent::Button(Button::DPadUp, false)]
        );
    }
}
