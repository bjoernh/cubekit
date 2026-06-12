# Spec coverage

Audit trail mapping `cubekit-spec-v1.md` normative sections to the tests that
exercise them. Each implementation phase appends/updates the rows for the
sections it covers, filling in `Test(s)` and flipping `Status` from `TODO` to
`DONE` (or `PARTIAL`/`DEFERRED` with a note) as coverage lands. This table
should always reflect the current state of the workspace's test suite.

| Spec § | Topic | Test(s) | Status |
|---|---|---|---|
| §3.1 | App trait + AppInfo + cubekit::main | `tests/loop_drive.rs` (App drives loop); `tests/ui/main_non_const_info` (macro requires const info); emit before run_app | DONE |
| §3.2 | Lifecycle mapping and guarantees | `tests/run.rs` (priming F1, focus/power pause-resume edges, both-causes->one pause F2, power-only-wake no snapshot F5, pause-before-stop, alternation proptest) | DONE |
| §3.3 | Startup phases | `tests/loop_drive.rs` (param bring-up -> init -> priming loop order) | DONE |
| §3.4 | Error model | | TODO |
| §3.5 | Protocol compatibility: v6 only | `tests/local_backend.rs` + `tests/remote_backend.rs` (pre-v6 daemon rejected with a v6/1.1 error at hello) | DONE |
| §4.1 | Local backend (production, on-cube, supervised) | `tests/local_backend.rs` (mock-cubed SEQPACKET: hello/version-gate, register EBADREQ hint, 3 sealed memfds, present, buffer.release recycle, ring-exhaustion blocks—never a 4th buffer, lifecycle+input mapping) | DONE |
| §4.2 | Remote backend (dev, LAN) | `tests/remote_backend.rs` (mock JSON-Lines admin + UDP sink: register/CUBH token match, monotonic CUBF seq, ack-gated pacing, dropped-storm no-stall, ack-loss re-sync, video_latency, client.stats cadence, InputRouter handover) | DONE |
| §4.3 | Fallback backend (dev, no cubed/DRM/Pi) | `src/backend/fallback.rs` (winit+softbuffer, F1/F2/F3, map_key); window smoke = Phase 12/xvfb. Selection: `tests/backend_select.rs` | DONE |
| §5.1 | Anatomy of a loop iteration | `tests/loop_drive.rs` (always-drain, frame only when running, present, stop terminates) | DONE |
| §5.2 | Pacing | `tests/run.rs` (clamp_dt ceiling, should_produce_frame) | DONE |
| §5.3 | Latency and load accessors | | TODO |
| §6.1 | Surfaces and embedded-graphics | `tests/render.rs` (Strip/FaceView DrawTarget, clip, FaceView↔to_strip consistency) | DONE |
| §6.2 | Cube topology (the game layer) | `tests/topo.rs` (reversibility, totality, strip bijection, world roundtrip, axis orientation, rotation algebra, adjacency reciprocity) + inline unit tests in `src/topo.rs` | DONE |
| §6.3 | The 3D surface layer (the animation layer) | `tests/render3d.rs` (set_pixel_3d nearest, splat_weights energy=1 incl. edge-straddle across 2 faces, splat_3d energy-preserving deposit, line endpoints, Particles semi-implicit determinism) + `topo::project_to_surface` unit test | DONE |
| §6.4 | Color utilities | `tests/render.rs` (hsv primaries/wrap/clamp, lerp endpoints/clamp, Palette::sample) | DONE |
| §6.5 | Toasts (in-app notifications) | `tests/render.rs` (priority order, one-visible, expiry-from-first-display) | DONE |
| §7 | Async model (embedded tokio) | `tests/runtime.rs` (spawn/take-once, Task drop=abort, spawn_blocking, events in-order drain, Resource snapshot/age/error + from_stream latest-value-wins, paused_aware_interval, lifecycle watch, shutdown_timeout budget) | DONE |
| §8.1 | Joystick / controller | `tests/input.rs` (edge detection, deadzone, dpad fold, ordered events, snapshot resync, release_all, map_wire/map_key reserved-key drops) | DONE |
| §8.2 | IMU | `tests/imu.rs` (orientation-correction planes, up_face dominance + small-tilt stability, gravity/linear split, gyro passthrough, shake on recorded traces, fallback unavailable, frame.imu through loop) | DONE |
| §8.3 | Audio | `tests/audio.rs` (band-of-peak rises with freq, bands unit range, silence→no beats/~0 rms, periodic bursts→onsets, headless-safe capture, ctx.audio_capture+frame.audio through loop) | DONE |
| §9.1 | Parameters: the derive | `tests/params.rs` (Default-from-attributes, schema as cube_config::Schema, type→ParamType mapping, get/all, set clamp + type/readonly/unknown/enum validation), `tests/params_int_types.rs` (wide ints), `tests/ui/*` (compile-fail: unsupported type, missing default) | DONE |
| §9.2 | Parameters: runtime semantics | `tests/params.rs` (`ParamStore` arc-swap snapshot, seq monotonicity, atomic set/set_many/replace = preset.load atomicity) | DONE |
| §9.3 | Persistence | `tests/persistence.rs` (XDG paths, schema-default fallback, save/load roundtrip, flock mutual exclusion, paused-time debounce idle-flush + forced flush on stop) | DONE |
| §9.4 | Schema, manifest, and unit-drop-in emission | `tests/emit.rs` (round-trip via cube_config loaders, drop-in iff requires.network); emission delegates to `cube_config::{manifest_to_toml,schema_to_toml}` — deviation removed (agree by construction) | DONE |
| §10 | The fallback admin socket | `tests/adminsock.rs` (hello/describe/get/set roundtrip, error-code parity ETYPE/EREADONLY/ENOKEY, subscribe->param.changed, preset save/list/load/delete, EUNKNOWN) | DONE |
| §11 | Crate layout, dependencies, packaging | `templates/cubekit-app/` (debian/rules host-emit metadata + arm64 cross-build, SDS install layout); verified an external app depending only on `cubekit` compiles (macro paths routed through `__private`) and emits manifest/schema/drop-in | DONE |
| §13 examples | Example apps as templates | `examples/{sand,snake,ha_board}.rs` (+ `dashboard`): each builds, emits metadata, smoke-runs through the loop; `ha_board` manifest grants network and round-trips through `cube_config::load_manifest` | DONE |
| §13 K1 | Fallback loop acceptance | `tests/k1_accept.rs` (loop hosts admin socket; set over socket reaches frames; describe); `examples/dashboard.rs` builds + runs under xvfb (§14.1 winit/softbuffer viable, no SDL) | DONE |
| §13 K2 | Local on vkms/Pi acceptance | **hardware-validated**: cross-built `dashboard` ran on the Pi via the local backend (active_app, frames displayed); `kill -9` left cubed/display recoverable (`HARDWARE-ACCEPTANCE.md`) | VALIDATED | PENDING-HW |
| §13 K3 | Remote acceptance | `tests/remote_backend.rs` (no-stall) + **hardware-validated**: real cubed v6 accepted hello/register/CUBH and bound the stream (`HARDWARE-ACCEPTANCE.md`); display-focus equivalence pending (max_resident=1) | VALIDATED |
| §13 K4 | Lifecycle against cubed v6 acceptance | **hardware-validated (full)**: two resident apps; supervised `cubectl launch` → on_pause(focus_lost)/on_resume(focus_gained) → on_pause(blanked)/on_resume on blank/wake → on_stop on graceful stop, all in the journal via `lcprobe`; 65ms shutdown. Required a cubed fix (pre-focused supervised register, `core` `fdc9b58`) + a cubekit fix (catch SIGTERM so on_stop fires, `b381a1b`) (`HARDWARE-ACCEPTANCE.md`) | VALIDATED |
| §14 | Open questions | `OPEN_QUESTIONS.md` (14.1 winit + 14.5 file-watch resolved; 14.2 beat / 14.3 splat / 14.4 gamma recorded, freeze at K2/K3) | RECORDED |
