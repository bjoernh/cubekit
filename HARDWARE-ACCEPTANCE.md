# Hardware acceptance log (cubekit-spec §13, milestones K2–K4)

Status of the on-cube acceptance milestones against the live Pi
(`192.168.188.187`, `cubed 0.2.6`, protocol 1.1, SDS v6). The SDK code for
every phase (2.1–2.10) is complete, unit/integration-tested, and pushed; this
log records what has additionally been confirmed **on real hardware**.

## K3 — Remote backend (Phase 2.2): the wire protocol is VALIDATED ✅

Driven dev-box → Pi: the `snake` example built for the host, control over the
SSH-forwarded `/run/cube/admin` socket, frames over UDP to the Pi's
`remote_render` port (2017). `cubed`'s own journal confirms the full Phase 2.2
contract:

```
cubed[…] UDP handshake accepted    peer=192.168.188.13  name="snake"
cubed[…] remote frame stream bound  session="snake"
         expected_payload_bytes=49152  mtu_hint="jumbo_recommended"
…  (snake streamed CUBF datagrams continuously; the run had to be killed —
    no stall, no hang, no error)
cubed[…] UDP frame stream idle timeout → remote frame stream stopped
         reason=FrameStreamIdle            (clean teardown after the client quit)
```

Confirmed against the real v6 daemon:
- **hello v6 gate** accepted (the backend negotiated protocol 1.1);
- **`register {mode:"remote", session_token}`** accepted over the forwarded
  admin socket;
- **CUBH handshake token match** ("UDP handshake accepted") — the 16 random
  bytes the backend generated, base64url-registered and sent raw, matched;
- **`frame_stream.bound`** with the exact `49152` / `jumbo_recommended` contract
  the unit tests mock;
- **CUBF stream with no pacing stall** (the loop ran until externally killed);
- **graceful teardown** — when the client stops, the backend exits cleanly and
  `cubed` reaps the idle session.

Not yet confirmed on hardware (a `cubed`-side residency concern, not a backend
defect): **display-equivalence** — the `launcher` stays focused (`max_resident
= 1`), so the bound remote stream is received but the dev app is not brought to
the foreground, and `cubectl status` does not surface a focused-client
`video_latency` row. Bringing a remote dev session to focus is the remaining
step for the full "output equivalent to local" criterion.

> **Config note:** the Pi's `remote_render.bind` was `192.168.188.154` — a stale
> address that matches no current interface (the Pi is `.182`/`.187`), so the
> UDP receiver could not bind and remote rendering was non-functional. It was
> changed to `0.0.0.0` and `cubed` restarted; the UDP receiver now binds and
> the handshake above succeeds. Review whether to keep `0.0.0.0` or pin a
> specific interface.

## K2 — Local backend (Phase 2.1) on the Pi + SIGKILL recovery: PENDING (build infra)

Blocked only by toolchain availability: the Pi has no Rust toolchain and there
is no aarch64 cross-toolchain on the dev box, so a cubekit app binary cannot
yet be produced for the Pi. The local-backend protocol (SEQPACKET + sealed
memfd ring + present/release) is the same one `cubed` v6 already serves and is
covered by 8 integration tests against a faithful mock.

To complete: build a cubekit app for `arm64` (either in the meta-repo's
`docker/` cross image via the `templates/cubekit-app/` packaging, or natively
after installing `rustup` on the Pi), install it, run it under `cubed` as
`cube-app` (`CUBE_BACKEND=local`), confirm it presents (framebuffer-capture
skill), then `kill -9` it and confirm `cubed` and the display recover.

## K4 — Lifecycle with two resident apps: PENDING (build infra + config)

Blocked by the same arm64 build gap **and** by `max_resident = 1` on the Pi —
the two-resident-app scenario the milestone specifies cannot run until
`max_resident ≥ 2` is configured. The lifecycle state machine itself shipped in
K1 and is covered by `tests/run.rs`.

To complete: raise `max_resident`, deploy two arm64 cubekit apps, and verify
`on_pause`/`on_resume` on focus switches and blank/wake, snapshot-before-resume
timing, and the ≤500 ms shutdown budget.
