# Third-party components

Otozane incorporates or links the third-party assets, runtimes, and Rust crates listed below. No third-party audio plugins or JSFX scripts are bundled with Otozane.

## Bundled assets and native runtimes

| Component | Version / Pin | Use | License |
| --- | --- | --- | --- |
| [Roboto](https://github.com/googlefonts/roboto) | v2.138 | UI font (`crates/otozane-ui/assets/fonts/`) | Apache-2.0 (`Roboto-LICENSE.txt`) |
| [Lucide](https://github.com/lucide-icons/lucide) | `lucide-static` 1.62.0 | UI icon font subset (`scripts/icons.py`) | ISC (`Lucide-LICENSE.txt`) |
| [RNNoise](https://github.com/xiph/rnnoise) | 0.2 | Noise suppression. Linked from the system library during Linux dev builds or statically via `scripts/build-rnnoise.sh` in release builds (shipped as `RNNoise-COPYING`) | BSD-3-Clause |
| [Hush](https://github.com/pulp-vision/Hush) (Weya AI) | commit `9f6414e` | `libweya_nc` runtime and `advanced_dfnet16k` model built by `scripts/build-hush.sh`, shipped in `/usr/lib/otozane/hush/` and `Otozane.app/Contents/Resources/hush/` (`Hush-LICENSE`) | Apache-2.0 |
| [DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) (`deep_filter`) and crates linked into `libweya_nc` ([tract](https://github.com/sonos/tract), `rustfft`, `ndarray`, etc.) | `deep_filter` 0.5.3 (vendored in Hush) | Neural inference inside `libweya_nc`. Full transitive crate list shipped as `Hush-crates.txt` | MIT OR Apache-2.0 (`DeepFilterNet-LICENSE-MIT`, `DeepFilterNet-LICENSE-APACHE`), plus MIT / Unlicense / Zlib / BSD-2-Clause / CC0-1.0 / Unicode-3.0 crates listed in `Hush-crates.txt` |
| [libASPL](https://github.com/gavv/libASPL) | v3.1.2 (`47f688e`) | Core Audio HAL loopback driver framework linked statically into `Otozane.driver` on macOS (`libASPL-LICENSE*`) | MIT, with portions under Apple sample code licenses |
| [ysfx](https://github.com/jpcima/ysfx) with [WDL](https://www.cockos.com/wdl/) EEL2 and [dr_libs](https://github.com/mackron/dr_libs) | commit `8077347` | JSFX compiler and runtime fetched by `scripts/fetch-ysfx.sh`, patched and linked statically into `otozaned` (`ysfx-LICENSE`, `WDL-LICENSE`) | Apache-2.0 (ysfx), zlib-style (WDL), Public Domain OR MIT-0 (dr_libs) |

## Direct Rust dependencies

Resolved versions are pinned in [`Cargo.lock`](Cargo.lock).

| Crate(s) | Use | License |
| --- | --- | --- |
| [pipewire](https://gitlab.freedesktop.org/pipewire/pipewire-rs) (`0.10`) | Linux PipeWire audio backend | MIT |
| [cpal](https://github.com/RustAudio/cpal) (`0.18`), [objc2](https://github.com/madsmtm/objc2) (`0.6` + `objc2-core-audio*`, `objc2-core-foundation`, `objc2-foundation`, `objc2-app-kit`) | macOS Core Audio backend, HAL property watches, and AppKit integration | Apache-2.0 / MIT |
| [eframe / egui](https://github.com/emilk/egui) (`0.37`) | Desktop UI (OpenGL via `glow` on Linux; Metal via `wgpu` on macOS) | MIT OR Apache-2.0 |
| [ksni](https://github.com/ids1024/ksni) (`0.3`), [zbus](https://github.com/dbus2/zbus) (`5`) | Linux StatusNotifierItem system tray | MIT / Apache-2.0 |
| [tray-icon](https://github.com/tauri-apps/tray-icon) (`0.26`) | macOS menu bar icon | MIT OR Apache-2.0 |
| [rustfft](https://github.com/ejmahler/RustFFT) (`6.4`) | Equalizer spectrum analysis on the controller thread | MIT OR Apache-2.0 |
| [rtrb](https://github.com/mgeier/rtrb) (`0.3`) | Lock-free SPSC ring buffers between audio and control threads | MIT OR Apache-2.0 |
| [vst3](https://github.com/coupler-rs/vst3-rs) (`0.3`) | VST3 COM interface bindings | MIT OR Apache-2.0 |
| [clap-sys](https://github.com/micahrj/clap-sys) (`0.6`) | CLAP C ABI bindings | MIT OR Apache-2.0 |
| [libloading](https://github.com/nagisa/rust_libloading) (`0.8`) | Runtime dynamic library loading (plugins and Hush runtime) | ISC |
| [libc](https://github.com/rust-lang/libc) (`0.2`) | OS syscalls (scanner process control, descriptor isolation, Unix helpers) | MIT OR Apache-2.0 |
| [serde](https://github.com/serde-rs/serde) (`1`), [serde_json](https://github.com/serde-rs/json) (`1`), [toml](https://github.com/toml-rs/toml) (`0.8`) | Configuration, profile, and IPC serialization | MIT OR Apache-2.0 |
| [rfd](https://github.com/PolyMeilex/rfd) (`0.18`) | Native file dialogs for profile import/export | MIT |
| [reqwest](https://github.com/seanmonstar/reqwest) (`0.12`), [semver](https://github.com/dtolnay/semver) (`1`), [sha2](https://github.com/RustCrypto/hashes) (`0.10`) | HTTPS release version checks and checksum handling | MIT OR Apache-2.0 |
| [tempfile](https://github.com/Stebalien/tempfile) (`3`) | Atomic file writes and test sandboxes | MIT OR Apache-2.0 |
| [cmake](https://github.com/rust-lang/cmake-rs) (`0.1`, build dependency) | Invoking CMake for `ysfx` in `otozane-plugins/build.rs` | MIT OR Apache-2.0 |

## External test fixtures (not bundled)

Development and qualification tests optionally build or fetch third-party plugins into disposable directories outside release artifacts (for example DISTRHO DPF examples built by `scripts/build-test-vst3.sh` under ISC). See [docs/plugin-host-contract.md](docs/plugin-host-contract.md#test-effects).
