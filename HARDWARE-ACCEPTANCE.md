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

## K4 — Lifecycle with two resident apps: VALIDATED (dev path) ✅ — supervised path blocked by a cubed bug ⚠️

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

The remaining criteria — `on_pause(focus_lost)` / `on_resume(focus_gained)` /
`on_stop` firing under a **supervised** focus switch — could not be exercised
because **supervised app launch is currently broken in this cubed build for every
app**, not just cubekit:

```
# cubectl launch picture     (C++ libcube app)
libcube: uncaught exception in render loop:
  register rejected: EBADREQ register for "picture" in state Focused (expected Starting)

# cubectl launch <cubekit app>   (identical)
cubed rejected register with EBADREQ (... in state Focused (expected Starting))
```

cubed's supervisor moves a freshly-launched session to `Focused` **before** the
app registers, but `App_supervisor::register` (supervised path) requires the
session to be `Starting` and rejects anything else — so the app's own
registration is refused and the unit fails. This is a **cubed-side
launch→focus→register ordering regression** in `core/cubed/src/app_supervisor`,
independent of the SDK, and it blocks `cubectl launch` for *all* apps. Filed for
the core repo; the supervised K4 lifecycle step is gated on that fix. The cubekit
side of those hooks is covered by `tests/run.rs` and `tests/local_backend.rs`.

### cubekit hardening from this milestone

`local.rs` now **retries `register` on a transient EBADREQ** (cubed's own handler
documents an EBADREQ while it waits for the supervised unit's systemd MainPID to
publish — a real race a fast Rust app can lose). 10 × 50 ms; covered by
`supervised_register_retries_past_ebadreq`. (This does not paper over the cubed
ordering bug above — that needs the core fix.)
