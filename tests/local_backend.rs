//! Phase 2.1 — local backend against an in-repo **mock `cubed`** that speaks the
//! cube-proto SEQPACKET control protocol (cubekit-spec §4.1, SDS §5.1/§6.1).
//!
//! The mock plays the daemon side: handshake (configurable protocol version),
//! register, three `buffer.register` messages (it verifies the passed memfds are
//! sealed), then a steady loop that records `present`s and emits scripted
//! events on demand. The tests drive a real [`LocalBackend`] against it.

#![cfg(all(feature = "local", target_os = "linux"))]

use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cube_proto::event::{FocusLostReason, PowerState};
use cube_proto::{CubeErrno, CubeError, Event as WireEvent, Request, Response, ResponseBody};
use cubekit::backend::Backend;
use cubekit::backend::local::LocalBackend;
use cubekit::input::{Button, RawEvent};
use cubekit::render::Strip;
use nix::fcntl::{FcntlArg, SealFlag, fcntl};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio_seqpacket::UnixSeqpacket;
use tokio_seqpacket::ancillary::{AncillaryMessage, AncillaryMessageReader};

// ─────────────────────────────────────────────────────────────────────────────
// Mock cubed
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Default)]
struct MockState {
    buffers: Vec<u32>,
    seals_ok: Vec<bool>,
    presents: Vec<(u64, u32)>, // (seq, buffer_id)
}

struct MockConfig {
    protocol_version: String,
    /// Returned to *every* register attempt (the connection stays open), so the
    /// client exhausts its retries and surfaces the error.
    register_error: Option<CubeErrno>,
    /// Reply EBADREQ to this many register attempts, then OK (models the
    /// supervised MainPID race that clears after a few tens of ms).
    register_ebadreq_retries: u32,
    /// The `(key, value)` snapshot returned to the client's startup `get-all`
    /// (the parameter seed, SDS §5.4). Empty ⇒ `{}`.
    param_seed: Vec<(String, cube_proto::ParamValue)>,
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            protocol_version: "1.1".to_owned(),
            register_error: None,
            register_ebadreq_retries: 0,
            param_seed: Vec::new(),
        }
    }
}

struct Mock {
    path: std::path::PathBuf,
    _dir: tempfile::TempDir,
    state: Arc<Mutex<MockState>>,
    ev_tx: UnboundedSender<WireEvent>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Mock {
    fn start(cfg: MockConfig) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ctl");
        let state = Arc::new(Mutex::new(MockState::default()));
        let (ev_tx, ev_rx) = unbounded_channel::<WireEvent>();
        let (bound_tx, bound_rx) = std::sync::mpsc::channel::<()>();

        let thread = {
            let path = path.clone();
            let state = Arc::clone(&state);
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(run_mock(path, cfg, state, ev_rx, bound_tx));
            })
        };
        bound_rx.recv().unwrap();
        Mock {
            path,
            _dir: dir,
            state,
            ev_tx,
            thread: Some(thread),
        }
    }

    fn emit(&self, ev: WireEvent) {
        self.ev_tx.send(ev).unwrap();
    }

    fn backend(&self) -> anyhow::Result<LocalBackend> {
        LocalBackend::connect("picture", self.path.clone(), "dev".to_owned())
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        // Dropping ev_tx ends the mock loop; join the thread.
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

async fn run_mock(
    path: std::path::PathBuf,
    cfg: MockConfig,
    state: Arc<Mutex<MockState>>,
    mut ev_rx: tokio::sync::mpsc::UnboundedReceiver<WireEvent>,
    bound_tx: std::sync::mpsc::Sender<()>,
) {
    let mut listener = tokio_seqpacket::UnixSeqpacketListener::bind(&path).unwrap();
    bound_tx.send(()).unwrap();
    let conn = listener.accept().await.unwrap();

    // hello → respond with the configured version.
    let id = recv_id(&conn).await;
    let hello = serde_json::json!({ "protocol_version": cfg.protocol_version, "surface": "v6" });
    send_resp(&conn, ok_with(id, Some(hello))).await;

    // register: the client retries on EBADREQ (the supervised MainPID race), so
    // loop until we send OK. A persistent `register_error` is returned to every
    // attempt (the connection stays open) so the client exhausts its retries.
    let mut remaining_retries = cfg.register_ebadreq_retries;
    loop {
        let Ok(bytes) = recv_packet(&conn).await else {
            return;
        };
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let id = v.get("id").and_then(serde_json::Value::as_u64).unwrap();
        if let Some(code) = cfg.register_error {
            send_resp(&conn, err(id, code)).await;
            continue;
        }
        if remaining_retries > 0 {
            remaining_retries -= 1;
            send_resp(&conn, err(id, CubeErrno::EBADREQ)).await;
            continue;
        }
        send_resp(&conn, ok_with(id, None)).await;
        break;
    }

    // three buffer.register, each carrying a sealed memfd.
    for _ in 0..3 {
        let (bytes, fd) = recv_with_fd(&conn).await;
        let req: Request = serde_json::from_slice(&bytes).unwrap();
        let Request::BufferRegister { id, buffer_id, .. } = req else {
            panic!("expected buffer.register, got {req:?}");
        };
        let seals_ok = fd.is_some_and(|fd| seals_present(&fd));
        {
            let mut s = state.lock().unwrap();
            s.buffers.push(buffer_id);
            s.seals_ok.push(seals_ok);
        }
        send_resp(&conn, ok_with(id, None)).await;
    }

    // steady loop: drain presents, answer get-all, emit scripted events.
    loop {
        tokio::select! {
            ev = ev_rx.recv() => match ev {
                Some(e) => send_event(&conn, &e).await,
                None => break,
            },
            pkt = recv_packet(&conn) => match pkt {
                Ok(bytes) => match serde_json::from_slice::<Request>(&bytes) {
                    Ok(Request::Present { seq, buffer_id, .. }) => {
                        state.lock().unwrap().presents.push((seq, buffer_id));
                    }
                    Ok(Request::GetAll { id, .. }) => {
                        let values: std::collections::BTreeMap<String, cube_proto::ParamValue> =
                            cfg.param_seed.iter().cloned().collect();
                        let body = serde_json::json!({ "seq": 0, "values": values });
                        send_resp(&conn, ok_with(id, Some(body))).await;
                    }
                    _ => {}
                },
                Err(()) => break,
            },
        }
    }
}

// ── mock I/O helpers ─────────────────────────────────────────────────────────

fn ok_with(id: u64, result: Option<serde_json::Value>) -> Response {
    Response {
        id,
        ok: true,
        body: ResponseBody::Result { result },
    }
}

fn err(id: u64, code: CubeErrno) -> Response {
    Response {
        id,
        ok: false,
        body: ResponseBody::Error {
            error: CubeError {
                code,
                message: "scripted".to_owned(),
                context: std::collections::BTreeMap::new(),
            },
        },
    }
}

async fn send_resp(conn: &UnixSeqpacket, resp: Response) {
    conn.send(&serde_json::to_vec(&resp).unwrap())
        .await
        .unwrap();
}

async fn send_event(conn: &UnixSeqpacket, ev: &WireEvent) {
    conn.send(&serde_json::to_vec(ev).unwrap()).await.unwrap();
}

async fn recv_packet(conn: &UnixSeqpacket) -> Result<Vec<u8>, ()> {
    let mut buf = vec![0u8; cube_proto::MAX_MESSAGE_BYTES];
    match conn.recv(&mut buf).await {
        Ok(0) | Err(_) => Err(()),
        Ok(n) => {
            buf.truncate(n);
            Ok(buf)
        }
    }
}

async fn recv_id(conn: &UnixSeqpacket) -> u64 {
    let bytes = recv_packet(conn).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    v.get("id").and_then(serde_json::Value::as_u64).unwrap()
}

async fn recv_with_fd(conn: &UnixSeqpacket) -> (Vec<u8>, Option<OwnedFd>) {
    let mut data = vec![0u8; cube_proto::MAX_MESSAGE_BYTES];
    let mut anc = [0u8; 64];
    let mut bufs = [std::io::IoSliceMut::new(&mut data)];
    let (n, reader): (usize, AncillaryMessageReader) = conn
        .recv_vectored_with_ancillary(&mut bufs, &mut anc)
        .await
        .unwrap();
    let mut fd = None;
    for msg in reader.messages() {
        if let AncillaryMessage::FileDescriptors(fds) = msg {
            for borrowed in fds {
                fd = Some(borrowed.try_clone_to_owned().unwrap());
            }
        }
    }
    data.truncate(n);
    (data, fd)
}

fn seals_present(fd: &OwnedFd) -> bool {
    let required = (SealFlag::F_SEAL_SHRINK | SealFlag::F_SEAL_GROW | SealFlag::F_SEAL_SEAL).bits();
    match fcntl(fd.as_raw_fd(), FcntlArg::F_GET_SEALS) {
        Ok(bits) => (bits & required) == required,
        Err(_) => false,
    }
}

// ── test helpers ─────────────────────────────────────────────────────────────

/// Poll `f` until it returns true or the timeout elapses.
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

/// Drain events until `pred` matches one or the timeout elapses.
fn wait_for_event(
    backend: &mut LocalBackend,
    pred: impl Fn(cubekit::run::Event) -> bool,
    timeout: Duration,
) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if backend.poll_events().into_iter().any(&pred) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn handshake_registers_three_sealed_buffers() {
    let mock = Mock::start(MockConfig::default());
    let _backend = mock
        .backend()
        .expect("connect should succeed against a v6 daemon");

    assert!(
        wait_until(
            || mock.state.lock().unwrap().buffers.len() == 3,
            Duration::from_secs(2)
        ),
        "expected three buffer.register messages"
    );
    let s = mock.state.lock().unwrap();
    assert_eq!(s.buffers, vec![0, 1, 2], "buffer ids 0..3");
    assert_eq!(
        s.seals_ok,
        vec![true, true, true],
        "all memfds SHRINK|GROW|SEAL sealed"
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
fn register_ebadreq_gives_cube_app_hint() {
    let mock = Mock::start(MockConfig {
        register_error: Some(CubeErrno::EBADREQ),
        ..MockConfig::default()
    });
    let err = mock.backend().expect_err("EBADREQ register must fail");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("cube-app"),
        "expected sudo -u cube-app hint: {msg}"
    );
}

#[test]
fn supervised_register_retries_past_ebadreq() {
    // cubed replies EBADREQ to the first few register attempts while it waits for
    // systemd to publish the supervised unit's MainPID, then OK. The backend must
    // retry and connect — without this, no cubekit app could launch supervised.
    let mock = Mock::start(MockConfig {
        register_ebadreq_retries: 3,
        ..MockConfig::default()
    });
    let _backend = mock
        .backend()
        .expect("register should succeed after a few EBADREQ retries");
    assert!(
        wait_until(
            || mock.state.lock().unwrap().buffers.len() == 3,
            Duration::from_secs(2)
        ),
        "the three buffers registered once register finally succeeded"
    );
}

#[test]
fn present_displayed_maps_to_present_accepted() {
    let mock = Mock::start(MockConfig::default());
    let mut backend = mock.backend().unwrap();
    mock.emit(WireEvent::PresentDisplayed {
        seq: 1,
        buffer_id: 0,
    });
    assert!(
        wait_for_event(
            &mut backend,
            |e| e == cubekit::run::Event::PresentAccepted,
            Duration::from_secs(2)
        ),
        "present.displayed should surface as PresentAccepted"
    );
}

#[test]
fn lifecycle_events_map() {
    let mock = Mock::start(MockConfig::default());
    let mut backend = mock.backend().unwrap();

    mock.emit(WireEvent::FocusLost {
        reason: FocusLostReason::AppSwitch,
    });
    assert!(wait_for_event(
        &mut backend,
        |e| e == cubekit::run::Event::FocusLost,
        Duration::from_secs(2)
    ));

    mock.emit(WireEvent::FocusGained);
    assert!(wait_for_event(
        &mut backend,
        |e| e == cubekit::run::Event::FocusGained,
        Duration::from_secs(2)
    ));

    mock.emit(WireEvent::PowerState {
        state: PowerState::Blanked,
        event_seq: None,
    });
    assert!(wait_for_event(
        &mut backend,
        |e| e == cubekit::run::Event::PowerBlanked,
        Duration::from_secs(2)
    ));

    mock.emit(WireEvent::PowerState {
        state: PowerState::Active,
        event_seq: None,
    });
    assert!(wait_for_event(
        &mut backend,
        |e| e == cubekit::run::Event::PowerActive,
        Duration::from_secs(2)
    ));

    mock.emit(WireEvent::FocusLost {
        reason: FocusLostReason::Stopping,
    });
    assert!(wait_for_event(
        &mut backend,
        |e| e == cubekit::run::Event::Stopping,
        Duration::from_secs(2)
    ));
}

#[test]
fn input_events_map() {
    let mock = Mock::start(MockConfig::default());
    let mut backend = mock.backend().unwrap();

    mock.emit(WireEvent::InputEvent {
        input_seq: 1,
        t_us: 0,
        kind: "key".to_owned(),
        code: "btn_a".to_owned(),
        value: 1,
        player: 0,
    });
    assert!(
        wait_until(
            || backend
                .poll_input()
                .contains(&(0, RawEvent::Button(Button::A, true))),
            Duration::from_secs(2)
        ),
        "btn_a press should map to player-0 Button(A, true)"
    );

    // The real daemon renders gamepad buttons (evdev BTN_* range) with kind
    // "btn", not "key" — the shape an actual controller produces (regression:
    // the local backend used to drop these silently).
    mock.emit(WireEvent::InputEvent {
        input_seq: 2,
        t_us: 0,
        kind: "btn".to_owned(),
        code: "btn_start".to_owned(),
        value: 1,
        player: 0,
    });
    assert!(
        wait_until(
            || backend
                .poll_input()
                .contains(&(0, RawEvent::Button(Button::Start, true))),
            Duration::from_secs(2)
        ),
        "kind=btn btn_start press should map to player-0 Button(Start, true)"
    );

    // cube-gamepad §"Wire-format changes": the backend reads `player` off
    // `input.event` and routes to that player — a player-1 button must surface
    // tagged for player 1, never player 0.
    mock.emit(WireEvent::InputEvent {
        input_seq: 3,
        t_us: 0,
        kind: "btn".to_owned(),
        code: "btn_b".to_owned(),
        value: 1,
        player: 1,
    });
    assert!(
        wait_until(
            || backend
                .poll_input()
                .contains(&(1, RawEvent::Button(Button::B, true))),
            Duration::from_secs(2)
        ),
        "player-1 input.event should map to (1, Button(B, true))"
    );

    // The new per-player connect/disconnect events are RawEvent::Connected's
    // wire source (cube-gamepad §"Wire-format changes").
    mock.emit(WireEvent::InputPlayerConnected {
        player: 2,
        name: "pad".to_owned(),
        vid_pid: Some("2dc8:9018".to_owned()),
        hw_id: None,
    });
    assert!(
        wait_until(
            || backend
                .poll_input()
                .contains(&(2, RawEvent::Connected(true))),
            Duration::from_secs(2)
        ),
        "input.player_connected should map to (player, Connected(true))"
    );

    mock.emit(WireEvent::InputPlayerDisconnected { player: 2 });
    assert!(
        wait_until(
            || backend
                .poll_input()
                .contains(&(2, RawEvent::Connected(false))),
            Duration::from_secs(2)
        ),
        "input.player_disconnected should map to (player, Connected(false))"
    );
}

#[test]
fn buffer_release_recycles_the_id() {
    let mock = Mock::start(MockConfig::default());
    let mut backend = mock.backend().unwrap();
    let strip = Strip::new();

    // Consume all three buffers.
    backend.present(&strip);
    backend.present(&strip);
    backend.present(&strip);
    assert!(
        wait_until(
            || mock.state.lock().unwrap().presents.len() == 3,
            Duration::from_secs(2)
        ),
        "three presents recorded"
    );

    // Release buffer 1; the next present must reuse it (never a fourth buffer).
    mock.emit(WireEvent::BufferRelease {
        buffer_id: 1,
        seq: 2,
        reason: cube_proto::event::ReleaseReason::Displayed,
        layer: None,
    });
    backend.present(&strip); // blocks until the release arrives, then reuses id 1

    assert!(
        wait_until(
            || mock.state.lock().unwrap().presents.len() == 4,
            Duration::from_secs(2)
        ),
        "fourth present recorded"
    );
    let s = mock.state.lock().unwrap();
    assert_eq!(
        s.presents[3].1, 1,
        "fourth present reuses the released buffer id 1"
    );
    assert_eq!(s.buffers.len(), 3, "ring never grows past three buffers");
}

#[test]
fn ring_exhaustion_blocks_until_release() {
    let mock = Mock::start(MockConfig::default());
    let backend = mock.backend().unwrap();
    let done = Arc::new(AtomicUsize::new(0));

    let worker = {
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            let mut backend = backend;
            let strip = Strip::new();
            for _ in 0..4 {
                backend.present(&strip);
                done.fetch_add(1, Ordering::SeqCst);
            }
        })
    };

    // Three presents go through immediately; the fourth must block.
    assert!(
        wait_until(|| done.load(Ordering::SeqCst) == 3, Duration::from_secs(2)),
        "first three presents should not block"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        done.load(Ordering::SeqCst),
        3,
        "fourth present must block while all buffers are in flight"
    );

    // Release one — the fourth present unblocks.
    mock.emit(WireEvent::BufferRelease {
        buffer_id: 0,
        seq: 1,
        reason: cube_proto::event::ReleaseReason::Displayed,
        layer: None,
    });
    assert!(
        wait_until(|| done.load(Ordering::SeqCst) == 4, Duration::from_secs(2)),
        "fourth present should unblock after a buffer.release"
    );
    worker.join().unwrap();
}

// ── parameter propagation ────────────────────────────────────────────────────

/// Drain `poll_param_changes` until `pred` matches one or the timeout elapses.
fn wait_for_param(
    backend: &mut LocalBackend,
    pred: impl Fn(&(String, cube_proto::ParamValue)) -> bool,
    timeout: Duration,
) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if backend.poll_param_changes().iter().any(&pred) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// A live `param.changed` fan-out (what cubed sends for a `cubectl set`) is
/// surfaced through `poll_param_changes` so the main loop can apply it to the
/// app's ParamStore. Without this the running animation never sees the change
#[test]
fn param_changed_event_is_surfaced() {
    let mock = Mock::start(MockConfig::default());
    let mut backend = mock.backend().unwrap();
    mock.emit(WireEvent::ParamChanged {
        app: "picture".to_owned(),
        seq: 1,
        key: "palette".to_owned(),
        value: cube_proto::ParamValue::Enum("ClassicGreen".to_owned()),
        source: cube_proto::event::ChangeSource::default(),
        preset: None,
    });
    assert!(
        wait_for_param(
            &mut backend,
            |(k, v)| k == "palette"
                && *v == cube_proto::ParamValue::Enum("ClassicGreen".to_owned()),
            Duration::from_secs(2),
        ),
        "param.changed must surface as a (key, value) change"
    );
}

/// A `params.changed` batch (a `set-many` / `preset.load`) surfaces one entry
/// per key.
#[test]
fn params_changed_event_surfaces_every_key() {
    let mock = Mock::start(MockConfig::default());
    let mut backend = mock.backend().unwrap();
    let mut values = std::collections::BTreeMap::new();
    values.insert("speed".to_owned(), cube_proto::ParamValue::Float(2.0));
    values.insert(
        "palette".to_owned(),
        cube_proto::ParamValue::Enum("ClassicGreen".to_owned()),
    );
    mock.emit(WireEvent::ParamsChanged {
        app: "picture".to_owned(),
        seq: 2,
        values,
        source: cube_proto::event::ChangeSource::default(),
        preset: None,
    });
    // Both keys arrive in a single batch, so one `poll_param_changes` drains
    // them together — accumulate across polls rather than draining twice.
    let mut seen: Vec<String> = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2)
        && !(seen.iter().any(|k| k == "speed") && seen.iter().any(|k| k == "palette"))
    {
        seen.extend(backend.poll_param_changes().into_iter().map(|(k, _)| k));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(seen.iter().any(|k| k == "speed"), "speed missing: {seen:?}");
    assert!(
        seen.iter().any(|k| k == "palette"),
        "palette missing: {seen:?}"
    );
}

/// The startup `get-all` seed (cubed's authoritative snapshot) is delivered
/// through the same channel, so the first `poll_param_changes` carries it — the
/// app renders its first frame with cubed's values, not stale local defaults.
#[test]
fn get_all_seed_is_surfaced_on_connect() {
    let mock = Mock::start(MockConfig {
        param_seed: vec![(
            "palette".to_owned(),
            cube_proto::ParamValue::Enum("ClassicGreen".to_owned()),
        )],
        ..MockConfig::default()
    });
    let mut backend = mock.backend().unwrap();
    assert!(
        wait_for_param(
            &mut backend,
            |(k, v)| k == "palette"
                && *v == cube_proto::ParamValue::Enum("ClassicGreen".to_owned()),
            Duration::from_secs(2),
        ),
        "the get-all seed must be delivered as a param change on connect"
    );
}
