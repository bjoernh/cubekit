//! Phase 2.2 — remote backend against an in-repo **mock `cubed`** = a JSON-Lines
//! admin server (the SSH-forwarded `/run/cube/admin` stand-in) + a UDP frame sink
//! (cubekit-spec §4.2, SDS §6.2 + v6 §1.5).
//!
//! The mock plays the daemon side:
//!   1. admin `SOCK_STREAM`, newline-delimited JSON: `hello` (configurable
//!      protocol version) → `register {mode:"remote", session_token}`;
//!   2. a UDP socket that receives the `CUBH` handshake (token must match the
//!      one registered), then one `CUBF` datagram per frame; on each frame it
//!      emits a scripted terminal ack (`present.displayed` / `present.dropped`)
//!      back over the admin channel to drive pacing;
//!   3. records inbound `client.stats` lines.
//!
//! The tests drive a real [`RemoteBackend`] against it. The pure input-priority
//! router ([`InputRouter`]) is unit-driven here too (no gilrs device required).

#![cfg(feature = "remote")]

use std::io::{BufRead, BufReader, Write};
use std::net::UdpSocket;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cube_proto::frame_header::{FRAME_HEADER_BYTES, FrameHeader};
use cube_proto::handshake_datagram::HandshakeDatagram;
use cube_proto::{Event as WireEvent, REMOTE_FRAME_PAYLOAD_BYTES};

use cubekit::backend::Backend;
use cubekit::backend::remote::{InputRouter, RemoteBackend};
use cubekit::input::{Button, RawEvent};
use cubekit::render::Strip;

// ─────────────────────────────────────────────────────────────────────────────
// Mock cubed: JSON-Lines admin server + UDP frame sink
// ─────────────────────────────────────────────────────────────────────────────

/// How the UDP sink acks each received `CUBF` frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AckMode {
    /// Emit `present.displayed {seq}` — terminal ack, feeds latency.
    Displayed,
    /// Emit `present.dropped {seq, too_late}` — terminal ack, no latency.
    Dropped,
    /// Emit nothing — exercises the per-frame ack timeout / re-sync.
    Silent,
}

struct MockConfig {
    protocol_version: String,
    register_error: bool,
    ack_mode: AckMode,
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            protocol_version: "1.1".to_owned(),
            register_error: false,
            ack_mode: AckMode::Displayed,
        }
    }
}

#[derive(Default)]
struct MockState {
    register_name: Option<String>,
    register_token: Option<String>,
    handshake_token: Option<[u8; 16]>,
    handshake_dims: Option<(u16, u16, u32)>,
    bound: bool,
    frames: Vec<(u32, usize)>, // (seq, payload_len)
    stats: Vec<(u64, u64)>,    // (last_seq, remote_sender_dropped)
}

struct Mock {
    admin_path: PathBuf,
    frame_addr: String,
    _dir: tempfile::TempDir,
    state: Arc<Mutex<MockState>>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Mock {
    fn start(cfg: MockConfig) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let admin_path = dir.path().join("admin");
        let state = Arc::new(Mutex::new(MockState::default()));

        // UDP sink first, so its port is known before the client connects.
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let frame_addr = udp.local_addr().unwrap().to_string();

        let listener = UnixListener::bind(&admin_path).unwrap();

        // Admin event fan-out: anything sent here is written as a JSON line to
        // the client. Shared with the UDP thread so it can ack frames.
        let (ev_tx, ev_rx) = channel::<WireEvent>();
        let ev_rx = Arc::new(Mutex::new(ev_rx));

        let mut threads = Vec::new();

        // Admin server thread.
        {
            let state = Arc::clone(&state);
            let ev_rx = Arc::clone(&ev_rx);
            let pv = cfg.protocol_version.clone();
            let reg_err = cfg.register_error;
            threads.push(std::thread::spawn(move || {
                run_admin(&listener, &state, &ev_rx, &pv, reg_err);
            }));
        }

        // UDP sink thread.
        {
            let state = Arc::clone(&state);
            let ev_tx = ev_tx.clone();
            let ack = cfg.ack_mode;
            threads.push(std::thread::spawn(move || {
                run_udp(&udp, &state, &ev_tx, ack);
            }));
        }

        Mock {
            admin_path,
            frame_addr,
            _dir: dir,
            state,
            threads,
        }
    }

    fn backend(&self) -> anyhow::Result<RemoteBackend> {
        RemoteBackend::connect_with(
            self.admin_path.clone(),
            self.frame_addr.clone(),
            "snake",
            Duration::from_millis(120),
        )
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn run_admin(
    listener: &UnixListener,
    state: &Arc<Mutex<MockState>>,
    ev_rx: &Arc<Mutex<std::sync::mpsc::Receiver<WireEvent>>>,
    protocol_version: &str,
    register_error: bool,
) {
    let Ok((stream, _)) = listener.accept() else {
        return;
    };
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;

    // hello → ok with the configured protocol version.
    let Some(hello) = read_line(&mut reader) else {
        return;
    };
    let hello_id = json_id(&hello);
    let _ = write_line(
        &mut writer,
        &serde_json::json!({
            "id": hello_id, "ok": true,
            "result": { "protocol_version": protocol_version, "surface": "v6" }
        }),
    );

    // register → capture name + session_token, then ok (or error).
    let Some(reg) = read_line(&mut reader) else {
        return;
    };
    let reg_id = json_id(&reg);
    let v: serde_json::Value = serde_json::from_str(&reg).unwrap_or(serde_json::Value::Null);
    {
        let mut s = state.lock().unwrap();
        s.register_name = v.get("name").and_then(|x| x.as_str()).map(str::to_owned);
        s.register_token = v
            .get("session_token")
            .and_then(|x| x.as_str())
            .map(str::to_owned);
    }
    if register_error {
        let _ = write_line(
            &mut writer,
            &serde_json::json!({ "id": reg_id, "ok": false,
                "error": { "code": "EBADREQ", "message": "scripted" } }),
        );
        return;
    }
    let _ = write_line(
        &mut writer,
        &serde_json::json!({ "id": reg_id, "ok": true, "result": null }),
    );

    // Writer pump: drain admin events → JSON lines. Runs until the client closes.
    let writer_state = Arc::clone(state);
    let ev_rx = Arc::clone(ev_rx);
    let pump = std::thread::spawn(move || {
        let rx = ev_rx.lock().unwrap();
        while let Ok(ev) = rx.recv() {
            if let WireEvent::FrameStreamBound { .. } = ev {
                writer_state.lock().unwrap().bound = true;
            }
            if write_line(&mut writer, &serde_json::to_value(&ev).unwrap()).is_err() {
                return;
            }
        }
    });

    // Reader loop: record inbound client.stats lines until the client closes.
    while let Some(line) = read_line(&mut reader) {
        if let Ok(WireEvent::ClientStats {
            last_seq,
            remote_sender_dropped,
            ..
        }) = serde_json::from_str::<WireEvent>(&line)
        {
            state
                .lock()
                .unwrap()
                .stats
                .push((last_seq, remote_sender_dropped));
        }
    }
    drop(pump);
}

fn run_udp(
    udp: &UdpSocket,
    state: &Arc<Mutex<MockState>>,
    ev_tx: &Sender<WireEvent>,
    ack: AckMode,
) {
    let mut buf = vec![0u8; 65536];
    let mut handshaken = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let Ok((n, _from)) = udp.recv_from(&mut buf) else {
            // timed out; keep waiting unless the admin side is long gone.
            if state.lock().unwrap().stats.len() > 1000 {
                break;
            }
            continue;
        };
        if !handshaken {
            // Expect a CUBH handshake datagram.
            if let Ok(hd) = HandshakeDatagram::decode(&buf[..n]) {
                {
                    let mut s = state.lock().unwrap();
                    s.handshake_token = Some(hd.session_token);
                    s.handshake_dims = Some((hd.width, hd.height, hd.expected_payload_bytes));
                }
                handshaken = true;
                // Bind the stream → unblocks the client's `connect`.
                let _ = ev_tx.send(WireEvent::FrameStreamBound {
                    event_seq: None,
                    max_inflight: 1,
                    policy: "latest-frame-wins".to_owned(),
                    expected_payload_bytes: u32::try_from(REMOTE_FRAME_PAYLOAD_BYTES).unwrap(),
                    mtu_hint: "jumbo_recommended".to_owned(),
                });
            }
            continue;
        }
        // Post-handshake: a CUBF datagram = 16-byte header + RGB565 payload.
        if n < FRAME_HEADER_BYTES {
            continue;
        }
        let Ok(hdr) = FrameHeader::decode(&buf[..FRAME_HEADER_BYTES]) else {
            continue;
        };
        let payload_len = n - FRAME_HEADER_BYTES;
        state.lock().unwrap().frames.push((hdr.seq, payload_len));
        match ack {
            AckMode::Displayed => {
                let _ = ev_tx.send(WireEvent::PresentDisplayed {
                    seq: u64::from(hdr.seq),
                    buffer_id: 0,
                });
            }
            AckMode::Dropped => {
                let _ = ev_tx.send(WireEvent::PresentDropped {
                    event_seq: None,
                    seq: u64::from(hdr.seq),
                    reason: cube_proto::event::PresentDroppedReason::TooLate,
                });
            }
            AckMode::Silent => {}
        }
    }
}

// ── line helpers ─────────────────────────────────────────────────────────────

fn read_line(reader: &mut BufReader<UnixStream>) -> Option<String> {
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim_end().to_owned()),
    }
}

fn write_line(writer: &mut UnixStream, v: &serde_json::Value) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(v).unwrap();
    bytes.push(b'\n');
    writer.write_all(&bytes)?;
    writer.flush()
}

fn json_id(line: &str) -> u64 {
    serde_json::from_str::<serde_json::Value>(line)
        .ok()
        .and_then(|v| v.get("id").and_then(serde_json::Value::as_u64))
        .unwrap_or(0)
}

fn wait_until(mut f: impl FnMut() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    f()
}

// ─────────────────────────────────────────────────────────────────────────────
// Backend tests: register + handshake
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn connect_registers_remote_and_handshakes_with_a_matching_token() {
    let mock = Mock::start(MockConfig::default());
    let _backend = mock
        .backend()
        .expect("connect should succeed against a v6 daemon");

    let s = mock.state.lock().unwrap();
    assert_eq!(
        s.register_name.as_deref(),
        Some("snake"),
        "registers under the app name"
    );
    let token = s
        .register_token
        .clone()
        .expect("register carried a session_token");
    cube_proto::session_token::validate(&token)
        .expect("session_token is valid base64url ≥16 bytes");

    let raw = s
        .handshake_token
        .expect("a CUBH handshake arrived on the UDP socket");
    assert_eq!(
        URL_SAFE_NO_PAD.encode(raw),
        token,
        "the handshake's 16-byte token must re-encode to the registered session_token"
    );
    assert_eq!(
        s.handshake_dims,
        Some((384, 64, u32::try_from(REMOTE_FRAME_PAYLOAD_BYTES).unwrap())),
        "handshake advertises the 384×64 RGB565 surface"
    );
    assert!(
        s.bound,
        "the client awaited frame_stream.bound before returning from connect"
    );
}

#[test]
fn pre_v6_daemon_is_rejected() {
    let mock = Mock::start(MockConfig {
        protocol_version: "1.0".to_owned(),
        ..MockConfig::default()
    });
    let err = mock
        .backend()
        .expect_err("a pre-v6 daemon must be rejected");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("v6") || msg.contains("1.1"),
        "version error: {msg}"
    );
}

#[test]
fn register_error_is_surfaced() {
    let mock = Mock::start(MockConfig {
        register_error: true,
        ..MockConfig::default()
    });
    let err = mock
        .backend()
        .expect_err("a register error must fail connect");
    let _ = format!("{err:#}");
}

// ─────────────────────────────────────────────────────────────────────────────
// Backend tests: framing + pacing
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn present_sends_one_monotonic_cubf_datagram_per_frame() {
    let mock = Mock::start(MockConfig::default());
    let mut backend = mock.backend().unwrap();
    let strip = Strip::new();

    for _ in 0..5 {
        backend.present(&strip);
    }
    assert!(
        wait_until(
            || mock.state.lock().unwrap().frames.len() == 5,
            Duration::from_secs(2)
        ),
        "five presents → five CUBF datagrams"
    );
    let s = mock.state.lock().unwrap();
    let seqs: Vec<u32> = s.frames.iter().map(|(seq, _)| *seq).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5], "frame seq is monotonic from 1");
    for (_, len) in &s.frames {
        assert_eq!(
            *len, REMOTE_FRAME_PAYLOAD_BYTES,
            "each datagram carries a full RGB565 payload"
        );
    }
}

#[test]
fn a_dropped_storm_does_not_stall_pacing() {
    // Every frame is acked with `present.dropped` (never `displayed`). Ack-gated
    // pacing must keep unblocking — this is K3's acceptance criterion, unit-level.
    let mock = Mock::start(MockConfig {
        ack_mode: AckMode::Dropped,
        ..MockConfig::default()
    });
    let backend = mock.backend().unwrap();
    let done = Arc::new(AtomicUsize::new(0));

    let worker = {
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            let mut backend = backend;
            let strip = Strip::new();
            for _ in 0..30 {
                backend.present(&strip);
                done.fetch_add(1, Ordering::SeqCst);
            }
        })
    };

    assert!(
        wait_until(|| done.load(Ordering::SeqCst) == 30, Duration::from_secs(3)),
        "a dropped storm must not stall the present loop (got {} / 30)",
        done.load(Ordering::SeqCst)
    );
    worker.join().unwrap();
    assert!(
        wait_until(
            || mock.state.lock().unwrap().frames.len() == 30,
            Duration::from_secs(2)
        ),
        "all 30 frames reached the sink"
    );
}

#[test]
fn pacing_resyncs_when_acks_are_lost() {
    // The sink never acks. Each present must still return within ~the per-frame
    // ack timeout (re-sync), so three presents finish well under three seconds.
    let mock = Mock::start(MockConfig {
        ack_mode: AckMode::Silent,
        ..MockConfig::default()
    });
    let mut backend = mock.backend().unwrap();
    let strip = Strip::new();

    let start = Instant::now();
    for _ in 0..3 {
        backend.present(&strip);
    }
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(2500),
        "three un-acked presents should re-sync, not hang (took {elapsed:?})"
    );
    assert!(
        wait_until(
            || mock.state.lock().unwrap().frames.len() == 3,
            Duration::from_secs(2)
        ),
        "all three frames were still sent"
    );
}

#[test]
fn displayed_acks_surface_as_present_accepted_and_feed_latency() {
    let mock = Mock::start(MockConfig::default());
    let mut backend = mock.backend().unwrap();
    let strip = Strip::new();

    backend.present(&strip);
    assert!(
        wait_until(
            || backend
                .poll_events()
                .contains(&cubekit::run::Event::PresentAccepted),
            Duration::from_secs(2),
        ),
        "present.displayed should surface as PresentAccepted"
    );
    assert!(
        wait_until(|| backend.video_latency().is_some(), Duration::from_secs(2)),
        "a displayed ack feeds the latency estimate"
    );
}

#[test]
fn client_stats_are_published_on_a_cadence() {
    let mock = Mock::start(MockConfig::default());
    let mut backend = mock.backend().unwrap();
    let strip = Strip::new();

    // Drive a few acked frames so last_seq advances.
    for _ in 0..4 {
        backend.present(&strip);
        // let the io thread make progress / the stats timer fire
        std::thread::sleep(Duration::from_millis(40));
        let _ = backend.poll_events();
    }
    assert!(
        wait_until(
            || mock
                .state
                .lock()
                .unwrap()
                .stats
                .iter()
                .any(|(last_seq, _)| *last_seq >= 1),
            Duration::from_secs(3),
        ),
        "the backend publishes client.stats with the last presented seq"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Pure input-priority router (review round 2, finding 7)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn control_plane_input_passes_through_when_no_pad() {
    let mut r = InputRouter::new();
    let out = r.route(false, &[], &[RawEvent::Button(Button::A, true)]);
    assert_eq!(out, vec![RawEvent::Button(Button::A, true)]);
    assert!(!r.pad_active(), "no gilrs pad → not pad-active");
}

#[test]
fn a_connected_pad_is_the_sole_source() {
    let mut r = InputRouter::new();
    // Pad connects while a control-plane button is being delivered.
    let out = r.route(
        true,
        &[RawEvent::Button(Button::B, true)],
        &[RawEvent::Button(Button::X, true)],
    );
    assert!(r.pad_active());
    assert!(
        out.contains(&RawEvent::Button(Button::B, true)),
        "pad events flow"
    );
    assert!(
        !out.contains(&RawEvent::Button(Button::X, true)),
        "control-plane events are discarded while a pad is connected"
    );
    assert!(
        out.contains(&RawEvent::Connected(true)),
        "handover announces exactly one device is now connected"
    );
}

#[test]
fn handover_synthesizes_releases_for_the_outgoing_source() {
    let mut r = InputRouter::new();
    // Control-plane holds A.
    let _ = r.route(false, &[], &[RawEvent::Button(Button::A, true)]);
    // Pad connects → A (held on the control plane) must be released so it does
    // not stick, and the pad becomes the source.
    let out = r.route(true, &[RawEvent::Button(Button::B, true)], &[]);
    assert!(
        out.contains(&RawEvent::Button(Button::A, false)),
        "a held control-plane button is released on handover to the pad: {out:?}"
    );

    // Pad holds B, then disconnects → B must be released and control resumes.
    let out = r.route(false, &[], &[RawEvent::Button(Button::Y, true)]);
    assert!(
        out.contains(&RawEvent::Button(Button::B, false)),
        "a held pad button is released on handover back to the control plane: {out:?}"
    );
    assert!(
        out.contains(&RawEvent::Connected(false))
            || out.contains(&RawEvent::Button(Button::Y, true)),
        "control plane resumes after the pad disconnects: {out:?}"
    );
    assert!(!r.pad_active());
}
