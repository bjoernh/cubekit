//! W3 — the compositor **overlay** backend API (SDS v7 §5.13, §5.7.1, §6.1).
//!
//! Feature-symmetric with the libcube C++ overlay API (`cube/Overlay.h` +
//! `ControlPlaneClient::{acquireOverlay,releaseOverlay,sendPresent(layer)}`):
//! a cubekit app over the local SEQPACKET control plane can
//!
//!   1. **acquire** an overlay layer over its own base (`overlay.acquire`,
//!      with an [`OverlayInputMode`] — `modal` grabs non-reserved input),
//!   2. **present** an `ARGB8888` buffer into the returned `layer` id
//!      (`present { layer }` against a `buffer.register { format: ARGB8888 }`),
//!   3. **release** it (`overlay.release { layer }`),
//!   4. **observe** dismissal (the `overlay.dismissed { layer, reason }` event
//!      surfaced to the app), and
//!   5. read controller input **while the overlay is modal** (the existing
//!      `input.event` path — overlays don't change it).
//!
//! The wire shapes are inherited from `cube-proto` (W3 landed them in core); this
//! suite drives a real [`LocalBackend`] against an in-repo mock `cubed` modelled
//! on `tests/local_backend.rs`, extended with the overlay verbs.
//!
//! RED: the backend overlay API (`LocalBackend::{acquire_overlay,
//! present_overlay,release_overlay}` and `run::Event::OverlayDismissed`) does
//! not exist yet — this file must fail to compile until GREEN adds it.

#![cfg(all(feature = "local", target_os = "linux"))]

use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cube_proto::event::OverlayDismissReason;
use cube_proto::{
    CubeErrno, CubeError, Event as WireEvent, Format, OverlayInputMode, Request, Response,
    ResponseBody,
};
use cubekit::backend::Backend;
use cubekit::backend::local::LocalBackend;
use cubekit::input::{Button, RawEvent};
use cubekit::topo::{STRIP_HEIGHT, STRIP_WIDTH};
use nix::fcntl::{FcntlArg, SealFlag, fcntl};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio_seqpacket::UnixSeqpacket;
use tokio_seqpacket::ancillary::{AncillaryMessage, AncillaryMessageReader};

/// The layer id the mock `cubed` assigns to every `overlay.acquire` (returned in
/// the OK `result` and echoed on the subsequent `present`/`overlay.release`).
const OVERLAY_LAYER: u32 = 7;

// ─────────────────────────────────────────────────────────────────────────────
// Mock cubed
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Default)]
struct MockState {
    /// Every `buffer.register` seen, as `(buffer_id, format, sealed)`.
    buffers: Vec<(u32, Format, bool)>,
    /// The `input` mode carried by each `overlay.acquire`.
    overlay_acquires: Vec<Option<OverlayInputMode>>,
    /// Every `present`, as `(seq, buffer_id, layer)`.
    presents: Vec<(u64, u32, Option<u32>)>,
    /// Layer ids carried by each `overlay.release`.
    releases: Vec<u32>,
}

#[derive(Default)]
struct MockConfig {
    /// Reply to `overlay.acquire` with `EPERM` (the client lacks overlay
    /// capability) instead of an OK `{layer}` — drives the not-permitted path.
    overlay_acquire_eperm: bool,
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

    // hello → advertise a v6 (protocol 1.1) daemon.
    let id = recv_id(&conn).await;
    let hello = serde_json::json!({ "protocol_version": "1.1", "surface": "v6" });
    send_resp(&conn, ok_with(id, Some(hello))).await;

    // register → OK.
    let id = recv_id(&conn).await;
    send_resp(&conn, ok_with(id, None)).await;

    // three RGB565 base buffers, each carrying a sealed memfd.
    for _ in 0..3 {
        let (bytes, fd) = recv_with_fd(&conn).await.unwrap();
        let req: Request = serde_json::from_slice(&bytes).unwrap();
        let Request::BufferRegister {
            id,
            buffer_id,
            format,
            ..
        } = req
        else {
            panic!("expected buffer.register, got {req:?}");
        };
        record_buffer(&state, buffer_id, format, fd.as_ref());
        send_resp(&conn, ok_with(id, None)).await;
    }

    // steady loop: handle overlay verbs + presents, emit scripted events.
    loop {
        tokio::select! {
            ev = ev_rx.recv() => match ev {
                Some(e) => send_event(&conn, &e).await,
                None => break,
            },
            pkt = recv_with_fd(&conn) => match pkt {
                Ok((bytes, fd)) => handle_steady(&conn, &cfg, &state, &bytes, fd).await,
                Err(()) => break,
            },
        }
    }
}

async fn handle_steady(
    conn: &UnixSeqpacket,
    cfg: &MockConfig,
    state: &Arc<Mutex<MockState>>,
    bytes: &[u8],
    fd: Option<OwnedFd>,
) {
    let Ok(req) = serde_json::from_slice::<Request>(bytes) else {
        return;
    };
    match req {
        // Acquire an overlay layer over the app's base. The OK result carries
        // the assigned `{layer}`; `input` is recorded so the test can assert the
        // backend forwarded `modal`. With `overlay_acquire_eperm` the client is
        // rejected (it lacks overlay capability).
        Request::OverlayAcquire { id, input, .. } => {
            state.lock().unwrap().overlay_acquires.push(input);
            if cfg.overlay_acquire_eperm {
                send_resp(conn, err(id, CubeErrno::EPERM)).await;
            } else {
                let result = serde_json::json!({ "layer": OVERLAY_LAYER });
                send_resp(conn, ok_with(id, Some(result))).await;
            }
        }
        // The overlay's own ARGB8888 buffer (separate from the base ring).
        Request::BufferRegister {
            id,
            buffer_id,
            format,
            ..
        } => {
            record_buffer(state, buffer_id, format, fd.as_ref());
            send_resp(conn, ok_with(id, None)).await;
        }
        // Both base and overlay presents land here; `layer` distinguishes them.
        Request::Present {
            seq,
            buffer_id,
            layer,
            ..
        } => {
            state.lock().unwrap().presents.push((seq, buffer_id, layer));
        }
        Request::OverlayRelease { id, layer } => {
            state.lock().unwrap().releases.push(layer);
            send_resp(conn, ok_with(id, None)).await;
        }
        // The client's startup parameter seed: answer
        // immediately with an empty snapshot so `connect()` does not pay the
        // local backend's `get-all` timeout on every test in this suite.
        Request::GetAll { id, .. } => {
            let result = serde_json::json!({ "seq": 0, "values": {} });
            send_resp(conn, ok_with(id, Some(result))).await;
        }
        _ => {}
    }
}

fn record_buffer(
    state: &Arc<Mutex<MockState>>,
    buffer_id: u32,
    format: Format,
    fd: Option<&OwnedFd>,
) {
    let sealed = fd.is_some_and(seals_present);
    state
        .lock()
        .unwrap()
        .buffers
        .push((buffer_id, format, sealed));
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

async fn recv_with_fd(conn: &UnixSeqpacket) -> Result<(Vec<u8>, Option<OwnedFd>), ()> {
    let mut data = vec![0u8; cube_proto::MAX_MESSAGE_BYTES];
    let mut anc = [0u8; 64];
    let mut bufs = [std::io::IoSliceMut::new(&mut data)];
    let (n, reader): (usize, AncillaryMessageReader) = conn
        .recv_vectored_with_ancillary(&mut bufs, &mut anc)
        .await
        .map_err(|_| ())?;
    if n == 0 {
        return Err(());
    }
    let mut fd = None;
    for msg in reader.messages() {
        if let AncillaryMessage::FileDescriptors(fds) = msg {
            for borrowed in fds {
                fd = Some(borrowed.try_clone_to_owned().unwrap());
            }
        }
    }
    data.truncate(n);
    Ok((data, fd))
}

fn seals_present(fd: &OwnedFd) -> bool {
    let required = (SealFlag::F_SEAL_SHRINK | SealFlag::F_SEAL_GROW | SealFlag::F_SEAL_SEAL).bits();
    match fcntl(fd.as_raw_fd(), FcntlArg::F_GET_SEALS) {
        Ok(bits) => (bits & required) == required,
        Err(_) => false,
    }
}

// ── test helpers ─────────────────────────────────────────────────────────────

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

/// A full-strip ARGB8888 frame (opaque green) to present into an overlay layer.
fn argb_frame() -> Vec<u32> {
    vec![0xFF00_FF00u32; (STRIP_WIDTH * STRIP_HEIGHT) as usize]
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

/// The full client-overlay lifecycle over the local control plane: acquire a
/// **modal** overlay, present an ARGB8888 frame into the returned layer, read
/// controller input while it is up, observe an `overlay.dismissed`, and release.
#[test]
fn modal_overlay_acquire_present_input_dismiss_release() {
    let mock = Mock::start(MockConfig::default());
    let mut backend = mock.backend().expect("connect against the v6 mock");

    // 1) Acquire a modal overlay; the daemon assigns the layer id.
    let layer = backend
        .acquire_overlay(OverlayInputMode::Modal, None)
        .expect("overlay.acquire should succeed");
    assert_eq!(
        layer, OVERLAY_LAYER,
        "acquire returns the daemon-assigned layer id"
    );
    assert!(
        wait_until(
            || mock.state.lock().unwrap().overlay_acquires == vec![Some(OverlayInputMode::Modal)],
            Duration::from_secs(2),
        ),
        "the backend must emit overlay.acquire with input=modal"
    );

    // 2) Present an ARGB8888 frame into the overlay layer.
    backend
        .present_overlay(layer, &argb_frame())
        .expect("overlay present should succeed");
    assert!(
        wait_until(
            || {
                mock.state
                    .lock()
                    .unwrap()
                    .presents
                    .iter()
                    .any(|&(_, _, l)| l == Some(OVERLAY_LAYER))
            },
            Duration::from_secs(2),
        ),
        "a present carrying {{ layer }} must reach the daemon"
    );
    {
        let s = mock.state.lock().unwrap();
        let (_, buffer_id, _) = *s
            .presents
            .iter()
            .find(|&&(_, _, l)| l == Some(OVERLAY_LAYER))
            .expect("an overlay-layer present was recorded");
        let buf = s
            .buffers
            .iter()
            .find(|&&(id, _, _)| id == buffer_id)
            .copied()
            .expect("the presented overlay buffer was registered");
        assert_eq!(
            buf.1,
            Format::Argb8888,
            "overlay buffers are ARGB8888 (SDS v7 §5.13)"
        );
        assert!(
            buf.2,
            "the overlay memfd is SHRINK|GROW|SEAL sealed, like base buffers"
        );
    }

    // 3) Modal input is readable while the overlay is up: a controller press
    //    routed to the overlay owner surfaces on the ordinary input path.
    mock.emit(WireEvent::InputEvent {
        input_seq: 1,
        t_us: 0,
        kind: "btn".to_owned(),
        code: "btn_a".to_owned(),
        value: 1,
        player: 0,
    });
    assert!(
        wait_until(
            || backend
                .poll_input()
                .contains(&(0, RawEvent::Button(Button::A, true))),
            Duration::from_secs(2),
        ),
        "input must reach the app while its modal overlay is shown"
    );

    // 4) The daemon dismisses the overlay; the backend surfaces it to the app.
    mock.emit(WireEvent::OverlayDismissed {
        layer: OVERLAY_LAYER,
        reason: OverlayDismissReason::FocusLost,
    });
    assert!(
        wait_until(
            || backend
                .poll_events()
                .contains(&cubekit::run::Event::OverlayDismissed {
                    layer: OVERLAY_LAYER,
                    reason: OverlayDismissReason::FocusLost,
                }),
            Duration::from_secs(2),
        ),
        "overlay.dismissed {{ layer, reason }} must surface as run::Event::OverlayDismissed"
    );

    // 5) Release the overlay layer.
    backend
        .release_overlay(layer)
        .expect("overlay.release should succeed");
    assert!(
        wait_until(
            || mock.state.lock().unwrap().releases.contains(&OVERLAY_LAYER),
            Duration::from_secs(2),
        ),
        "the backend must emit overlay.release {{ layer }}"
    );
}

/// A client without overlay capability is rejected at `overlay.acquire` with
/// `EPERM` — feature-symmetric with libcube's `OverlayNotPermittedError`. The
/// backend surfaces it as an error, not a panic.
#[test]
fn overlay_acquire_without_capability_is_rejected() {
    let mock = Mock::start(MockConfig {
        overlay_acquire_eperm: true,
    });
    let mut backend = mock.backend().expect("connect against the v6 mock");

    let err = backend
        .acquire_overlay(OverlayInputMode::Modal, None)
        .expect_err("an EPERM overlay.acquire must surface as an error");
    let msg = format!("{err:#}").to_lowercase();
    assert!(
        msg.contains("overlay") || msg.contains("perm"),
        "the error should name the overlay-permission denial: {msg}"
    );
}
