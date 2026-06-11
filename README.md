# cubekit

cubekit is the Rust-native app SDK for **LED Cube 2.0**. It gives apps a
batteries-included runtime on top of `cubed`'s v6 control protocol: an
`App` trait with a two-axis lifecycle (focus/pause), 2D and 3D rendering on
top of `embedded-graphics`, an embedded tokio runtime sized for a single
app, joystick/IMU/audio input, a `derive(Params)`-based parameter and preset
system with `cubectl`-driven persistence, and three execution backends
(local on-cube, remote-over-LAN, and a fallback desktop window for
development without a Pi). cubekit targets **cubed v6 only** — its `hello`
handshake rejects any other protocol version. See
`docs/src/reference/cubekit-spec-v1.md` in the meta-repo for the full
normative specification.

## Dependency model

During the cubekit development effort (this repo, building inside the
`cube-system` meta-repo checkout) the SDK depends on the core crates via
**path dependencies**:

```toml
cube-proto    = { path = "../core/crates/cube-proto" }
cube-config   = { path = "../core/crates/cube-config" }
cube-presets  = { path = "../core/crates/cube-presets" }
```

This requires `components/core` to be checked out as a sibling directory
(it is, as a submodule of the meta-repo), and lets cubekit track core
changes during co-development without round-tripping through a published
crate.

For **release**, apps depend on cubekit itself via a git URL pinned to a
specific revision, per cubekit-spec §11.2 (cubekit is a *source* dependency
— there is no `libcubekit.deb`, no shared-object ABI; each app statically
links its own copy). At that point cubekit's own `Cargo.toml` switches its
core dependencies from path deps to git deps pinned to the core revision
recorded in this meta-repo's `manifest.toml`
(`95314b3954be1568738c4f54358b15fc315ab841` at time of writing), with a
`[patch]` section for local-path development. Example (illustrative only —
not active in this Cargo.toml):

```toml
# In an app's Cargo.toml:
# [dependencies]
# cubekit = { git = "https://git.64b.de/LEDCube/cubekit", rev = "<pinned-rev>" }
#
# In cubekit's own Cargo.toml (release form):
# [dependencies]
# cube-proto   = { git = "https://git.64b.de/LEDCube/cube", rev = "95314b3954be1568738c4f54358b15fc315ab841" }
# cube-config  = { git = "https://git.64b.de/LEDCube/cube", rev = "95314b3954be1568738c4f54358b15fc315ab841" }
# cube-presets = { git = "https://git.64b.de/LEDCube/cube", rev = "95314b3954be1568738c4f54358b15fc315ab841" }
#
# For local co-development against a working tree of `core`, override with:
# [patch."https://git.64b.de/LEDCube/cube"]
# cube-proto   = { path = "../core/crates/cube-proto" }
# cube-config  = { path = "../core/crates/cube-config" }
# cube-presets = { path = "../core/crates/cube-presets" }
```

## Known temporary deviation: manifest/schema emission

`cube-config`'s `Manifest`, `RequiresSection`, and `PowerSection` types
(`components/core/crates/cube-config/src/manifest.rs`) currently derive only
`Deserialize`, not `Serialize` — they were written purely as a config
*reader*. cubekit's manifest/unit-drop-in emission (Phase 11, spec §9.4)
needs to *write* TOML in this shape, so for now it uses a small local
serializer (its own mirror types / manual TOML construction) rather than
round-tripping through `cube-config`'s types directly.

This is a flagged follow-up: adding `#[derive(Serialize)]` to `Manifest`,
`RequiresSection`, and `PowerSection` upstream in `core` would let cubekit's
emission and `cube-config`'s parsing "agree by construction" (serialize with
`cube-config`'s own types, deserialize with the same types, guaranteed
round-trip). Tracked for a future core change; not blocking for cubekit.

## Feature flags

All features are **on by default**. Apps that don't need a backend or
input/output capability can disable defaults and opt back in selectively.

| Feature    | Default | Enables |
|------------|:-------:|---------|
| `local`    | on | The local execution backend (production: on-cube, supervised by `cubed` over a seqpacket socket). Pulls in `tokio-seqpacket` and `nix`. |
| `remote`   | on | The remote execution backend (dev: another machine on the LAN, talking to `cubed` over the admin socket + UDP frames). Pulls in `nix`. |
| `fallback` | on | The fallback desktop backend for development without `cubed`/DRM/a Pi: a `winit` window rendered via `softbuffer`, plus `gilrs` for joystick input and the fallback admin socket. |
| `audio`    | on | App-local audio capture and analysis via `cpal` and `rustfft` (FFT-based band/level helpers for visualizers). |

## Workspace layout

- `src/lib.rs` — the `cubekit` facade crate (this package).
- `cubekit-macros/` — proc-macro crate providing `derive(Params)`,
  `derive(ParamEnum)`, and `#[cubekit::main]` (implemented in later phases).
