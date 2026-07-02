# cubekit overlay + transition backend API — normative client contract (W3)

Status: NORMATIVE. Originally transcribed from `cube-proto` at core rev
`b2d9dc470c064ee8a6437130ab750fbcd67033a7`; **reconciled in remediation wave R5**
against core HEAD `78822f0` (the R4 proto additions) and the shipped
implementation. Changes folded in below (see the `R5` markers): the transition
vocabulary is now **six kinds** (not the two-kind draft), the backend errors are
a typed `OverlayError` taxonomy, the overlay/transition verbs live on the
`Backend` trait (and are surfaced to apps through `Frame`), dismissal is
delivered via `App::on_overlay_dismissed`, and the acquire argument order is
`(input, z)`. References: SDS v7 §5.13 (compositor / layers), §5.7.1 (input
targeting / modal grab), §6.1 (wire verbs & events).

This document specifies the cubekit (Rust) client side of the Cube 2.0
compositor overlay + transition surface. It MUST stay **feature-symmetric** with
the libcube C++ API in `components/sdk/include/cube/Overlay.h`: the same overlay
lifecycle (acquire over self → present ARGB8888 → release → observe dismissal),
the same modal-input semantics, and the same transition hint. The daemon
(`cubed`) side is complete; this is purely a client-API task.

## HARD RULE — inherit the wire types, do not redefine them

cubekit does NOT hand-roll wire structs. Every type below already exists in the
`cube_proto` crate (git dependency on core). The backend API MUST be built over
these inherited types. Defining SDK-private duplicates of any wire shape is a
contract violation. If something genuinely cannot be expressed over the
inherited types, `spec_flag` rather than diverge.

## 1. Inherited wire shapes (cube_proto — source of truth)

### 1.1 Requests (`cube_proto::request`)

`overlay.acquire` — acquire a client overlay layer over the caller's own base:

```rust
Request::OverlayAcquire {
    id: u64,
    z: Option<i32>,                  // stacking order among overlays; default 1
    input: Option<OverlayInputMode>, // default `none`
}
```

`overlay.release` — release a layer acquired above:

```rust
Request::OverlayRelease { id: u64, layer: u32 } // `layer` from the acquire result
```

`present` — gains an optional `layer` selector (additive; v6-compatible):

```rust
Request::Present {
    id: u64,
    seq: u64,
    buffer_id: u32,
    damage: Option<Damage>,
    layer: Option<u32>, // absent / 0 = the connection's BASE layer (v6 behaviour);
                        // an overlay layer id returned by overlay.acquire targets that overlay
}
```

`launch` / `focus` — gain an optional `transition` hint:

```rust
Request::Launch { id, app, transition: Option<TransitionSpec> }
Request::Focus  { id, app, transition: Option<TransitionSpec> }
```

Input mode (`cube_proto::request::OverlayInputMode`, serde `snake_case`):

```rust
enum OverlayInputMode { None, Modal } // "none" | "modal"
```

- `None`: purely visual. Controller input keeps flowing to the focused base app.
- `Modal`: pushes an input grab — non-reserved controller events route to the
  overlay owner while it is shown (§5.7.1). Reserved keys (Back / Home / Power)
  are NEVER delivered to the overlay; `cubed` keeps them.

Transition (`cube_proto::request::{TransitionKind, TransitionSpec}`):

```rust
// R5: six kinds (was Cut/Crossfade in the draft). serde snake_case tokens.
enum TransitionKind {
    Cut,              // "cut"
    Crossfade,        // "crossfade"
    Dissolve,         // "dissolve"
    DipToBlack,       // "dip_to_black"
    ParticleDissolve, // "particle_dissolve"
    Push,             // "push"
}

struct TransitionSpec {
    kind: TransitionKind,
    duration_ms: Option<u32>, // absent ⇒ cubed's configured default; 0 ≡ Cut;
                             // clamped to a sane range by cubed; omitted on wire when None
}
```

`cut` (or `duration_ms == 0`) is the hard-cut opt-out reproducing v6's abrupt
swap. All six kinds are implemented by `cubed` and MAY be emitted (R5.8); the
daemon advertises the set it supports in `hello`'s
`capabilities.transition_kinds` (D8) and leniently decodes an unknown token to
`cut`, so a newer client degrades rather than hard-failing a `launch`/`focus`.
The stale draft's "wipe/dissolve/push are reserved" note no longer applies.

### 1.2 Buffer format (`cube_proto::value::Format`)

```rust
enum Format { Rgb565 /* "RGB565" */, Argb8888 /* "ARGB8888" */ }
```

`Argb8888` is the overlay-layer format: 4 bytes/pixel with a real alpha byte for
`over` compositing. Overlay buffers registered with `buffer.register` MUST use
`Format::Argb8888`; the base layer keeps using `Rgb565` as today.

### 1.3 Acquire response

`overlay.acquire` returns `ok: true` with `result = {"layer": <u32>}`
(`ResponseBody::Result { result: Some(json) }`, an arbitrary JSON value). The
returned `layer` id is used on the subsequent `present { layer }` and on
`overlay.release { layer }`.

A client without overlay capability is rejected with `ok: false` and
`error.code == CubeError::EPERM` (`cube_proto::error`). The backend MUST surface
this as a distinct, recognizable error (symmetric with libcube's
`cube::OverlayNotPermittedError`), not a generic failure.

### 1.4 Dismissal event (`cube_proto::event`)

```rust
Event::OverlayDismissed { layer: u32, reason: OverlayDismissReason }

enum OverlayDismissReason { Released, FocusLost, Blanked } // serde snake_case
```

On `overlay.dismissed` for an owned `layer`, the owner MUST stop presenting into
that layer. cubekit's inherited enum has three named variants and no `Unknown`
(unlike libcube). **R5.5 resolution:** the SDK surfaces dismissal as
`run::Event::OverlayDismissed { layer, reason: Option<OverlayDismissReason> }`
(and `App::on_overlay_dismissed(layer, reason)`), where a **`reason == None`**
carries a dismissal whose wire token this build does not recognise — the strict
`WireEvent` decode is bypassed by a tolerant `overlay.dismissed` recovery
(`local.rs::tolerant_dismissed_layer`) so an unknown reason still tells the owner
to stop presenting, matching libcube's "stop presenting" parity in spirit.

### 1.5 Modal input — no new event type

Reading input while modal rides the EXISTING input path: `Event::InputEvent` /
`InputSnapshot` (and `poll_input`'s `(player, RawEvent)`). Overlays do not add an
input event type; `cubed` simply routes non-reserved events to the modal overlay
owner. The client consumes them through the same `Backend::poll_input` it already
uses.

## 2. Expected cubekit Rust backend API

Attaches to the `Backend` trait in `src/backend/mod.rs` (impl'd by `local.rs`
SEQPACKET and, where applicable, `remote.rs`). The API MUST be expressible over
the inherited `cube_proto` types and the existing request/response correlation
already present for `hello`/`register`/`buffer.register`.

Required capabilities (names indicative; keep symmetric with `Overlay.h`):

1. **Acquire an overlay over self.**
   `fn acquire_overlay(&mut self, input: OverlayInputMode, z: Option<i32>) -> Result<u32, OverlayError>`
   (R5: argument order is `(input, z)` — the draft's `(z, input)` was never the
   shipped order.)
   - Sends `Request::OverlayAcquire`, awaits the OK `result.layer`, returns it,
     and registers the layer's two ARGB8888 double-buffers up front (R5.2).
   - Maps `EPERM` to a distinct `OverlayError::NotPermitted` (≡
     `cube::OverlayNotPermittedError`) and `EBUSY` to `OverlayError::Busy`.

2. **Present an ARGB8888 buffer to the overlay layer.**
   Either extend present to carry an explicit target layer, or add an
   overlay-specific present entry point, such that the `present` request is
   emitted with `layer: Some(layer)` and an `Argb8888`-formatted, alpha-correct
   buffer. Base-layer present (the existing `present(&mut self, strip)`) is
   unchanged and keeps `layer: None`/base.

3. **Release the overlay.**
   `fn release_overlay(&mut self, layer: u32) -> Result<(), OverlayError>`
   sends `Request::OverlayRelease { layer }`.

4. **Observe dismissal.**
   Surface `Event::OverlayDismissed { layer, reason }` through the existing
   lifecycle drain (`poll_events`), so the app can stop presenting into a
   dismissed layer. Reasons: `Released | FocusLost | Blanked`.

5. **Read input while modal.**
   No new API. A `Modal` overlay receives non-reserved controller input via the
   existing `poll_input` `(player, RawEvent)` stream. Reserved keys are never
   delivered.

6. **Transition hint on focus/launch.**
   Where the backend issues `launch`/`focus` (control-plane), allow attaching an
   optional `TransitionSpec` so the focus change it causes carries the hint.
   Absent ⇒ `cubed`'s configured default; `Cut`/`duration_ms == 0` reproduces the
   v6 hard cut.

### Error type

`OverlayError` (R5.6 — the shipped taxonomy, at `cubekit::OverlayError`):
- `NotPermitted` — `EPERM`, the connection lacks overlay capability (symmetric
  with libcube `OverlayNotPermittedError`);
- `Busy` — `EBUSY`, the overlay budget is exhausted (D2);
- `InvalidLayer(u32)` — the layer is not a live overlay this connection owns
  (`ENOENT`, or a local unknown-layer guard);
- `Dismissed(u32)` — the daemon dismissed the layer; `present_overlay` after
  dismissal returns this rather than silently sending (R5.7);
- `NotSupported` — the backend has no overlay surface (fallback / remote);
- `Transport(String)` — connection closed, request timed out (R5.7 bounds every
  correlated request), or a malformed/late response.

`present_overlay` returns `Result<(), OverlayError>` (not fire-and-forget): a
present into an invalid or dismissed layer is an error, not a silent drop.

## 3. Feature-symmetry checklist vs libcube `include/cube/Overlay.h`

| libcube (C++)                         | cubekit (Rust)                                  |
|---------------------------------------|-------------------------------------------------|
| `OverlayInputMode { None, Modal }`    | `cube_proto::request::OverlayInputMode`         |
| `OverlayDismissReason {Released,FocusLost,Blanked,Unknown}` | `cube_proto::event::OverlayDismissReason` (no `Unknown`); cubekit surfaces `Option<…>`, `None` ≡ libcube's `Unknown` (R5.5) |
| `TransitionKind {Cut,Crossfade,Dissolve,DipToBlack,ParticleDissolve,Push}` | `cube_proto::request::TransitionKind` (six kinds, R5.8) |
| `TransitionSpec { kind, durationMs }` | `cube_proto::request::TransitionSpec`           |
| `OverlayNotPermittedError` (`EPERM`)  | `OverlayError::NotPermitted` (`CubeError::EPERM`)|
| acquire → present ARGB8888 → release  | `acquire_overlay` → present `layer` → `release_overlay` |
| observe `overlay.dismissed`           | `Event::OverlayDismissed` via `poll_events` + `App::on_overlay_dismissed` (R5.3) |
| modal input on existing input path    | modal input via existing `poll_input`           |

## 4. Test target

`tests/overlay_backend.rs`, using the in-repo mock-cubed pattern from
`tests/local_backend.rs`. Cover: acquire returns the layer id; present targets
that layer with `Argb8888`; release; `EPERM` → `NotPermitted`; `overlay.dismissed`
drained via `poll_events`; modal input delivered through `poll_input` (reserved
keys withheld); and `launch`/`focus` carrying a `TransitionSpec` on the wire.

Build/test: `cargo build --all-targets --locked`, `cargo test --locked`,
`cargo clippy` (edition 2024, rust 1.93).
