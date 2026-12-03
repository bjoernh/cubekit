//! Phase 12 / K1 acceptance (headless): the fallback loop hosts the admin socket,
//! and a `set` over that socket reaches the app's frames (cubekit-spec §13 K1,
//! §4.3, §10). The window itself is exercised separately under xvfb.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use cube_proto::{ParamValue, Request, Response, ResponseBody};
use cubekit::app::{App, AppInfo, Ctx, Frame, run_with_backend};
use cubekit::backend::Backend;
use cubekit::input::RawEvent;
use cubekit::render::Strip;
use cubekit::run::Event;

const APP: &str = "k1accept";

static OBSERVED: AtomicU32 = AtomicU32::new(0);
static STOP: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct DashParams {
    #[param(default = 10, min = 0, max = 100_000)]
    particles: u32,
}

struct Dash;

impl App for Dash {
    type Params = DashParams;
    fn init(_ctx: &mut Ctx<DashParams>) -> anyhow::Result<Self> {
        Ok(Dash)
    }
    fn frame(&mut self, f: &mut Frame<DashParams>) {
        OBSERVED.store(f.params().particles, Ordering::SeqCst);
    }
}

/// Keeps the loop running until the test asks it to stop, then sends `Sigterm`.
struct LiveBackend {
    first_present_done: bool,
    pending_accept: bool,
}

impl Backend for LiveBackend {
    fn poll_events(&mut self) -> Vec<Event> {
        if STOP.load(Ordering::SeqCst) {
            return vec![Event::Sigterm];
        }
        if self.pending_accept {
            self.pending_accept = false;
            return vec![Event::PresentAccepted];
        }
        Vec::new()
    }
    fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
        Vec::new()
    }
    fn present(&mut self, _strip: &Strip) {
        if !self.first_present_done {
            self.first_present_done = true;
            self.pending_accept = true;
        }
    }
    fn wait_next(&mut self, _fps: f32, _running: bool) {
        std::thread::sleep(Duration::from_millis(2));
    }
    fn wants_admin_socket(&self) -> bool {
        true
    }
}

fn connect(path: &std::path::Path) -> UnixStream {
    for _ in 0..200 {
        if let Ok(s) = UnixStream::connect(path) {
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            return s;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("admin socket never came up at {}", path.display());
}

fn rpc(reader: &mut impl BufRead, writer: &mut impl Write, req: &Request) -> Response {
    writer
        .write_all(serde_json::to_string(req).unwrap().as_bytes())
        .unwrap();
    writer.write_all(b"\n").unwrap();
    writer.flush().unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn k1_fallback_loop_hosts_admin_socket_and_applies_set() {
    STOP.store(false, Ordering::SeqCst);
    OBSERVED.store(0, Ordering::SeqCst);

    let loop_thread = std::thread::spawn(|| {
        let info = AppInfo {
            name: APP,
            ..AppInfo::defaults()
        };
        let backend = LiveBackend {
            first_present_done: false,
            pending_accept: false,
        };
        run_with_backend::<Dash, _>(info, backend).unwrap();
    });

    let path = cubekit::adminsock::socket_path(APP);
    let stream = connect(&path);
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);

    // describe works (K1 acceptance).
    assert!(
        rpc(
            &mut reader,
            &mut writer,
            &Request::Describe {
                id: 1,
                app: APP.into(),
                key: None
            }
        )
        .ok
    );

    // set is applied and reaches the app's frames.
    let set = rpc(
        &mut reader,
        &mut writer,
        &Request::Set {
            id: 2,
            app: APP.into(),
            key: "particles".into(),
            value: ParamValue::Int(1234),
        },
    );
    assert!(
        matches!(set.body, ResponseBody::Result { .. }),
        "set ok: {set:?}"
    );

    // Wait for a frame to observe the new value.
    let mut seen = false;
    for _ in 0..200 {
        if OBSERVED.load(Ordering::SeqCst) == 1234 {
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    STOP.store(true, Ordering::SeqCst);
    loop_thread.join().unwrap();

    assert!(
        seen,
        "a frame should observe the param set over the admin socket"
    );
}
