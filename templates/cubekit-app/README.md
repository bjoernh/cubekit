# cubekit app template

A copy-me starting point for a Cube 2.0 application written in Rust on the
**cubekit** SDK, with Debian packaging that follows the cube-system conventions.

## What you get

```
cube-app-template/
├── Cargo.toml            # depends on cubekit + embedded-graphics
├── src/main.rs           # a minimal App with one param and #[cubekit::main]
├── debian/
│   ├── control           # arm64 package, build-deps cargo/rustc
│   ├── rules             # host-emit metadata + arm64 cross-build (the core)
│   ├── changelog, copyright, source/format
└── check-emit.sh         # local sanity check of the metadata emission
```

## Make it yours

1. Copy this directory into a new repo.
2. Rename in **four** places, keeping them identical (this string is the
   manifest `[app] name` and the install path):
   - `Cargo.toml` → `[package] name`, `[[bin]] name`
   - `src/main.rs` → `info().name`
   - `debian/control` → `Source:` and `Package:`
   - `debian/rules` → `APP :=`
3. The `cubekit` dependency comes from crates.io (`cubekit = "0.5"`); pin the
   version you tested against.
4. Write your `App` in `src/main.rs`.

## Develop with no cube

```sh
cargo run                       # fallback backend: a window on your laptop
xvfb-run cargo run              # headless: the fallback is winit and needs a display (X11/Xvfb)
```

## The packaging model (cubekit-spec §9.4, §11.2)

`debian/rules` builds in two stages:

1. **Host build + emission.** The app is compiled for the *build* machine and
   run with `--cubekit-emit-schema|manifest|systemd`. Because `#[cubekit::main]`
   forces `AppInfo` into `const` context, emission is pure metadata — it never
   starts a backend and **never needs qemu**. The outputs are the app's
   `schema.toml`, `manifest.toml`, and (only if the app declares
   `[requires] network = true`) the systemd `50-network.conf` drop-in.
2. **Cross build.** The shipped binary is compiled for `aarch64-unknown-linux-gnu`.

Install layout:

| Path | Content |
|---|---|
| `/usr/libexec/cube/apps/<name>` | the arm64 binary (what `cube-app@.service` execs) |
| `/usr/share/cube/apps/<name>/schema.toml` | emitted parameter schema |
| `/usr/share/cube/apps/<name>/manifest.toml` | emitted manifest |
| `/usr/lib/systemd/system/cube-app@<name>.service.d/50-network.conf` | emitted iff the app needs network |

The app runs under the `cube-app@<name>.service` template unit shipped by
`cubed`; the drop-in is what grants outbound network to apps that ask for it.

## Build the .deb

On a Debian trixie machine with rustup, the `aarch64-unknown-linux-gnu` target and
the `gcc-aarch64-linux-gnu` cross linker installed:

```sh
DEB_BUILD_OPTIONS="nocheck" dpkg-buildpackage -aarm64 -b -us -uc
```


## Sanity-check emission locally

```sh
./check-emit.sh        # builds for the host and validates the three emitters
```
