# Open questions (cubekit-spec §14) — resolution log

Status of the five §14 open questions. Two are settled by the K1 fallback work;
three are provisionally decided in code but **freeze on hardware validation**
(K2 local / K3 remote on the real cube), per the spec.

| # | Question | Status | Decision |
|---|---|---|---|
| 14.1 | Window stack (winit+softbuffer vs SDL2) | **Resolved** | winit + softbuffer |
| 14.2 | Beat-detection API | **Provisional — freeze at K2/K3** | spectral-flux onset, minimal `Beat` surface |
| 14.3 | `splat_3d` filtering kernel | **Provisional — freeze at K2** | bilinear energy-preserving splat |
| 14.4 | Gamma / linear-light default | **Open — decide at K2** | measure on the Pi first |
| 14.5 | Param hot-reload via file-watch | **Resolved** | rejected (not built) |

## 14.1 — Window stack — RESOLVED: winit + softbuffer

K1 shipped the fallback backend on `winit` + `softbuffer` (`src/backend/fallback.rs`)
and the `dashboard` example runs under `xvfb`, so the tiny fixed-size scaled
window works on X11/Wayland without a C dependency. The SDL2 fallback escape
hatch is **not** needed and is dropped. No further action.

## 14.2 — Beat detection — PROVISIONAL, freeze after on-cube validation

Phase 2.3 implements spectral-flux onset detection with an adaptive threshold
(`src/audio.rs`), validated against synthetic fixtures (`tests/audio.rs`: a sine
maps to the right band, a click/burst train produces onsets, silence produces
none). The public `Beat { bpm: Option<f32>, confidence: f32 }` surface is kept
deliberately **minimal and unstable** until the detector is judged against real
music on the cube. **Freeze trigger:** the audio-on-cube check during K2/K3.
Until then, treat `Beat` as semver-exempt.

## 14.3 — `splat_3d` filtering — PROVISIONAL, freeze after K2

`render::space::splat_3d` uses a bilinear, energy-preserving surface splat
(`tests/render3d.rs` pins splat weights summing to 1, including the edge-straddle
case across two faces). Whether this or the libcube `setPixelSmooth3D` kernel
looks better is a **visual** judgement that needs the panels. **Freeze trigger:**
side-by-side comparison during K2 (local on vkms/Pi). The API does not change
either way (the kernel is an implementation detail behind `splat_3d`).

## 14.4 — Gamma / linear-light — OPEN, decide at K2

Linear-light blending is more correct but costs CPU on the Pi. The default is
**not yet chosen**: it depends on the per-frame blend cost measured on real
hardware. There is currently **no `gamma` feature flag** in the crate — it will
be added together with the measured default during K2 rather than shipping an
unused flag now. **Decision trigger:** blend-cost measurement on the Pi (K2).

## 14.5 — Param hot-reload via file-watch — RESOLVED: rejected

K1 shipped two live tweak paths — the fallback admin socket
(`src/adminsock.rs`, exercised by `cubectl`) and MIDI — which together cover the
dev workflow. A third path (watching a params TOML) was judged redundant and is
**not built**; there is no file-watcher and no `notify` dependency. Re-open only
if a concrete need appears.
