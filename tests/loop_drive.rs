//! Phase 9 red test: the main loop driven by a scripted headless backend
//! (cubekit-spec §3.2, §5.1). Verifies priming renders+presents before focus,
//! hooks fire on the right edges, and stop terminates the loop.

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};

use cubekit::app::{App, AppInfo, Ctx, Frame, run_with_backend};
use cubekit::backend::Backend;
use cubekit::input::RawEvent;
use cubekit::render::Strip;
use cubekit::run::Event;
use cubekit::runtime::PauseCauses;

#[derive(Default)]
struct Shared {
    init: u32,
    frames: u32,
    presents: u32,
    hooks: Vec<&'static str>,
    frames_at_first_pause: Option<u32>,
}

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(|| Mutex::new(Shared::default()));

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct TP {
    #[param(default = 0, min = 0, max = 10)]
    x: i32,
}

struct TestApp;

impl App for TestApp {
    type Params = TP;

    fn init(_ctx: &mut Ctx<TP>) -> anyhow::Result<Self> {
        SHARED.lock().unwrap().init += 1;
        Ok(TestApp)
    }

    fn frame(&mut self, _f: &mut Frame<TP>) {
        SHARED.lock().unwrap().frames += 1;
    }

    fn on_pause(&mut self, _ctx: &mut Ctx<TP>, _causes: PauseCauses) {
        let mut s = SHARED.lock().unwrap();
        s.hooks.push("pause");
        if s.frames_at_first_pause.is_none() {
            s.frames_at_first_pause = Some(s.frames);
        }
    }

    fn on_resume(&mut self, _ctx: &mut Ctx<TP>) {
        SHARED.lock().unwrap().hooks.push("resume");
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<TP>) {
        SHARED.lock().unwrap().hooks.push("stop");
    }
}

/// A scripted, headless backend. Each `poll_events` returns the next batch; the
/// first `present` synthesizes a `PresentAccepted` (priming → focused).
struct ScriptedBackend {
    script: VecDeque<Vec<Event>>,
    first_present_done: bool,
    pending_accept: bool,
}

impl Backend for ScriptedBackend {
    fn poll_events(&mut self) -> Vec<Event> {
        if self.pending_accept {
            self.pending_accept = false;
            return vec![Event::PresentAccepted];
        }
        self.script.pop_front().unwrap_or_default()
    }

    fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
        Vec::new()
    }

    fn present(&mut self, _strip: &Strip) {
        SHARED.lock().unwrap().presents += 1;
        if !self.first_present_done {
            self.first_present_done = true;
            self.pending_accept = true;
        }
    }

    fn wait_next(&mut self, _fps: f32, _running: bool) {
        // Headless: never blocks.
    }
}

#[test]
fn main_loop_primes_then_pauses_resumes_and_stops() {
    *SHARED.lock().unwrap() = Shared::default();

    let backend = ScriptedBackend {
        script: VecDeque::from(vec![
            vec![],                   // priming: render+present before focus
            vec![Event::FocusLost],   // pause
            vec![Event::FocusGained], // resume
            vec![Event::Sigterm],     // pause-before-stop, then stop
        ]),
        first_present_done: false,
        pending_accept: false,
    };

    let info = AppInfo {
        name: "loop-test",
        ..AppInfo::defaults()
    };
    run_with_backend::<TestApp, _>(info, backend).unwrap();

    let s = SHARED.lock().unwrap();
    assert_eq!(s.init, 1, "init runs once");
    assert_eq!(
        s.hooks,
        ["pause", "resume", "pause", "stop"],
        "hook edge sequence"
    );
    assert!(s.presents >= 1, "priming presented at least once");
    assert!(
        s.frames_at_first_pause.unwrap_or(0) >= 1,
        "priming rendered a frame before focus was lost (F1)"
    );
}
