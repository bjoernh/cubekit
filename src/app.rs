//! The app model — `App`, `AppInfo`, `Ctx`, `Frame` — and the backend-agnostic
//! main loop (`run_with_backend`) that wires them to a [`Backend`] (cubekit-spec
//! §3, §5, §6.1).
//!
//! `AppInfo` mirrors `manifest.toml` field for field (§3.1). The loop is the
//! integration keystone: it owns the [`crate::runtime::Runtime`], drives the
//! [`crate::run::RunState`] machine from backend [`Event`]s, fires the lifecycle
//! hooks on the running ⇄ paused edges, produces and presents frames while
//! running, and tears the runtime down within a bounded budget on stop (§3.2).

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::backend::{Backend, OverlayError};
use crate::input::{Joystick, Players};
use crate::params::{ParamStore, Params};
use crate::persistence;
use crate::render::space;
use crate::render::{FaceView, Strip, Toast, ToastQueue};
use crate::run::{Action, RunState, clamp_dt, should_produce_frame};
use crate::runtime::{
    EventDrain, EventSender, LifecycleState, PauseCauses, Resource, Runtime, Task,
};
use crate::topo::Face;

use embedded_graphics::pixelcolor::Rgb565;
use glam::Vec3;

/// The app category, mirroring `manifest.toml` `[app] category`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Category {
    /// A non-interactive animation.
    #[default]
    Animation,
    /// An interactive game.
    Game,
    /// An informational display / dashboard.
    Info,
}

/// A required input device (manifest `[requires] inputs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A joystick / controller.
    Joystick,
}

/// A required sensor (manifest `[requires] sensors`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensor {
    /// The inertial measurement unit (gravity / orientation).
    Imu,
}

/// The capability requirements declared by an app (manifest `[requires]`).
///
/// Const-constructible with empty slices so `AppInfo` literals stay `const`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Requires {
    /// Required input devices.
    pub inputs: &'static [Input],
    /// Required sensors.
    pub sensors: &'static [Sensor],
    /// Whether the app needs network access (manifest `[requires] network`).
    pub network: bool,
}

impl Requires {
    /// An empty requirement set (no inputs, no sensors, no network).
    #[must_use]
    pub const fn none() -> Self {
        Self {
            inputs: &[],
            sensors: &[],
            network: false,
        }
    }
}

impl Default for Requires {
    fn default() -> Self {
        Self::none()
    }
}

/// App metadata, mirroring `manifest.toml` (cubekit-spec §3.1). Built as a
/// `const` literal via [`AppInfo::defaults`] for the fields you don't override.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppInfo {
    /// The app's stable id (`manifest.toml` `[app] name`), used for config paths.
    pub name: &'static str,
    /// Human-readable name (`[app] display_name`).
    pub display_name: &'static str,
    /// Crate version (`[app] version`).
    pub version: &'static str,
    /// App category.
    pub category: Category,
    /// Whether the app permits idle blanking (manifest `[power] idle_blank`).
    pub idle_blank: bool,
    /// Capability requirements (`[requires]`).
    pub requires: Requires,
    /// Target frame rate (frames per second).
    pub fps: f32,
    /// Whether this app may acquire a client overlay over itself (manifest
    /// `[overlay] provides`, SDS v7 §5.13 — remediation R2.4/R5.3). `cubed` grants
    /// the overlay capability only to apps that declare it; leave `false` unless
    /// the app calls [`Frame::acquire_overlay`].
    pub overlay_provides: bool,
    /// Optional accent token from the closed core-owned palette (manifest
    /// `[app] accent`, SDS v7.1 §A1/§A2). `None` ⇒ omitted from the manifest,
    /// companion default.
    pub accent: Option<cube_config::Accent>,
    /// Optional short blurb for the companion Arcade sub-line (manifest
    /// `[app] description`, SDS v7.1 §A1). `None` ⇒ omitted.
    pub description: Option<&'static str>,
    /// Optional preview image/gif filename, resolved flat in the app's install
    /// directory next to `manifest.toml` (manifest `[app] preview`, SDS v7.1
    /// §A1/§A3). `None` ⇒ omitted.
    pub preview: Option<&'static str>,
    /// Optional structured player count `(min, max)` — mapped to
    /// `cube_config::Players { min, max }` on emit (manifest `[app] players`,
    /// SDS v7.1 §A1). Validated `min >= 1, min <= max` by the loader; omit for
    /// non-player apps (visualizers/utilities). `None` ⇒ omitted.
    pub players: Option<(u32, u32)>,
}

impl AppInfo {
    /// The default `AppInfo`, usable in `const` context (`Default::default` is
    /// not `const`): empty names, version `"0.0.0"`, `Animation`, no idle-blank,
    /// no requirements, 30 fps.
    #[must_use]
    pub const fn defaults() -> Self {
        Self {
            name: "",
            display_name: "",
            version: "0.0.0",
            category: Category::Animation,
            idle_blank: false,
            requires: Requires::none(),
            fps: 30.0,
            overlay_provides: false,
            accent: None,
            description: None,
            preview: None,
            players: None,
        }
    }
}

impl Default for AppInfo {
    fn default() -> Self {
        Self::defaults()
    }
}

/// A cubekit application (cubekit-spec §3.1).
///
/// `init` is the only fallible hook; `frame` runs every frame while running;
/// `on_pause` / `on_resume` / `on_stop` fire on the lifecycle edges and default
/// to no-ops.
pub trait App: Sized {
    /// The app's parameter set (derived via `#[derive(Params)]`).
    type Params: Params;

    /// Once, before the first frame. Allocate state, spawn tasks, load assets.
    fn init(ctx: &mut Ctx<Self::Params>) -> anyhow::Result<Self>;

    /// Every frame while running (presentable ∧ power-active, §3.2).
    fn frame(&mut self, f: &mut Frame<Self::Params>);

    /// The first pause cause appeared (running → paused). Default: no-op.
    fn on_pause(&mut self, _ctx: &mut Ctx<Self::Params>, _causes: PauseCauses) {}

    /// The last pause cause cleared (paused → running). Default: no-op.
    fn on_resume(&mut self, _ctx: &mut Ctx<Self::Params>) {}

    /// Shutdown initiated. Hard budget: milliseconds. Default: no-op.
    fn on_stop(&mut self, _ctx: &mut Ctx<Self::Params>) {}

    /// A client overlay this app acquired was dismissed by the daemon
    /// (`overlay.dismissed`, SDS v7 §5.13, §6.1 — remediation R5.3). The app MUST
    /// stop presenting into `layer`; `reason` is why. A reason token this build
    /// does not recognise arrives as
    /// [`cube_proto::event::OverlayDismissReason::Unknown`] —
    /// still stop presenting. Default: no-op. Delivered from the main loop as the
    /// matching lifecycle event is drained, before the next frame.
    fn on_overlay_dismissed(
        &mut self,
        _ctx: &mut Ctx<Self::Params>,
        _layer: u32,
        _reason: cube_proto::event::OverlayDismissReason,
    ) {
    }
}

/// The persistent app context, available in `init` and the lifecycle hooks
/// (cubekit-spec §3.1, §5.3, §7). Holds runtime access, the parameter store, the
/// current pause causes, and the fps target.
pub struct Ctx<P: Params> {
    runtime: Runtime,
    store: Arc<ParamStore<P>>,
    pause_causes: PauseCauses,
    fps: f32,
    #[cfg(feature = "audio")]
    audio: Option<crate::audio::AudioCapture>,
}

impl<P: Params> Ctx<P> {
    /// Spawn a one-shot async task. Poll the returned [`Task`] from a later frame.
    pub fn spawn<F>(&self, fut: F) -> Task<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.runtime.spawn(fut)
    }

    /// Spawn CPU-heavy blocking work on the runtime's blocking pool.
    pub fn spawn_blocking<F, T>(&self, f: F) -> Task<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        self.runtime.spawn_blocking(f)
    }

    /// A recurring fetch that publishes its latest success as a snapshot.
    pub fn resource<T, F, Fut>(
        &self,
        interval: Duration,
        paused_interval: Option<Duration>,
        factory: F,
    ) -> Resource<T>
    where
        T: Send + Sync + 'static,
        F: Fn() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        self.runtime.resource(interval, paused_interval, factory)
    }

    /// A resource fed by an async stream; each item replaces the latest value.
    pub fn resource_from_stream<T, S>(&self, stream: S) -> Resource<T>
    where
        T: Send + Sync + 'static,
        S: futures_core::Stream<Item = T> + Send + 'static,
    {
        self.runtime.resource_from_stream(stream)
    }

    /// An in-order event channel: send from tasks, drain from frames.
    pub fn events<T: Send + 'static>(&self) -> (EventSender<T>, EventDrain<T>) {
        self.runtime.events()
    }

    /// A watch receiver of the lifecycle state for long-lived tasks (§7.2).
    #[must_use]
    pub fn lifecycle_watch(&self) -> tokio::sync::watch::Receiver<LifecycleState> {
        self.runtime.lifecycle_watch()
    }

    /// The current pause causes (§5.3). Meaningful chiefly inside `on_pause`.
    #[must_use]
    pub fn pause_causes(&self) -> PauseCauses {
        self.pause_causes
    }

    /// Set the target frame rate (§5.2).
    pub fn set_fps(&mut self, fps: f32) {
        self.fps = fps;
    }

    /// The parameter store (for tasks that read/write parameters).
    #[must_use]
    pub fn params(&self) -> &Arc<ParamStore<P>> {
        &self.store
    }

    /// Opt in to audio capture + analysis (cubekit-spec §8.3). Headless-safe:
    /// with no input device this still succeeds, and `frame.audio()` serves a
    /// silent snapshot of the right shape.
    #[cfg(feature = "audio")]
    pub fn audio_capture(&mut self, cfg: crate::audio::AudioAnalysis) -> anyhow::Result<()> {
        self.audio = Some(crate::audio::AudioCapture::start(cfg));
        Ok(())
    }
}

/// Rolling video-latency statistics (cubekit-spec §5.3). Placeholder values in
/// Phase 9; populated per-backend later.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoLatency {
    /// Rolling mean present→displayed latency.
    pub mean: Duration,
    /// Rolling-window maximum.
    pub max: Duration,
}

/// The per-frame drawing and timing context (cubekit-spec §5–§6.1). Lives only
/// for the duration of one `App::frame` call.
#[allow(
    clippy::struct_field_names,
    reason = "`frame_index` mirrors the §5.2 accessor name, not the struct name"
)]
pub struct Frame<'a, P: Params> {
    strip: &'a mut Strip,
    params: Arc<P>,
    players: &'a Players,
    toasts: &'a mut ToastQueue,
    dt: Duration,
    dt_raw: Duration,
    elapsed: Duration,
    frame_index: u64,
    imu: crate::imu::ImuView<'a>,
    /// The live backend, exposed for the compositor overlay + transition surface
    /// (SDS v7 §5.13, §6.1 — remediation R5.3). Only the overlay/transition verbs
    /// are re-exposed on `Frame`; the loop owns present/pacing.
    overlay: &'a mut dyn Backend,
    #[cfg(feature = "audio")]
    audio: Option<Arc<crate::audio::AudioSnapshot>>,
}

impl<P: Params> Frame<'_, P> {
    /// The current parameter snapshot.
    #[must_use]
    pub fn params(&self) -> &P {
        &self.params
    }

    /// The whole 384×64 drawing surface.
    pub fn strip(&mut self) -> &mut Strip {
        self.strip
    }

    /// A correctly-oriented 64×64 view of one face (§6.1).
    pub fn face(&mut self, face: Face) -> FaceView<'_> {
        self.strip.face(face)
    }

    /// The raw strip pixel buffer for bulk effects (§6.1).
    pub fn pixels_mut(&mut self) -> &mut [Rgb565] {
        self.strip.pixels_mut()
    }

    /// Player 0's joystick state for this frame (cube-gamepad §"SDK changes":
    /// `ctx.joystick(0)`). Most apps use this single-player accessor.
    #[must_use]
    pub fn input(&self) -> &Joystick {
        self.players.joystick(0)
    }

    /// Player `player`'s joystick state for this frame (cube-gamepad
    /// §"Multiplayer"). An out-of-range player defaults to player `0`.
    #[must_use]
    pub fn joystick(&self, player: u8) -> &Joystick {
        self.players.joystick(player)
    }

    /// Wall time since the previous frame, clamped (§5.2).
    #[must_use]
    pub fn dt(&self) -> Duration {
        self.dt
    }

    /// The unclamped inter-frame delta (§5.2).
    #[must_use]
    pub fn dt_raw(&self) -> Duration {
        self.dt_raw
    }

    /// Time since `init`.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }

    /// The frame counter since `init` (starts at 0).
    #[must_use]
    pub fn frame_index(&self) -> u64 {
        self.frame_index
    }

    /// Set the single nearest surface pixel to `color` (§6.3).
    pub fn set_pixel_3d(&mut self, p: Vec3, color: Rgb565) {
        space::set_pixel_3d(self.strip, p, color);
    }

    /// Anti-aliased, energy-preserving additive splat at world point `p` (§6.3).
    pub fn splat_3d(&mut self, p: Vec3, color: Rgb565, radius: f32) {
        space::splat_3d(self.strip, p, color, radius);
    }

    /// Draw a 3D line between two world points on the surface (§6.3).
    pub fn line_3d(&mut self, a: Vec3, b: Vec3, color: Rgb565) {
        space::line_3d(self.strip, a, b, color);
    }

    /// Enqueue a toast (§6.5). It is composited after `frame` returns.
    pub fn toast(&mut self, toast: Toast) {
        self.toasts.push(toast);
    }

    /// Rolling present→displayed latency statistics (§5.3). Placeholder in
    /// Phase 9 (a backend concern; TODO).
    #[must_use]
    pub fn video_latency(&self) -> VideoLatency {
        VideoLatency::default()
    }

    /// Fraction of the frame budget used, rolling mean (§5.3). Placeholder in
    /// Phase 9 (a backend concern; TODO).
    #[must_use]
    pub fn load(&self) -> f32 {
        0.0
    }

    /// The IMU view for this frame (cubekit-spec §8.2). Total even with no
    /// device: a static fallback reports `available() == false` with a unit
    /// downward gravity (see [`crate::imu::ImuView`]).
    #[must_use]
    pub fn imu(&self) -> crate::imu::ImuView<'_> {
        self.imu
    }

    /// The latest audio analysis snapshot for this frame (cubekit-spec §8.3).
    /// Total even with no active capture (see [`crate::audio::AudioView`]).
    #[cfg(feature = "audio")]
    #[must_use]
    pub fn audio(&self) -> crate::audio::AudioView<'_> {
        crate::audio::AudioView::new(self.audio.as_deref())
    }

    // ── Compositor overlay + transition surface (SDS v7 §5.13, §5.7.1, §6.1) ──
    //
    // Feature-symmetric with libcube's overlay API. Only the local control-plane
    // backend implements these; the others return [`OverlayError::NotSupported`].
    // Dismissal is delivered separately via [`App::on_overlay_dismissed`].

    /// Acquire a client overlay layer over this app's own base
    /// (`overlay.acquire`). See [`crate::backend::Backend::acquire_overlay`].
    ///
    /// # Errors
    /// [`OverlayError`] on a permission/budget/transport failure.
    pub fn acquire_overlay(
        &mut self,
        input: crate::OverlayInputMode,
        z: Option<i32>,
    ) -> Result<u32, OverlayError> {
        self.overlay.acquire_overlay(input, z)
    }

    /// Present an `ARGB8888` frame (`0xAARRGGBB` per pixel) into an overlay
    /// `layer`. See [`crate::backend::Backend::present_overlay`].
    ///
    /// # Errors
    /// [`OverlayError`] for an invalid/dismissed layer or a transport failure.
    pub fn present_overlay(&mut self, layer: u32, pixels: &[u32]) -> Result<(), OverlayError> {
        self.overlay.present_overlay(layer, pixels)
    }

    /// Release an overlay layer (`overlay.release`). See
    /// [`crate::backend::Backend::release_overlay`].
    ///
    /// # Errors
    /// [`OverlayError`] on a daemon or transport failure.
    pub fn release_overlay(&mut self, layer: u32) -> Result<(), OverlayError> {
        self.overlay.release_overlay(layer)
    }

    /// Request a focus change to `app` with an optional transition hint
    /// (`launch`). See [`crate::backend::Backend::launch_app`].
    ///
    /// # Errors
    /// [`OverlayError`] on a daemon or transport failure.
    pub fn launch_app(
        &mut self,
        app: &str,
        transition: Option<crate::TransitionSpec>,
    ) -> Result<(), OverlayError> {
        self.overlay.launch_app(app, transition)
    }

    /// Request a focus change to a running `app` with an optional transition hint
    /// (`focus`). See [`crate::backend::Backend::focus_app`].
    ///
    /// # Errors
    /// [`OverlayError`] on a daemon or transport failure.
    pub fn focus_app(
        &mut self,
        app: &str,
        transition: Option<crate::TransitionSpec>,
    ) -> Result<(), OverlayError> {
        self.overlay.focus_app(app, transition)
    }
}

/// Apply parameter changes cubed pushed for this app (the local backend's
/// `get-all` seed and the live `param.changed` / `params.changed` fan-out) to
/// the app's [`ParamStore`], publishing a new snapshot per accepted write.
///
/// The store re-validates and clamps every write (SDS §5.4), so a value cubed
/// accepted but this build's schema rejects — an unknown key after a schema
/// bump, a type/enum mismatch — is dropped with a warning rather than
/// propagated: one stale key must not wedge the whole update.
fn apply_param_changes<P: Params>(
    store: &ParamStore<P>,
    changes: Vec<(String, cube_proto::ParamValue)>,
) {
    for (key, value) in changes {
        if let Err(e) = store.set(&key, value) {
            tracing::warn!(key = %key, error = %e, "dropping parameter change cubed pushed");
        }
    }
}

/// The frame period for a target `fps` (clamped to a sane minimum so a zero or
/// negative fps cannot produce a zero / infinite period).
fn frame_period(fps: f32) -> Duration {
    let fps = if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        30.0
    };
    Duration::from_secs_f32(1.0 / fps)
}

/// Run an [`App`] against a concrete [`Backend`] — the backend-agnostic main
/// loop (cubekit-spec §3.2, §5.1).
///
/// The loop: wait for the backend's pacing, drain backend lifecycle events into
/// the [`RunState`] machine and fire the resulting hooks, feed input into the
/// [`Joystick`], then (while running and a frame is due) render a [`Frame`],
/// composite toasts, and present. It terminates when the run state reaches
/// `stopped`, tears the runtime down within a bounded budget, and returns.
pub fn run_with_backend<A: App, B: Backend>(info: AppInfo, backend: B) -> anyhow::Result<()> {
    // The default bring-up seed is `A::Params::default()`; the seeded entry owns
    // the loop so the two share one code path (cubekit#10).
    run_with_backend_seeded::<A, B>(info, backend, A::Params::default())
}

/// Like [`run_with_backend`], but seed the [`ParamStore`] from a caller-provided
/// `initial` value instead of `A::Params::default()` (cubekit#10).
///
/// [`run_with_backend`] delegates here with `A::Params::default()`. The point of
/// the seeded entry is a runtime-declared parameter set: a binding builds a
/// [`crate::params::DynParams`] with a real schema and passes it as `initial`,
/// because `Default for DynParams` is empty and useless. Persisted config still
/// overlays the seed exactly as in the default flow — the seed is the base, and
/// any key present in the on-disk `config.toml` overrides it, while keys the file
/// omits keep their seeded value.
pub fn run_with_backend_seeded<A: App, B: Backend>(
    info: AppInfo,
    mut backend: B,
    initial: A::Params,
) -> anyhow::Result<()> {
    // Phase 2–3 (startup): parameter bring-up from the caller-provided seed ⊕
    // persisted config. `load_params_onto` overlays `config.toml` per key onto the
    // seed (the seed is the base; the file overrides keys it names, and keys it
    // omits keep their seeded value), so a `DynParams` seed keeps its live schema.
    let config_path = persistence::xdg_config_path(info.name);
    let initial = persistence::load_params_onto::<A::Params>(&config_path, initial);
    let store = Arc::new(ParamStore::new(initial));

    let runtime = Runtime::new()?;

    // Phase 12 / K1 (§4.3, §10): in fallback mode there is no `cubed`, so the
    // SDK itself hosts the admin socket against this app's `ParamStore`. Start
    // it before the runtime moves into `Ctx` (its `&Runtime` borrow ends here);
    // `_admin` is held for the whole loop and dropped (removing the socket
    // file) only after the loop ends.
    let _admin = if backend.wants_admin_socket() {
        crate::adminsock::AdminServer::start(
            &runtime,
            info.name.to_string(),
            crate::adminsock::socket_path(info.name),
            Arc::clone(&store),
            persistence::xdg_presets_dir(info.name),
        )
        .ok()
    } else {
        None
    };

    let mut ctx = Ctx {
        runtime,
        store: Arc::clone(&store),
        pause_causes: PauseCauses::default(),
        fps: info.fps,
        #[cfg(feature = "audio")]
        audio: None,
    };

    // Apply cubed's startup parameter seed (the local backend's `get-all`,
    // delivered through the same channel as live changes) before `init`, so the
    // app observes cubed's authoritative values from its very first frame rather
    // than the schema/persisted defaults. A no-op on backends that push nothing.
    apply_param_changes(&store, backend.poll_param_changes());

    // Phase 5: App::init.
    let mut app = A::init(&mut ctx)?;

    // Phase 6: the frame loop.
    let mut state = RunState::new();
    let mut players = Players::new(0.15);
    let mut toasts = ToastQueue::new();
    let mut strip = Strip::new();
    // IMU is core (not opt-in, not feature-gated): detect once, poll per frame.
    let mut imu_source = crate::imu::ImuSource::detect();
    let mut frame_index: u64 = 0;
    let start = Instant::now();
    let mut last_frame = start;

    loop {
        // a. Pacing: running gives the fps tick; paused parks until a wake-up.
        backend.wait_next(ctx.fps, state.running());

        // b. Drain lifecycle events → run-state edges → hooks.
        for ev in backend.poll_events() {
            // Overlay dismissal carries no run-state edge; deliver it straight to
            // the app so it stops presenting into the dismissed layer (R5.3).
            if let crate::run::Event::OverlayDismissed { layer, reason } = ev {
                app.on_overlay_dismissed(&mut ctx, layer, reason);
            }
            for action in state.apply(ev) {
                match action {
                    Action::Pause(causes) => app.on_pause(&mut ctx, causes),
                    // Snapshot application on resume is a backend concern; no-op
                    // in Phase 9.
                    Action::Resume { .. } => app.on_resume(&mut ctx),
                    Action::Stop => app.on_stop(&mut ctx),
                }
            }
        }
        ctx.pause_causes = state.pause_causes();
        ctx.runtime.set_lifecycle(state.lifecycle());

        // c. Input: fold this iteration's raw events into the per-player
        // joysticks, routed by the originating player slot (cube-gamepad
        // §"Multiplayer").
        players.begin_frame();
        for msg in backend.poll_input_ordered() {
            match msg {
                crate::input::InputMsg::Event(player, raw) => players.route(player, raw),
                crate::input::InputMsg::Snapshot(player, snapshot) => {
                    players.apply_snapshot(player, &snapshot);
                }
            }
        }

        // d. Apply any parameter changes cubed pushed since the last iteration
        // (live `cubectl set` / companion / MIDI / preset.load), then read the
        // latest snapshot for this frame. Draining before the snapshot means a
        // change delivered this iteration is visible to this frame.
        apply_param_changes(&store, backend.poll_param_changes());
        let snapshot = store.snapshot();

        // e. Terminate once stop is final.
        if state.stopped() {
            break;
        }

        // f. Produce a frame only while running and due.
        if should_produce_frame(state.running(), true) {
            let now = Instant::now();
            let dt_raw = now.duration_since(last_frame);
            let dt = clamp_dt(dt_raw, frame_period(ctx.fps));
            let elapsed = now.duration_since(start);

            // Advance the IMU estimator with this frame's delta before the view
            // is built (no-op on the dev host, where there is no IIO device).
            imu_source.poll(dt.as_secs_f32());

            {
                let mut frame = Frame {
                    strip: &mut strip,
                    params: Arc::new(snapshot.params.clone()),
                    players: &players,
                    toasts: &mut toasts,
                    dt,
                    dt_raw,
                    elapsed,
                    frame_index,
                    imu: crate::imu::ImuView::new(imu_source.state()),
                    overlay: &mut backend,
                    #[cfg(feature = "audio")]
                    audio: ctx.audio.as_ref().map(crate::audio::AudioCapture::latest),
                };
                app.frame(&mut frame);
            }

            // Composite the toast queue over the rendered frame (§6.5). The
            // overlay rendering itself is left to a later phase; advancing the
            // queue here keeps the timing contract.
            let _ = toasts.update(elapsed);

            backend.present(&strip);
            frame_index += 1;
            last_frame = now;
        }
    }

    // Phase shutdown: best-effort persistence flush, then bounded teardown.
    let _ = persistence::save_params(&config_path, &store.snapshot().params);
    ctx.runtime.shutdown_timeout(Duration::from_millis(300));

    Ok(())
}

/// The public entry point used by `#[cubekit::main]`: pick the backend from the
/// environment (cubekit-spec §4) and run the app. A backend the table selects but
/// that isn't compiled in is a startup error naming the feature.
pub fn run_app<A: App>(info: AppInfo) -> anyhow::Result<()> {
    use crate::backend::{BackendKind, select_backend};

    let backend_env = std::env::var("CUBE_BACKEND").ok();
    let host = std::env::var("CUBE_HOST").ok();
    let frame_host = std::env::var("CUBE_FRAME_HOST").ok();
    let ctl_exists = std::path::Path::new("/run/cube/ctl").exists();

    let kind = select_backend(
        backend_env.as_deref(),
        host.as_deref(),
        frame_host.as_deref(),
        ctl_exists,
    )?;

    match kind {
        BackendKind::Fallback => {
            #[cfg(feature = "fallback")]
            {
                let backend = crate::backend::fallback::FallbackBackend::new(info.display_name)?;
                run_with_backend::<A, _>(info, backend)
            }
            #[cfg(not(feature = "fallback"))]
            {
                let _ = info;
                anyhow::bail!(
                    "the 'fallback' backend was selected but is not compiled in \
                     (enable the 'fallback' feature)"
                )
            }
        }
        BackendKind::Local => {
            #[cfg(all(feature = "local", target_os = "linux"))]
            {
                let backend = crate::backend::local::LocalBackend::new(info.name)?;
                run_with_backend::<A, _>(info, backend)
            }
            #[cfg(all(not(feature = "local"), target_os = "linux"))]
            {
                let _ = info;
                anyhow::bail!(
                    "the 'local' backend was selected but is not compiled in \
                     (enable the 'local' feature)"
                )
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = info;
                anyhow::bail!(
                    "the 'local' backend is only available on Linux (on the cube); \
                     use the 'remote' or 'fallback' backend on this platform"
                )
            }
        }
        BackendKind::Remote => {
            #[cfg(feature = "remote")]
            {
                let backend = crate::backend::remote::RemoteBackend::new(info.name)?;
                run_with_backend::<A, _>(info, backend)
            }
            #[cfg(not(feature = "remote"))]
            {
                let _ = info;
                anyhow::bail!(
                    "the 'remote' backend was selected but is not compiled in \
                     (enable the 'remote' feature)"
                )
            }
        }
    }
}
