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

use std::collections::VecDeque;
use std::io::IoSlice;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use cube_proto::{
    CubeErrno, Event as WireEvent, Format, HelloResult, Request, Response, ResponseBody,
};
use embedded_graphics::pixelcolor::IntoStorage;
use nix::fcntl::{FcntlArg, SealFlag, fcntl};
use nix::sys::memfd::{MemFdCreateFlag, memfd_create};
use nix::unistd::ftruncate;
use tokio::sync::mpsc as tmpsc;
use tokio_seqpacket::UnixSeqpacket;
use tokio_seqpacket::ancillary::AncillaryMessageWriter;

use crate::input::{Axis, Button, RawEvent};
use crate::render::Strip;
use crate::run::Event;
use crate::topo::{STRIP_HEIGHT, STRIP_WIDTH};

/// Number of buffers in the present ring (cubekit-spec §4.1).
const NUM_BUFFERS: u32 = 3;
/// How many times to retry a `register` that fails with EBADREQ while cubed
/// waits for the supervised unit's MainPID (SDS §5.2). 10 × 50 ms ≈ 0.5 s.
const REGISTER_ATTEMPTS: u32 = 10;
const REGISTER_RETRY_DELAY: Duration = Duration::from_millis(50);
const STRIDE: u32 = STRIP_WIDTH * 2; // RGB565 = 2 bytes/px
/// Bytes in one frame buffer (RGB565, 384×64).
const BUFFER_SIZE: u32 = STRIDE * STRIP_HEIGHT;

/// A command from the loop thread to the I/O thread.
enum Cmd {
    /// Write `pixels` into buffer `buffer_id` and `present` it at `seq`.
    Present {
        buffer_id: u32,
        seq: u64,
        pixels: Box<[u8]>,
    },
    /// Tear down: stop the loop and close the connection.
    Shutdown,
}

/// The production SEQPACKET backend (cubekit-spec §4.1).
pub struct LocalBackend {
    cmd_tx: tmpsc::Sender<Cmd>,
    /// Buffer ids `cubed` has released and are free to reuse.
    free_rx: Receiver<u32>,
    event_rx: Receiver<Event>,
    input_rx: Receiver<(u8, RawEvent)>,
    /// One token per inbound message — lets [`wait_next`](Self::wait_next) park
    /// while paused and wake promptly on any event.
    wake_rx: Receiver<()>,
    io: Option<JoinHandle<()>>,
    /// Locally-held free buffer ids (all three at startup).
    free: VecDeque<u32>,
    seq: u64,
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
        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let (input_tx, input_rx) = mpsc::channel::<(u8, RawEvent)>();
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
                    &event_tx,
                    &input_tx,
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
                wake_rx,
                io: Some(io),
                free: (0..NUM_BUFFERS).collect(),
                seq: 0,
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
        self.event_rx.try_iter().collect()
    }

    fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
        self.input_rx.try_iter().collect()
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
    event_tx: &mpsc::Sender<Event>,
    input_tx: &mpsc::Sender<(u8, RawEvent)>,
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
        let (conn, memfds) = match setup(&socket_path, &name, &mode).await {
            Ok(x) => x,
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };
        let _ = ready_tx.send(Ok(()));
        run_loop(&conn, &memfds, &mut cmd_rx, free_tx, event_tx, input_tx, wake_tx).await;
    });
}

/// Connect, handshake (with the v6 gate), register, and register the three
/// sealed memfd buffers. Returns the live connection and the owned memfds.
async fn setup(
    socket_path: &std::path::Path,
    name: &str,
    mode: &str,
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
        let fd = make_sealed_memfd().with_context(|| format!("creating buffer {buffer_id}"))?;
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
        expect_ok(
            recv_response(&conn).await?,
            "buffer.register",
        )?;
        memfds.push(fd);
    }

    Ok((conn, memfds))
}

/// The steady-state I/O loop: forward `present` commands and route inbound
/// events until the loop thread asks to shut down or the connection closes.
async fn run_loop(
    conn: &UnixSeqpacket,
    memfds: &[OwnedFd],
    cmd_rx: &mut tmpsc::Receiver<Cmd>,
    free_tx: &mpsc::Sender<u32>,
    event_tx: &mpsc::Sender<Event>,
    input_tx: &mpsc::Sender<(u8, RawEvent)>,
    wake_tx: &mpsc::Sender<()>,
) {
    let mut next_id: u64 = 1000;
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
                    }).await {
                        tracing::warn!(error = %e, "sending present failed");
                    }
                }
                Some(Cmd::Shutdown) | None => break,
            },
            res = recv_packet(conn) => {
                if let Ok(bytes) = res {
                    route_packet(&bytes, free_tx, event_tx, input_tx, wake_tx);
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
fn route_packet(
    bytes: &[u8],
    free_tx: &mpsc::Sender<u32>,
    event_tx: &mpsc::Sender<Event>,
    input_tx: &mpsc::Sender<(u8, RawEvent)>,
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
        return;
    };
    let send_event = |e: Event| {
        let _ = event_tx.send(e);
    };
    match event {
        WireEvent::PresentDisplayed { .. } => send_event(Event::PresentAccepted),
        WireEvent::BufferRelease { buffer_id, .. } => {
            let _ = free_tx.send(buffer_id);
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
        WireEvent::InputEvent { kind, code, value, player, .. } => {
            for raw in map_input(&kind, &code, value) {
                let _ = input_tx.send((player, raw));
            }
        }
        // The per-player connect/disconnect events (cube-gamepad §"Wire-format
        // changes") are `RawEvent::Connected`'s wire source. `InputDeviceState`
        // is the pre-multiplayer spelling, kept for back-compat → player 0.
        WireEvent::InputPlayerConnected { player, .. } => {
            let _ = input_tx.send((player, RawEvent::Connected(true)));
        }
        WireEvent::InputPlayerDisconnected { player } => {
            let _ = input_tx.send((player, RawEvent::Connected(false)));
        }
        WireEvent::InputDeviceState { connected, .. } => {
            let _ = input_tx.send((0, RawEvent::Connected(connected)));
        }
        WireEvent::InputSnapshot { keys, abs, player, .. } => {
            for (code, value) in &keys {
                for raw in map_input("key", code, *value) {
                    let _ = input_tx.send((player, raw));
                }
            }
            for (code, value) in &abs {
                for raw in map_input("abs", code, *value) {
                    let _ = input_tx.send((player, raw));
                }
            }
        }
        _ => {} // other events are not surfaced to the app
    }
    // Every inbound packet wakes a paused loop.
    let _ = wake_tx.send(());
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
        return serde_json::from_slice::<Response>(&bytes).with_context(|| {
            format!("decoding response: {:?}", String::from_utf8_lossy(&bytes))
        });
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

/// Create a `memfd`, size it, fill it with zeros, and seal it
/// `SHRINK|GROW|SEAL` (no `F_SEAL_WRITE` — cubed needs to map it; the app keeps
/// writing pixels, SDS §5.1).
fn make_sealed_memfd() -> anyhow::Result<OwnedFd> {
    let fd = memfd_create(c"cubekit-frame", MemFdCreateFlag::MFD_ALLOW_SEALING)
        .context("memfd_create")?;
    ftruncate(&fd, i64::from(BUFFER_SIZE)).context("ftruncate")?;
    let seals = SealFlag::F_SEAL_SHRINK | SealFlag::F_SEAL_GROW | SealFlag::F_SEAL_SEAL;
    fcntl(fd.as_raw_fd(), FcntlArg::F_ADD_SEALS(seals)).context("F_ADD_SEALS")?;
    Ok(fd)
}

#[cfg(test)]
mod tests {
    use super::{button_for, map_input};
    use crate::input::{Button, RawEvent};

    /// Regression (LEDCube/cubekit on-cube dpad decode gap): cube-input forwards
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
