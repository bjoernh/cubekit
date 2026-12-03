//! WAVE R5.9 — overlay pacing, release routing, and reachability against a mock
//! `cubed` that **emits `buffer.release` for overlay presents** (SDS v7 §5.13,
//! §6.1). The release-emitting mock is the gap that hid the R5.1 free-ring
//! poisoning: the earlier `tests/overlay_backend.rs` mock never released overlay
//! buffers, so it could not observe an overlay release corrupting the base ring.
//!
//! Covered:
//!   * **Gate** — a base animation drops **zero** frames (contiguous `seq`) while
//!     an overlay animates, because overlay releases feed a per-layer channel,
//!     never the base ring (R5.1/R5.2).
//!   * present-after-dismissed → typed error (R5.5/R5.7).
//!   * release of an unknown layer → typed error (R5.6).
//!   * double-acquire → two distinct layer ids, both usable (R5.2).
//!   * `z` forwarding on `overlay.acquire` (R5.9).
//!   * `launch`/`focus` carry a `TransitionSpec` on the wire (R5.8/R5.9).
//!   * the R4.3 golden wire fixtures decode to the expected shapes (R5.9).

#![cfg(all(feature = "local", target_os = "linux"))]

use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cube_proto::event::{OverlayDismissReason, ReleaseReason};
use cube_proto::{
    CubeErrno, CubeError, Event as WireEvent, OverlayInputMode, Request, Response, ResponseBody,
    TransitionKind, TransitionSpec,
};
use cubekit::backend::local::LocalBackend;
use cubekit::backend::{Backend, OverlayError};
use cubekit::render::Strip;
use cubekit::topo::{STRIP_HEIGHT, STRIP_WIDTH};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio_seqpacket::UnixSeqpacket;
use tokio_seqpacket::ancillary::{AncillaryMessage, AncillaryMessageReader};

// ─────────────────────────────────────────────────────────────────────────────
// Mock cubed (release-emitting)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Default)]
struct MockState {
    /// Base-layer presents `(seq, buffer_id)` (`layer` absent).
    base_presents: Vec<(u64, u32)>,
    /// Overlay presents `(seq, buffer_id, layer)`.
    overlay_presents: Vec<(u64, u32, u32)>,
    /// `overlay.acquire` args `(z, input)`.
    acquires: Vec<(Option<i32>, Option<OverlayInputMode>)>,
    /// `overlay.release` layer ids seen.
    releases: Vec<u32>,
    /// `launch` `(app, transition)`.
    launches: Vec<(String, Option<TransitionSpec>)>,
    /// `focus` `(app, transition)`.
    focuses: Vec<(String, Option<TransitionSpec>)>,
    /// Layer ids this mock has handed out and not yet released.
    live_layers: Vec<u32>,
    /// Next layer id to assign.
    next_layer: u32,
}

struct Mock {
    path: std::path::PathBuf,
    _dir: tempfile::TempDir,
    state: Arc<Mutex<MockState>>,
    ev_tx: UnboundedSender<WireEvent>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Mock {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ctl");
        let state = Arc::new(Mutex::new(MockState {
            next_layer: 7,
            ..MockState::default()
        }));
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
                rt.block_on(run_mock(path, state, ev_rx, bound_tx));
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
        LocalBackend::connect("overlay-menu", self.path.clone(), "dev".to_owned())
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
    state: Arc<Mutex<MockState>>,
    mut ev_rx: tokio::sync::mpsc::UnboundedReceiver<WireEvent>,
    bound_tx: std::sync::mpsc::Sender<()>,
) {
    let mut listener = tokio_seqpacket::UnixSeqpacketListener::bind(&path).unwrap();
    bound_tx.send(()).unwrap();
    let conn = listener.accept().await.unwrap();

    // hello → v6 (protocol 1.1) daemon.
    let id = recv_id(&conn).await;
    send_resp(
        &conn,
        ok(
            id,
            Some(serde_json::json!({ "protocol_version": "1.1", "surface": "v6" })),
        ),
    )
    .await;
    // register → OK.
    let id = recv_id(&conn).await;
    send_resp(&conn, ok(id, None)).await;
    // three RGB565 base buffers.
    for _ in 0..3 {
        let (bytes, _fd) = recv_with_fd(&conn).await.unwrap();
        let Request::BufferRegister { id, .. } = serde_json::from_slice(&bytes).unwrap() else {
            panic!("expected base buffer.register");
        };
        send_resp(&conn, ok(id, None)).await;
    }

    loop {
        tokio::select! {
            ev = ev_rx.recv() => match ev {
                Some(e) => send_event(&conn, &e).await,
                None => break,
            },
            pkt = recv_with_fd(&conn) => match pkt {
                Ok((bytes, _fd)) => {
                    if !handle(&conn, &state, &bytes).await { break; }
                }
                Err(()) => break,
            },
        }
    }
}

/// Handle one request; returns false on a decode failure that should stop the
/// loop (none expected). Emits a `buffer.release` back for every `present` so the
/// client ring keeps flowing.
async fn handle(conn: &UnixSeqpacket, state: &Arc<Mutex<MockState>>, bytes: &[u8]) -> bool {
    let Ok(req) = serde_json::from_slice::<Request>(bytes) else {
        return true;
    };
    match req {
        Request::OverlayAcquire { id, z, input } => {
            let layer = {
                let mut s = state.lock().unwrap();
                s.acquires.push((z, input));
                let layer = s.next_layer;
                s.next_layer += 1;
                s.live_layers.push(layer);
                layer
            };
            send_resp(conn, ok(id, Some(serde_json::json!({ "layer": layer })))).await;
        }
        Request::BufferRegister { id, .. } => {
            send_resp(conn, ok(id, None)).await;
        }
        Request::Present {
            seq,
            buffer_id,
            layer,
            ..
        } => {
            match layer {
                Some(l) => state
                    .lock()
                    .unwrap()
                    .overlay_presents
                    .push((seq, buffer_id, l)),
                None => state.lock().unwrap().base_presents.push((seq, buffer_id)),
            }
            // Release the buffer straight back so the client never wedges — base
            // releases carry no `layer`, overlay releases carry it (R4.1).
            send_event(
                conn,
                &WireEvent::BufferRelease {
                    buffer_id,
                    seq,
                    reason: ReleaseReason::Displayed,
                    layer,
                },
            )
            .await;
        }
        Request::OverlayRelease { id, layer } => {
            let known = {
                let mut s = state.lock().unwrap();
                s.releases.push(layer);
                if let Some(pos) = s.live_layers.iter().position(|&l| l == layer) {
                    s.live_layers.remove(pos);
                    true
                } else {
                    false
                }
            };
            if known {
                send_resp(conn, ok(id, None)).await;
            } else {
                send_resp(conn, err(id, CubeErrno::ENOENT)).await;
            }
        }
        Request::Launch {
            id,
            app,
            transition,
        } => {
            state.lock().unwrap().launches.push((app, transition));
            send_resp(conn, ok(id, None)).await;
        }
        Request::Focus {
            id,
            app,
            transition,
        } => {
            state.lock().unwrap().focuses.push((app, transition));
            send_resp(conn, ok(id, None)).await;
        }
        // The client's startup parameter seed: answer
        // immediately with an empty snapshot so `connect()` does not pay the
        // local backend's `get-all` timeout on every test in this suite.
        Request::GetAll { id, .. } => {
            let result = serde_json::json!({ "seq": 0, "values": {} });
            send_resp(conn, ok(id, Some(result))).await;
        }
        _ => {}
    }
    true
}

// ── mock I/O helpers ──────────────────────────────────────────────────────────

fn ok(id: u64, result: Option<serde_json::Value>) -> Response {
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
                context: BTreeMap::new(),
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

fn wait_until(mut f: impl FnMut() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    f()
}

fn argb_frame(color: u32) -> Vec<u32> {
    vec![color; (STRIP_WIDTH * STRIP_HEIGHT) as usize]
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

/// GATE (R5.1/R5.2): a base animation drops **zero** frames while an overlay
/// animates. Overlay `buffer.release`s feed the per-layer channel, never the
/// base ring, so every base present reaches the daemon with a contiguous `seq`.
/// On the pre-R5.1 code the overlay releases poisoned the base free-list and the
/// I/O thread silently dropped base presents into unregistered buffer ids.
#[test]
fn base_animation_drops_zero_frames_while_overlay_animates() {
    const N: u32 = 40;
    let mock = Mock::start();
    let mut backend = mock.backend().expect("connect to v6 mock");
    let strip = Strip::new();

    let layer = backend
        .acquire_overlay(OverlayInputMode::Modal, Some(2))
        .expect("acquire");

    // Interleave many base + overlay presents. Overlay double-buffering means the
    // 3rd overlay present would block if releases were not routed back — the mock
    // releases every present, so both streams flow.
    for i in 0..N {
        backend.present(&strip);
        backend
            .present_overlay(layer, &argb_frame(0xFF00_FF00 | i))
            .expect("overlay present");
    }

    assert!(
        wait_until(
            || mock.state.lock().unwrap().base_presents.len() >= N as usize,
            Duration::from_secs(5),
        ),
        "all {N} base presents must reach the daemon (got {})",
        mock.state.lock().unwrap().base_presents.len()
    );

    let s = mock.state.lock().unwrap();
    // Zero drops: base seqs are exactly 1..=N, contiguous, none missing.
    let base_seqs: Vec<u64> = s.base_presents.iter().map(|&(seq, _)| seq).collect();
    let expected: Vec<u64> = (1..=u64::from(N)).collect();
    assert_eq!(
        base_seqs, expected,
        "base present seqs must be contiguous with zero gaps (free-ring poisoning would drop some)"
    );
    // Base presents only ever cycle the three base ring ids.
    assert!(
        s.base_presents.iter().all(|&(_, id)| id < 3),
        "base presents must only use base ring ids 0..3, got {:?}",
        s.base_presents
    );
    // Overlay presents only ever use overlay ids (>= 3) and the acquired layer.
    assert!(
        s.overlay_presents
            .iter()
            .all(|&(_, id, l)| id >= 3 && l == layer),
        "overlay presents must use overlay ids and the acquired layer"
    );
    assert!(
        !s.overlay_presents.is_empty(),
        "overlay presents were recorded"
    );
}

/// R5.7: presenting into a layer the daemon has dismissed is a typed error, not
/// a silent send into a torn-down layer.
#[test]
fn present_after_dismissed_errors() {
    let mock = Mock::start();
    let mut backend = mock.backend().expect("connect");
    let layer = backend
        .acquire_overlay(OverlayInputMode::None, None)
        .expect("acquire");

    mock.emit(WireEvent::OverlayDismissed {
        layer,
        reason: OverlayDismissReason::FocusLost,
    });
    // Drain events so the backend records the dismissal (poll_events applies the
    // hygiene: mark dismissed + drop memfds).
    assert!(
        wait_until(
            || backend.poll_events().iter().any(|e| matches!(
                e,
                cubekit::run::Event::OverlayDismissed { layer: l, .. } if *l == layer
            )),
            Duration::from_secs(2),
        ),
        "the dismissal must surface"
    );

    let e = backend
        .present_overlay(layer, &argb_frame(0xFFFF_0000))
        .expect_err("present after dismissal must error");
    assert!(
        matches!(e, OverlayError::Dismissed(l) if l == layer),
        "expected Dismissed({layer}), got {e:?}"
    );
}

/// R5.6: releasing a layer the connection never acquired surfaces a typed error
/// (the daemon answers `ENOENT`).
#[test]
fn release_unknown_layer_errors() {
    let mock = Mock::start();
    let mut backend = mock.backend().expect("connect");
    let e = backend
        .release_overlay(4242)
        .expect_err("releasing an unknown layer must error");
    assert!(
        matches!(e, OverlayError::InvalidLayer(_)),
        "expected InvalidLayer, got {e:?}"
    );
}

/// R5.2: two overlays acquired over one connection get distinct layer ids and
/// both present independently (double-acquire).
#[test]
fn double_acquire_yields_distinct_layers() {
    let mock = Mock::start();
    let mut backend = mock.backend().expect("connect");
    let a = backend
        .acquire_overlay(OverlayInputMode::Modal, Some(1))
        .expect("acquire a");
    let b = backend
        .acquire_overlay(OverlayInputMode::None, Some(3))
        .expect("acquire b");
    assert_ne!(a, b, "each acquire returns a distinct layer id");

    backend
        .present_overlay(a, &argb_frame(0xFF00_00FF))
        .expect("present a");
    backend
        .present_overlay(b, &argb_frame(0xFF00_FF00))
        .expect("present b");

    assert!(
        wait_until(
            || {
                let s = mock.state.lock().unwrap();
                s.overlay_presents.iter().any(|&(_, _, l)| l == a)
                    && s.overlay_presents.iter().any(|&(_, _, l)| l == b)
            },
            Duration::from_secs(3),
        ),
        "both overlays present into their own layer"
    );
    // z was forwarded on each acquire (R5.9).
    let s = mock.state.lock().unwrap();
    assert!(
        s.acquires
            .contains(&(Some(1), Some(OverlayInputMode::Modal)))
            && s.acquires
                .contains(&(Some(3), Some(OverlayInputMode::None))),
        "z and input were forwarded on overlay.acquire: {:?}",
        s.acquires
    );
}

/// R5.8/R5.9: `launch`/`focus` carry a `TransitionSpec` on the wire, including a
/// non-cut kind that only exists after the R4 six-kind proto.
#[test]
fn launch_and_focus_carry_transition_spec() {
    let mock = Mock::start();
    let mut backend = mock.backend().expect("connect");

    let dissolve = TransitionSpec {
        kind: TransitionKind::Dissolve,
        duration_ms: Some(250),
    };
    backend
        .launch_app("pixelflow", Some(dissolve))
        .expect("launch");
    backend
        .focus_app(
            "clock",
            Some(TransitionSpec {
                kind: TransitionKind::Push,
                duration_ms: None,
            }),
        )
        .expect("focus");

    assert!(
        wait_until(
            || {
                let s = mock.state.lock().unwrap();
                !s.launches.is_empty() && !s.focuses.is_empty()
            },
            Duration::from_secs(2),
        ),
        "launch + focus reached the daemon"
    );
    let s = mock.state.lock().unwrap();
    assert_eq!(
        s.launches[0],
        ("pixelflow".to_owned(), Some(dissolve)),
        "launch carried the dissolve TransitionSpec verbatim"
    );
    assert_eq!(
        s.focuses[0],
        (
            "clock".to_owned(),
            Some(TransitionSpec {
                kind: TransitionKind::Push,
                duration_ms: None
            })
        ),
        "focus carried the push TransitionSpec verbatim"
    );
}

/// The golden wire fixtures decode into the exact shapes cubekit's backend
/// routes on — the cross-SDK contract artifact (vendored from the `cube-proto`
/// repository, `crates/cube-proto/tests/fixtures/wire`). A drift in the
/// daemon's wire vocabulary fails here.
#[test]
fn golden_wire_fixtures_decode() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/wire");
    let read = |name: &str| std::fs::read(format!("{dir}/{name}")).unwrap();

    // Overlay-buffer release carries the `layer` field (routes to the overlay
    // channel, R5.1); base release omits it (routes to the base ring).
    let ov: WireEvent = serde_json::from_slice(&read("buffer_release_overlay.json")).unwrap();
    match ov {
        WireEvent::BufferRelease {
            layer, buffer_id, ..
        } => {
            assert_eq!(layer, Some(7));
            assert_eq!(buffer_id, 2);
        }
        other => panic!("expected overlay buffer.release, got {other:?}"),
    }
    let base: WireEvent = serde_json::from_slice(&read("buffer_release_base.json")).unwrap();
    match base {
        WireEvent::BufferRelease { layer, .. } => assert_eq!(layer, None),
        other => panic!("expected base buffer.release, got {other:?}"),
    }

    // present { layer } and overlay.dismissed round-trip.
    let present: Request = serde_json::from_slice(&read("present_with_layer.json")).unwrap();
    assert!(matches!(present, Request::Present { layer: Some(7), .. }));
    let dismissed: WireEvent = serde_json::from_slice(&read("overlay_dismissed.json")).unwrap();
    assert!(matches!(
        dismissed,
        WireEvent::OverlayDismissed {
            layer: 7,
            reason: OverlayDismissReason::Released
        }
    ));
    // The forward-compat contract artifact: an
    // `overlay.dismissed` carrying a `reason` token this build does not know
    // decodes strictly to `OverlayDismissReason::Unknown` — the same catch-all
    // libcube maps to, so both SDKs converge on one shape.
    let unknown: WireEvent =
        serde_json::from_slice(&read("overlay_dismissed_unknown_reason.json")).unwrap();
    assert!(matches!(
        unknown,
        WireEvent::OverlayDismissed {
            layer: 7,
            reason: OverlayDismissReason::Unknown
        }
    ));

    // launch carries a TransitionSpec.
    let launch: Request = serde_json::from_slice(&read("transition_on_launch.json")).unwrap();
    match launch {
        Request::Launch { transition, .. } => {
            assert_eq!(
                transition,
                Some(TransitionSpec {
                    kind: TransitionKind::Cut,
                    duration_ms: None
                })
            );
        }
        other => panic!("expected launch, got {other:?}"),
    }
    // (The unknown-reason strict decode → `OverlayDismissReason::Unknown` is
    //  also unit-tested in `src/backend/local.rs::tests`; folded
    //  the former R5.5 tolerant-recovery path into the proto enum's
    //  `#[serde(other)]` catch-all.)
}
