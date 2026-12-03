//! The remote backend — the dev transport from another machine on the LAN
//! (cubekit-spec §4.2, SDS §6.2 + v6 §1.5). Two channels:
//!
//! * an SSH-forwarded AF_UNIX **admin** socket (`CUBE_HOST`), `SOCK_STREAM`,
//!   **newline-delimited JSON** — `hello` (with the v6 version gate) →
//!   `register {mode:"remote", session_token}` → await `frame_stream.bound`;
//!   then it carries lifecycle events, control-plane input, terminal
//!   present-acks, and outbound `client.stats`;
//! * a UDP socket (`CUBE_FRAME_HOST`) that carries the `CUBH` handshake then one
//!   `CUBF` datagram per frame.
//!
//! Like [`local`](super::local), the synchronous [`Backend`](super::Backend)
//! trait owns the loop thread while the I/O is async; a dedicated I/O thread
//! runs a current-thread tokio runtime that owns both sockets, and channels
//! bridge the two. Pacing is ack-gated with `max_inflight = 1`: each
//! [`present`](RemoteBackend::present) blocks on a terminal ack (`displayed` or
//! `dropped`) with a 250 ms re-sync timeout so a drop storm or a lost ack never
//! stalls the loop (cubekit-spec K3).
//!
//! Input is merged on the loop thread by [`InputRouter`]: a locally-attached
//! `gilrs` pad takes priority over control-plane input, and handover in either
//! direction synthesizes releases so no button ever sticks across a switch.

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cube_proto::frame_header::{FRAME_HEADER_BYTES, FRAME_HEADER_MAGIC, FrameHeader};
use cube_proto::handshake_datagram::{HANDSHAKE_MAGIC, HandshakeDatagram};
use cube_proto::{
    Event as WireEvent, HelloResult, PROTOCOL_VERSION, Request, Response, ResponseBody,
};
use embedded_graphics::pixelcolor::IntoStorage;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedReadHalf;
use tokio::sync::mpsc as tmpsc;

use crate::input::{Axis, Button, RawEvent};
use crate::render::Strip;
use crate::run::Event;
use crate::topo::{STRIP_HEIGHT, STRIP_WIDTH};

const STRIDE: u32 = STRIP_WIDTH * 2; // RGB565 = 2 bytes/px
/// Bytes in one RGB565 384×64 frame payload.
const BUFFER_SIZE: u32 = STRIDE * STRIP_HEIGHT;

/// The two surface dimensions advertised in the `CUBH` handshake.
const SURFACE_WIDTH: u16 = 384;
const SURFACE_HEIGHT: u16 = 64;

/// Sentinel for "no video latency observed yet" in the shared atomic.
const LATENCY_NONE: u64 = u64::MAX;

/// Per-frame ack-gate timeout: a lost ack re-syncs the present loop after this.
const ACK_TIMEOUT: Duration = Duration::from_millis(250);

/// A command from the loop thread to the I/O thread.
enum Cmd {
    /// Send one `CUBF` datagram (`seq` header + RGB565 `pixels`).
    Present { seq: u64, pixels: Box<[u8]> },
    /// Tear down: stop the loop and close the sockets.
    Shutdown,
}

/// The dev UDP/admin backend (cubekit-spec §4.2).
pub struct RemoteBackend {
    cmd_tx: tmpsc::Sender<Cmd>,
    /// One token per terminal present-ack (`displayed` or `dropped`).
    ack_rx: Receiver<()>,
    event_rx: Receiver<Event>,
    /// Control-plane input (`input.*`), merged with the local pad in `poll_input`.
    input_rx: Receiver<RawEvent>,
    /// One token per inbound admin message — wakes a paused [`wait_next`](Self::wait_next).
    wake_rx: Receiver<()>,
    /// Latest `present→displayed` latency in micros, or [`LATENCY_NONE`].
    latency_us: Arc<AtomicU64>,
    io: Option<JoinHandle<()>>,
    /// A locally-attached pad, if any. Not `Send` — stays on the loop thread.
    gilrs: Option<gilrs::Gilrs>,
    input_router: InputRouter,
    seq: u64,
}

impl RemoteBackend {
    /// Connect using the environment: `CUBE_HOST` (the admin unix-socket path,
    /// with an optional `unix:` prefix) and `CUBE_FRAME_HOST` (`host:port`). The
    /// `client.stats` cadence is 2 s.
    ///
    /// # Errors
    /// Fails if either env var is missing, the sockets cannot be reached, the
    /// daemon is pre-v6, registration is rejected, or the frame stream is not
    /// bound within the handshake timeout.
    pub fn new(app_name: &str) -> anyhow::Result<Self> {
        let host = std::env::var("CUBE_HOST")
            .context("CUBE_HOST (the admin socket path) must be set for the remote backend")?;
        let admin = host.strip_prefix("unix:").unwrap_or(&host).to_owned();
        let frame = std::env::var("CUBE_FRAME_HOST")
            .context("CUBE_FRAME_HOST (host:port) must be set for the remote backend")?;
        Self::connect(PathBuf::from(admin), frame, app_name)
    }

    /// Connect to explicit endpoints with the default 2 s stats cadence (the
    /// seam the mock-cubed tests drive).
    ///
    /// # Errors
    /// As [`new`](Self::new).
    pub fn connect(
        admin_path: PathBuf,
        frame_addr: String,
        app_name: &str,
    ) -> anyhow::Result<Self> {
        Self::connect_with(admin_path, frame_addr, app_name, Duration::from_secs(2))
    }

    /// Connect to explicit endpoints with an explicit `client.stats` cadence.
    ///
    /// # Errors
    /// As [`new`](Self::new).
    pub fn connect_with(
        admin_path: PathBuf,
        frame_addr: String,
        app_name: &str,
        stats_interval: Duration,
    ) -> anyhow::Result<Self> {
        let (cmd_tx, cmd_rx) = tmpsc::channel::<Cmd>(8);
        let (ack_tx, ack_rx) = mpsc::channel::<()>();
        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let (input_tx, input_rx) = mpsc::channel::<RawEvent>();
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<anyhow::Result<()>>();
        let latency_us = Arc::new(AtomicU64::new(LATENCY_NONE));

        let chans = IoChannels {
            cmd_rx,
            ack_tx,
            event_tx,
            input_tx,
            wake_tx,
            ready_tx,
            latency_us: Arc::clone(&latency_us),
        };
        let name = app_name.to_owned();
        let io = std::thread::Builder::new()
            .name("cubekit-remote-io".to_owned())
            .spawn(move || io_main(admin_path, frame_addr, name, stats_interval, chans))
            .context("spawning the remote backend I/O thread")?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                cmd_tx,
                ack_rx,
                event_rx,
                input_rx,
                wake_rx,
                latency_us,
                io: Some(io),
                // gilrs lives on the loop thread (it is not `Send`); a headless
                // host with no input subsystem stores `None`.
                gilrs: gilrs::Gilrs::new().ok(),
                input_router: InputRouter::new(),
                seq: 0,
            }),
            Ok(Err(e)) => {
                let _ = io.join();
                Err(e)
            }
            Err(_) => {
                let _ = io.join();
                bail!("remote backend I/O thread exited before signalling readiness")
            }
        }
    }

    /// The most recent `present→displayed` latency, or `None` until a
    /// `present.displayed` ack has been observed.
    #[must_use]
    pub fn video_latency(&self) -> Option<Duration> {
        match self.latency_us.load(Ordering::Relaxed) {
            LATENCY_NONE => None,
            us => Some(Duration::from_micros(us)),
        }
    }
}

impl std::fmt::Debug for RemoteBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteBackend")
            .field("seq", &self.seq)
            .field("pad_active", &self.input_router.pad_active())
            .finish_non_exhaustive()
    }
}

impl super::Backend for RemoteBackend {
    fn poll_events(&mut self) -> Vec<Event> {
        self.event_rx.try_iter().collect()
    }

    fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
        // Drain the local pad (priority source) for this iteration.
        let mut pad_events = Vec::new();
        let mut pad_connected = false;
        if let Some(gilrs) = self.gilrs.as_mut() {
            while let Some(ev) = gilrs.next_event() {
                if let Some(raw) = map_gilrs(&ev.event) {
                    pad_events.push(raw);
                }
            }
            // Connection state is reported by the router (which synthesizes the
            // `Connected` edge), so we only need whether a pad is attached.
            pad_connected = gilrs.gamepads().next().is_some();
        }
        let control_events: Vec<RawEvent> = self.input_rx.try_iter().collect();
        // The remote dev backend is a single-source priority merger (local pad
        // XOR control plane) — couch-co-op multiplayer runs on the on-cube local
        // backend — so its merged stream is reported as player 0.
        self.input_router
            .route(pad_connected, &pad_events, &control_events)
            .into_iter()
            .map(|raw| (0, raw))
            .collect()
    }

    fn present(&mut self, strip: &Strip) {
        // Drain any stale ack tokens so a late ack from a timed-out earlier
        // frame cannot pre-satisfy this one.
        while self.ack_rx.try_recv().is_ok() {}
        self.seq += 1;
        let pixels = strip_to_bytes(strip);
        if self
            .cmd_tx
            .blocking_send(Cmd::Present {
                seq: self.seq,
                pixels,
            })
            .is_err()
        {
            // I/O thread gone — drop the frame.
            return;
        }
        // Ack-gated, max_inflight = 1: a terminal ack unblocks immediately; a
        // lost ack re-syncs after the timeout so pacing never hangs.
        let _ = self.ack_rx.recv_timeout(ACK_TIMEOUT);
    }

    fn wait_next(&mut self, _fps: f32, running: bool) {
        if running {
            // Paced by the ack gate inside `present`; just drain stale wake
            // tokens so they do not accumulate.
            while self.wake_rx.try_recv().is_ok() {}
        } else {
            // Paused: park until the next inbound event or a short timeout.
            let _ = self.wake_rx.recv_timeout(Duration::from_millis(100));
        }
    }
}

impl Drop for RemoteBackend {
    fn drop(&mut self) {
        let _ = self.cmd_tx.blocking_send(Cmd::Shutdown);
        if let Some(io) = self.io.take() {
            let _ = io.join();
        }
    }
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
// Input priority router (review round 2, finding 7)
// ─────────────────────────────────────────────────────────────────────────────

/// Merges a locally-attached `gilrs` pad with control-plane (`input.*`) input.
///
/// A connected pad is the *sole* source; control-plane events are discarded
/// while it is active. Handover in either direction synthesizes `Button(_, false)`
/// releases for the outgoing source's held buttons and announces the new
/// connection state, so no button ever sticks across a switch.
#[derive(Default)]
pub struct InputRouter {
    pad_active: bool,
    control_held: BTreeSet<Button>,
    pad_held: BTreeSet<Button>,
}

impl InputRouter {
    /// A fresh router (no pad active, nothing held).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Merge a frame's pad + control-plane input with source priority and
    /// release synthesis on handover.
    pub fn route(
        &mut self,
        pad_connected: bool,
        pad_events: &[RawEvent],
        control_events: &[RawEvent],
    ) -> Vec<RawEvent> {
        let mut out = Vec::new();

        // Handover edges: release the outgoing source's held buttons, then
        // announce the new connection state.
        if pad_connected && !self.pad_active {
            for &b in &self.control_held {
                out.push(RawEvent::Button(b, false));
            }
            self.control_held.clear();
            out.push(RawEvent::Connected(true));
            self.pad_active = true;
        } else if !pad_connected && self.pad_active {
            for &b in &self.pad_held {
                out.push(RawEvent::Button(b, false));
            }
            self.pad_held.clear();
            out.push(RawEvent::Connected(false));
            self.pad_active = false;
        }

        if pad_connected {
            for &ev in pad_events {
                if let RawEvent::Button(b, pressed) = ev {
                    update_held(&mut self.pad_held, b, pressed);
                }
                out.push(ev);
            }
        } else {
            for &ev in control_events {
                if let RawEvent::Button(b, pressed) = ev {
                    update_held(&mut self.control_held, b, pressed);
                }
                out.push(ev);
            }
        }

        out
    }

    /// Whether a local pad is the active input source.
    #[must_use]
    pub fn pad_active(&self) -> bool {
        self.pad_active
    }
}

fn update_held(held: &mut BTreeSet<Button>, button: Button, pressed: bool) {
    if pressed {
        held.insert(button);
    } else {
        held.remove(&button);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// I/O thread
// ─────────────────────────────────────────────────────────────────────────────

/// The channels and shared state the I/O thread fans inbound/outbound traffic
/// through (bundled to keep the thread entry point's signature small).
struct IoChannels {
    cmd_rx: tmpsc::Receiver<Cmd>,
    ack_tx: mpsc::Sender<()>,
    event_tx: mpsc::Sender<Event>,
    input_tx: mpsc::Sender<RawEvent>,
    wake_tx: mpsc::Sender<()>,
    ready_tx: mpsc::Sender<anyhow::Result<()>>,
    latency_us: Arc<AtomicU64>,
}

fn io_main(
    admin_path: PathBuf,
    frame_addr: String,
    name: String,
    stats_interval: Duration,
    mut chans: IoChannels,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = chans
                .ready_tx
                .send(Err(anyhow!("building the remote backend runtime: {e}")));
            return;
        }
    };

    rt.block_on(async move {
        let conn = match setup(&admin_path, &frame_addr, &name).await {
            Ok(conn) => conn,
            Err(e) => {
                let _ = chans.ready_tx.send(Err(e));
                return;
            }
        };
        let _ = chans.ready_tx.send(Ok(()));
        run_loop(conn, &name, stats_interval, &mut chans).await;
    });
}

/// The live sockets after a successful handshake.
struct Conn {
    reader: BufReader<OwnedReadHalf>,
    writer: tokio::net::unix::OwnedWriteHalf,
    udp: tokio::net::UdpSocket,
}

/// Connect, handshake (with the v6 gate), register as a remote client, bind the
/// UDP frame stream, and await `frame_stream.bound`.
async fn setup(admin_path: &std::path::Path, frame_addr: &str, name: &str) -> anyhow::Result<Conn> {
    let stream = UnixStream::connect(admin_path)
        .await
        .with_context(|| format!("connecting to admin socket {}", admin_path.display()))?;
    let (rd, mut writer) = stream.into_split();
    let mut reader = BufReader::new(rd);

    // hello + v6 version gate (cubekit-spec §3.5).
    write_line(
        &mut writer,
        &Request::Hello {
            id: 1,
            protocol_version: PROTOCOL_VERSION.to_owned(),
        },
    )
    .await?;
    let hello = recv_response(&mut reader).await?;
    let result = expect_ok(hello, "hello")?;
    let hello: HelloResult = serde_json::from_value(result.unwrap_or(serde_json::Value::Null))
        .context("decoding hello result")?;
    let minor = parse_minor(&hello.protocol_version)
        .ok_or_else(|| anyhow!("cubed sent an unparseable protocol version: {hello:?}"))?;
    if minor < 1 {
        bail!(
            "cubed speaks protocol {} but cubekit requires v6 (protocol 1.1+); upgrade cubed",
            hello.protocol_version
        );
    }

    // A fresh session token: 16 random bytes, surfaced as base64url in
    // `register` and verbatim in the `CUBH` handshake.
    let raw_token = random_token();
    let token = URL_SAFE_NO_PAD.encode(raw_token);

    // register as a remote client.
    write_line(
        &mut writer,
        &Request::Register {
            id: 2,
            name: name.to_owned(),
            mode: "remote".to_owned(),
            session_token: Some(token),
        },
    )
    .await?;
    let reg = recv_response(&mut reader).await?;
    expect_ok(reg, "register")?;

    // Bind the UDP frame stream and send the `CUBH` handshake.
    let udp = tokio::net::UdpSocket::bind("0.0.0.0:0")
        .await
        .context("binding the UDP frame socket")?;
    // A CUBF datagram (header + one RGB565 frame) is ~48 KiB. macOS caps a UDP
    // send at the socket's send-buffer size (default `net.inet.udp.maxdgram` =
    // 9216), so frames from a Mac fail with EMSGSIZE unless the buffer is
    // raised. Harmless on Linux, where it just enlarges the send queue.
    raise_send_buffer(&udp);
    udp.connect(frame_addr)
        .await
        .with_context(|| format!("connecting the UDP frame socket to {frame_addr}"))?;
    let handshake = HandshakeDatagram {
        magic: HANDSHAKE_MAGIC,
        flags: 0,
        session_token: raw_token,
        format_tag: 1,
        width: SURFACE_WIDTH,
        height: SURFACE_HEIGHT,
        expected_payload_bytes: BUFFER_SIZE,
    }
    .encode();
    udp.send(&handshake)
        .await
        .context("sending the CUBH handshake")?;

    // Await `frame_stream.bound` before going live.
    let bound = tokio::time::timeout(Duration::from_secs(5), async {
        let mut buf = Vec::new();
        loop {
            match read_line(&mut reader, &mut buf).await? {
                Some(line) => {
                    if let Ok(WireEvent::FrameStreamBound { .. }) =
                        serde_json::from_str::<WireEvent>(&line)
                    {
                        return Ok(());
                    }
                }
                None => bail!("admin socket closed before frame_stream.bound"),
            }
        }
    })
    .await;
    match bound {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => bail!("timed out waiting for frame_stream.bound"),
    }

    Ok(Conn {
        reader,
        writer,
        udp,
    })
}

/// The steady-state I/O loop: ship `present` datagrams, route inbound admin
/// traffic, and publish `client.stats` on a cadence.
async fn run_loop(conn: Conn, name: &str, stats_interval: Duration, chans: &mut IoChannels) {
    let Conn {
        mut reader,
        mut writer,
        udp,
    } = conn;
    let mut last_send = Instant::now();
    let mut last_seq: u64 = 0;
    let mut dropped: u64 = 0;
    let mut line_buf = Vec::new();
    let mut stats = tokio::time::interval(stats_interval);

    loop {
        tokio::select! {
            biased;
            cmd = chans.cmd_rx.recv() => match cmd {
                Some(Cmd::Present { seq, pixels }) => {
                    #[allow(
                        clippy::cast_possible_truncation,
                        reason = "frame seq is carried as u32 on the wire (SDS §6.2); it wraps modulo 2^32"
                    )]
                    let header = FrameHeader {
                        magic: FRAME_HEADER_MAGIC,
                        seq: seq as u32,
                        reserved2: 0,
                        reserved: 0,
                    }
                    .encode();
                    let mut datagram = Vec::with_capacity(FRAME_HEADER_BYTES + pixels.len());
                    datagram.extend_from_slice(&header);
                    datagram.extend_from_slice(&pixels);
                    match udp.send(&datagram).await {
                        Ok(_) => {}
                        Err(e) if is_drop(&e) => dropped += 1,
                        Err(e) => tracing::warn!(error = %e, "sending a CUBF datagram failed"),
                    }
                    last_send = Instant::now();
                    last_seq = seq;
                }
                Some(Cmd::Shutdown) | None => break,
            },
            res = read_line(&mut reader, &mut line_buf) => {
                if let Ok(Some(line)) = res {
                    handle_admin_line(&line, &last_send, chans);
                } else {
                    // Admin socket closed — treat as a supervised stop.
                    let _ = chans.event_tx.send(Event::Sigterm);
                    let _ = chans.wake_tx.send(());
                    break;
                }
            },
            _ = stats.tick() => {
                let latency_us = match chans.latency_us.load(Ordering::Relaxed) {
                    LATENCY_NONE => None,
                    us => Some(us),
                };
                let ev = WireEvent::ClientStats {
                    client: name.to_owned(),
                    remote_sender_dropped: dropped,
                    last_seq,
                    video_latency_us: latency_us,
                };
                if write_line(&mut writer, &ev).await.is_err() {
                    break;
                }
            }
        }
    }
}

/// Decode one admin JSON line and fan it out to the loop-thread channels.
fn handle_admin_line(line: &str, last_send: &Instant, chans: &IoChannels) {
    let Ok(event) = serde_json::from_str::<WireEvent>(line) else {
        // Not an event we understand (e.g. a stray response) — ignore it.
        return;
    };
    let send_event = |e: Event| {
        let _ = chans.event_tx.send(e);
    };
    match event {
        WireEvent::PresentDisplayed { .. } => {
            // Terminal ack: unblock pacing and feed the latency estimate.
            let _ = chans.ack_tx.send(());
            let micros = u64::try_from(last_send.elapsed().as_micros()).unwrap_or(LATENCY_NONE);
            chans.latency_us.store(micros, Ordering::Relaxed);
            send_event(Event::PresentAccepted);
        }
        WireEvent::PresentDropped { .. } => {
            // Terminal ack with no latency update.
            let _ = chans.ack_tx.send(());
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
            kind, code, value, ..
        } => {
            for raw in map_input(&kind, &code, value) {
                let _ = chans.input_tx.send(raw);
            }
        }
        // Per-player connect/disconnect (cube-gamepad §"Wire-format changes")
        // and the legacy `InputDeviceState` all feed the remote merger's
        // control-plane `Connected` edge (player tag dropped — see `poll_input`).
        WireEvent::InputPlayerConnected { .. } => {
            let _ = chans.input_tx.send(RawEvent::Connected(true));
        }
        WireEvent::InputPlayerDisconnected { .. } => {
            let _ = chans.input_tx.send(RawEvent::Connected(false));
        }
        WireEvent::InputDeviceState { connected, .. } => {
            let _ = chans.input_tx.send(RawEvent::Connected(connected));
        }
        // TODO(input): still replays the held set as press events. The local
        // backend forwards snapshots as absolute `InputMsg::Snapshot` resyncs
        // (stuck-key recovery, no fabricated press edges); the remote merger
        // predates that path and only serves the single-pad dev flow.
        WireEvent::InputSnapshot { keys, abs, .. } => {
            for (code, value) in &keys {
                for raw in map_input("key", code, *value) {
                    let _ = chans.input_tx.send(raw);
                }
            }
            for (code, value) in &abs {
                for raw in map_input("abs", code, *value) {
                    let _ = chans.input_tx.send(raw);
                }
            }
        }
        // `frame_stream.bound`, `remote.frames_dropped`, and everything else are
        // informational and not surfaced to the app.
        _ => {}
    }
    // Every inbound admin message wakes a paused loop.
    let _ = chans.wake_tx.send(());
}

/// Whether a UDP send error means "drop this frame" (`EAGAIN`/`ENOBUFS`) rather
/// than a fatal socket error.
fn is_drop(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::WouldBlock || e.raw_os_error() == Some(nix::libc::ENOBUFS)
}

/// 16 bytes of session-token material from `/dev/urandom`, falling back to a
/// time/pid-derived seed only if that read fails.
fn random_token() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom")
        && f.read_exact(&mut bytes).is_ok()
    {
        return bytes;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(0));
    let seed = nanos ^ (u64::from(std::process::id()) << 32);
    bytes[0..8].copy_from_slice(&seed.to_le_bytes());
    bytes[8..16].copy_from_slice(&seed.rotate_left(17).to_le_bytes());
    bytes
}

// ─────────────────────────────────────────────────────────────────────────────
// Line-framed JSON helpers
// ─────────────────────────────────────────────────────────────────────────────

/// Read one newline-delimited JSON value. Returns `Ok(None)` at EOF.
async fn read_line(
    reader: &mut BufReader<OwnedReadHalf>,
    buf: &mut Vec<u8>,
) -> anyhow::Result<Option<String>> {
    buf.clear();
    let n = reader.read_until(b'\n', buf).await.context("admin read")?;
    if n == 0 {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(buf).trim_end().to_owned()))
}

/// Write one value as a newline-delimited JSON line.
async fn write_line<T: serde::Serialize>(
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    value: &T,
) -> anyhow::Result<()> {
    let mut bytes = serde_json::to_vec(value).context("serializing admin line")?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await.context("admin write")?;
    writer.flush().await.context("admin flush")?;
    Ok(())
}

/// Read admin lines until a `Response` (skipping async `Event` broadcasts).
async fn recv_response(reader: &mut BufReader<OwnedReadHalf>) -> anyhow::Result<Response> {
    let mut buf = Vec::new();
    loop {
        let Some(line) = read_line(reader, &mut buf).await? else {
            bail!("admin socket closed while awaiting a response");
        };
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line)
            && v.get("event").is_some()
        {
            continue;
        }
        return serde_json::from_str::<Response>(&line)
            .with_context(|| format!("decoding response: {line:?}"));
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

/// Parse the minor of a `"<major>.<minor>"` protocol string.
fn parse_minor(version: &str) -> Option<u32> {
    version.split('.').nth(1)?.parse().ok()
}

// ─────────────────────────────────────────────────────────────────────────────
// Input mapping
// ─────────────────────────────────────────────────────────────────────────────

/// Map a control-plane `input.event` (evdev wire name + value) to cubekit input
/// events (mirrors the local backend's mapping).
fn map_input(kind: &str, code: &str, value: i32) -> Vec<RawEvent> {
    match kind {
        "key" => {
            let pressed = value != 0;
            match button_for(code) {
                Some(b) => vec![RawEvent::Button(b, pressed)],
                None => Vec::new(),
            }
        }
        "abs" => match code {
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
        "btn_start" => Button::Start,
        "btn_select" | "btn_mode" => Button::Select,
        "btn_dpad_up" => Button::DPadUp,
        "btn_dpad_down" => Button::DPadDown,
        "btn_dpad_left" => Button::DPadLeft,
        "btn_dpad_right" => Button::DPadRight,
        _ => return None,
    })
}

/// Normalize a raw signed evdev axis value to `-1.0..=1.0`.
#[allow(
    clippy::cast_precision_loss,
    reason = "evdev axis values are well within f32's exact integer range"
)]
fn normalize_axis(value: i32) -> f32 {
    (value as f32 / 32767.0).clamp(-1.0, 1.0)
}

/// Map a `gilrs` event to a cubekit input event. Connection edges are handled
/// by [`InputRouter`], so only buttons and axes are forwarded here.
fn map_gilrs(event: &gilrs::EventType) -> Option<RawEvent> {
    use gilrs::EventType;
    match event {
        EventType::ButtonPressed(b, _) => gilrs_button(*b).map(|btn| RawEvent::Button(btn, true)),
        EventType::ButtonReleased(b, _) => gilrs_button(*b).map(|btn| RawEvent::Button(btn, false)),
        EventType::AxisChanged(axis, value, _) => {
            gilrs_axis(*axis).map(|a| RawEvent::Axis(a, *value))
        }
        _ => None,
    }
}

fn gilrs_button(button: gilrs::Button) -> Option<Button> {
    use gilrs::Button as G;
    Some(match button {
        G::South => Button::A,
        G::East => Button::B,
        G::West => Button::X,
        G::North => Button::Y,
        G::LeftTrigger => Button::ShoulderLeft,
        G::RightTrigger => Button::ShoulderRight,
        G::LeftTrigger2 => Button::TriggerLeft,
        G::RightTrigger2 => Button::TriggerRight,
        G::LeftThumb => Button::StickLeft,
        G::RightThumb => Button::StickRight,
        G::Start => Button::Start,
        G::Select => Button::Select,
        G::Mode => Button::Guide,
        G::DPadUp => Button::DPadUp,
        G::DPadDown => Button::DPadDown,
        G::DPadLeft => Button::DPadLeft,
        G::DPadRight => Button::DPadRight,
        _ => return None,
    })
}

fn gilrs_axis(axis: gilrs::Axis) -> Option<Axis> {
    use gilrs::Axis as G;
    match axis {
        G::LeftStickX => Some(Axis::LeftX),
        G::LeftStickY => Some(Axis::LeftY),
        G::RightStickX => Some(Axis::RightX),
        G::RightStickY => Some(Axis::RightY),
        G::LeftZ => Some(Axis::TriggerLeftAnalog),
        G::RightZ => Some(Axis::TriggerRightAnalog),
        _ => None,
    }
}

/// Send-buffer size for the UDP frame socket: room for several full CUBF
/// datagrams. See the call site for why this matters on macOS.
const FRAME_SOCKET_SNDBUF: usize = 256 * 1024;

/// Best-effort `SO_SNDBUF` raise; a failure is logged, not fatal (oversize
/// sends then surface as the existing "sending a CUBF datagram failed" warning).
fn raise_send_buffer(udp: &tokio::net::UdpSocket) {
    use nix::sys::socket::{setsockopt, sockopt::SndBuf};
    if let Err(e) = setsockopt(udp, SndBuf, &FRAME_SOCKET_SNDBUF) {
        tracing::warn!(error = %e, "raising the UDP frame socket send buffer failed");
    }
}
