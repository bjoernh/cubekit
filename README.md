# cubekit

cubekit is the Rust-native app SDK for **LED Cube 2.0**. It gives apps a
batteries-included runtime on top of `cubed`'s v6 control protocol: an
`App` trait with a two-axis lifecycle (focus/pause), 2D and 3D rendering on
top of `embedded-graphics`, an embedded tokio runtime sized for a single
app, joystick/IMU/audio input, a `derive(Params)`-based parameter and preset
system with `cubectl`-driven persistence, and three execution backends
(local on-cube, remote-over-LAN, and a fallback desktop window for
development without a Pi). cubekit targets **cubed v6 only** — its `hello`
handshake rejects any other protocol version.

## Quick start

```sh
cargo new my-cube-app && cd my-cube-app
cargo add cubekit anyhow embedded-graphics@0.8
```

Or start from the ready-made packaging template in
[`templates/cubekit-app`](templates/cubekit-app) (a minimal `App`, a parameter, and
the Debian packaging that ships it to a cube). On a laptop with no cube attached the
fallback backend opens a desktop window, so `cargo run` is all you need to develop.

## Running on a cube

The cube runs the LED Cube system packages from the apt repository at
<https://apt.64b.de> (`cubed`, `cubectl`, the launcher and the panel driver). To install an
app you built as a `.deb`:

```sh
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://apt.64b.de/matrixserver.gpg | sudo gpg --dearmor -o /etc/apt/keyrings/apt-64b.gpg
echo "deb [signed-by=/etc/apt/keyrings/apt-64b.gpg] https://apt.64b.de stable main" \
  | sudo tee /etc/apt/sources.list.d/led-cube.list
sudo apt update
sudo apt install ./my-cube-app_1.0.0_arm64.deb
sudo systemctl kill -s HUP cubed     # rescan for newly installed apps
```

## Dependency model

cubekit is a **source dependency**: there is no `libcubekit.deb` and no shared-object ABI —
each app statically links its own copy. Depend on it from crates.io:

```toml
[dependencies]
cubekit = "0.5"
```

cubekit builds on three small crates that define the cube's wire protocol and file formats —
[`cube-proto`](https://crates.io/crates/cube-proto),
[`cube-config`](https://crates.io/crates/cube-config) and
[`cube-presets`](https://crates.io/crates/cube-presets) — maintained in the
[cube-proto](https://github.com/bjoernh/cube-proto) repository. They come in
automatically.

To hack on those crates together with cubekit, override them with a temporary
(uncommitted) patch:

```toml
# .cargo/config.toml (or a temporary edit of Cargo.toml):
[patch.crates-io]
cube-proto   = { path = "../cube-proto/crates/cube-proto" }
cube-config  = { path = "../cube-proto/crates/cube-config" }
cube-presets = { path = "../cube-proto/crates/cube-presets" }
```

## Feature flags

All features are **on by default**. Apps that don't need a backend or
input/output capability can disable defaults and opt back in selectively.

| Feature    | Default | Enables |
|------------|:-------:|---------|
| `local`    | on | The local execution backend (production: on-cube, supervised by `cubed` over a seqpacket socket). **Linux only** — on macOS/Windows the feature compiles to nothing and selecting the backend reports an error. Pulls in `tokio-seqpacket` (Linux) and `nix`. |
| `remote`   | on | The remote execution backend (dev: another machine on the LAN, talking to `cubed` over the admin socket + UDP frames). Pulls in `nix`. |
| `fallback` | on | The fallback desktop backend for development without `cubed`/DRM/a Pi: a `winit` window rendered via `softbuffer`, plus `gilrs` for joystick input and the fallback admin socket. |
| `audio`    | on | App-local audio capture and analysis via `cpal` and `rustfft` (FFT-based band/level helpers for visualizers). |

## Workspace layout

- `src/lib.rs` — the `cubekit` facade crate (this package).
- `cubekit-macros/` — proc-macro crate providing `derive(Params)`,
  `derive(ParamEnum)`, and `#[cubekit::main]` (implemented in later phases).

## Repository and license

The canonical repository is hosted on Forgejo (`git.64b.de`); the GitHub repository
<https://github.com/bjoernh/cubekit> mirrors `main` and tags. Licensed under the
[MIT License](LICENSE).
