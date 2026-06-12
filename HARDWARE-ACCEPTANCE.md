# Hardware acceptance log (cubekit-spec §13, milestones K2–K4)

Acceptance of the on-cube milestones against the live Pi (`192.168.188.187`,
`cubed 0.2.6`, protocol 1.1, SDS v6). All SDK code phases (2.1–2.10) are
complete, tested, and pushed; this log records what was additionally confirmed
**on real hardware**, plus one cubed-side defect that hardware testing surfaced.

cubekit app binaries for the Pi were produced by **cross-compiling on the dev
box** (`aarch64-unknown-linux-gnu`, the meta-repo layout makes cubekit's
`../core` path deps resolve) and `scp`-ing them over.

## K3 — Remote backend (Phase 2.2): VALIDATED ✅

`snake` driven dev-box → Pi, control over the SSH-forwarded `/run/cube/admin`,
frames over UDP. cubed's journal confirmed the full Phase 2.2 path: hello v6
gate → `register {mode:"remote"}` → "UDP handshake accepted" (token matched) →
"remote frame stream bound" (49152 / jumbo) → CUBF stream with no stall → clean
`FrameStreamIdle` teardown on disconnect.

> Fixed the Pi's stale `remote_render.bind` (`192.168.188.154`, a non-local
> address → the UDP receiver couldn't bind) → `0.0.0.0`. **Left in place** (it
> repairs a real breakage); review whether to pin a specific interface.

## K2 — Local backend (Phase 2.1) + SIGKILL recovery: VALIDATED ✅

Cross-built the `dashboard` example (`--features local`), ran it on the Pi as
`cube-app` (`CUBE_BACKEND=local`, dev register). cubed accepted it as the
**active app** and displayed its frames (`frames_displayed` advancing) — the
SEQPACKET hello/register + sealed-memfd ring + present path works against real
cubed v6. Then `kill -9` of the app: cubed **survived**, released the dead app's
buffers, reverted to `active_app: null` / `launcher`, and kept displaying. System
fully recoverable (SDS P1 + SIGKILL criteria).

## K4 — Lifecycle with two resident apps: VALIDATED ✅ (dev + supervised paths)

Set `[apps] max_resident = 2` on the Pi (**left in place**). Confirmed on
hardware with cross-built cubekit apps:
- **Two cubekit apps resident at once** (`resident_apps = 2`).
- **`on_pause` fires on blank** with the correct cause —
  `PauseCauses { focus_lost: false, blanked: true }` — and **`on_resume` fires on
  wake**. (Driven by an instrumented `lifecycle_probe` example whose hooks log to
  the journal.)
- **Focus moves between resident apps** (`active_app` switches as a second app
  starts).
- **Shutdown budget**: signal → process exit in **65 ms** (≪ the 500 ms budget /
  `TimeoutStopSec=1`).

### Supervised lifecycle — validated end-to-end

The supervised path was previously blocked by a cubed launch→focus→register
ordering regression (see "cubed defect" below). With the cubed fix deployed and
an instrumented `lcprobe` (the `lifecycle_probe` example installed as a
supervised app: binary at `/usr/libexec/cube/apps/lcprobe`, manifest under
`/usr/share/cube/apps/lcprobe/`), a single `cubectl launch lcprobe` →
focus-switch → blank/wake → `cubectl stop` run produced the full hook sequence
in the journal:

```
PROBE init t=0
PROBE on_pause causes=PauseCauses { focus_lost: true,  blanked: false }   # focus switch away
PROBE on_resume                                                          # focus back
PROBE on_pause causes=PauseCauses { focus_lost: false, blanked: true  }   # blank
PROBE on_resume                                                          # wake
PROBE on_pause causes=PauseCauses { focus_lost: true,  blanked: false }   # pause-before-stop
PROBE on_stop
cube-app@lcprobe.service: Deactivated successfully.
```

So **all** K4 criteria — `on_pause(focus_lost)`, `on_resume(focus_gained)`,
`on_pause(blanked)`/`on_resume`, and `on_stop` under a graceful supervised stop —
now fire on real hardware.

### cubed defect found and fixed (core `feat/sds-v6`)

Supervised launch had been broken in the deployed cubed for **every** app, C++
libcube and cubekit alike:

```
# cubectl launch picture     (C++ libcube app)
  register rejected: EBADREQ register for "picture" in state Focused (expected Starting)
# cubectl launch <cubekit app>   (identical)
  cubed rejected register with EBADREQ (... in state Focused (expected Starting))
```

cubed's supervisor moves a freshly-launched session to `Focused` (the control
plane drives `FocusAction::Switch` on launch) **before** the app registers, but
`AppSupervisor::register` required the session to be `Starting` and rejected
anything else — so the app's own registration was refused and the unit failed.
**Fixed** in `core/cubed/src/app_supervisor/supervisor.rs`: the supervised
`register` now accepts a session in `Starting | Focused` (the PID check against
the unit's systemd `MainPID` is unchanged). Covered by
`cubed/tests/app_supervisor/pre_focused_register.rs`. A rebuilt arm64 `cubed`
carrying this fix was deployed to the Pi for this acceptance.

### cubekit hardening from this milestone

1. `local.rs` **retries `register` on a transient EBADREQ** (cubed's own handler
   documents an EBADREQ while it waits for the supervised unit's systemd MainPID
   to publish — a real race a fast Rust app can lose). 10 × 50 ms; covered by
   `supervised_register_retries_past_ebadreq`.
2. `local.rs` now **catches `SIGTERM`** in the io loop and synthesizes
   `Event::Sigterm` (cubekit-spec §3.2 "bare SIGTERM"). The supervised stop path
   (`cube-app@.service` `KillSignal=SIGTERM`) had only ever produced
   `Event::Sigterm` from control-socket EOF, which under systemd's kill never
   arrives before the default disposition terminates the process — so `on_stop`
   was being skipped on a graceful `cubectl stop`. With the handler, `on_stop`
   fires within the stop budget (see the journal above). The run-state reducer it
   feeds (pause-then-stop, terminal) is covered by `tests/run.rs`.
