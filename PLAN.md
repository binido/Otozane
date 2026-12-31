# Otozane Roadmap

Current release: **`v0.11.0`**. This document tracks the remaining qualification work for **1.0.0** and items intentionally deferred past 1.0. For shipped history, see [CHANGELOG.md](CHANGELOG.md).

## Roadmap to 1.0.0

Otozane 1.0 targets reliable real-time processing of a physical microphone for calls, recordings, and streams on **Linux (`x86_64`, PipeWire/WirePlumber)** and **macOS 26+ (Apple Silicon, Core Audio)**.

### 1. Plugin format expansion

| Format | Linux (`x86_64`) | macOS (Apple Silicon) | Status |
| --- | --- | --- | --- |
| VST3 | Shipped | Shipped (`v0.7.0`) | Qualified on both platforms ([#37](https://github.com/binido/Otozane/issues/37)) |
| CLAP | Shipped (`v0.7.0`) | Shipped (`v0.7.0`) | Linux qualified; Apple Silicon desktop + live Core Audio recording pending ([#48](https://github.com/binido/Otozane/issues/48)) |
| Audio Units (AUv2) | macOS only | Shipped (`v0.8.0`) | Qualified on Apple Silicon ([#41](https://github.com/binido/Otozane/issues/41)) |
| LV2 | Shipped (`v0.8.0`) | Shipped (`v0.8.0`) | Linux qualified (incl. LSP & Calf optimizations in `v0.10.0`); Apple Silicon desktop + live Core Audio recording pending ([#48](https://github.com/binido/Otozane/issues/48)) |
| LADSPA 1.1 | Shipped (`v0.9.0`) | Shipped (`v0.9.0`) | Linux qualified; Apple Silicon desktop + live Core Audio recording pending ([#48](https://github.com/binido/Otozane/issues/48)) |
| JSFX | Shipped | Shipped | Linux qualified; independent effect + desktop/virtual-mic checks on Apple Silicon tracked in [#48](https://github.com/binido/Otozane/issues/48) |
| VST2 | Excluded | Excluded | Closed by [docs/vst2-decision.md](docs/vst2-decision.md) |

- [x] Implement native adapters and isolated scanner helpers for macOS VST3, cross-platform CLAP, macOS AUv2, cross-platform LV2, and cross-platform LADSPA 1.1.
- [x] Resolve VST2 feasibility and document exclusion ([docs/vst2-decision.md](docs/vst2-decision.md)).
- [ ] Complete remaining Apple Silicon desktop interaction and live Core Audio virtual-mic qualification for CLAP, LV2, LADSPA, and JSFX ([#48](https://github.com/binido/Otozane/issues/48), [docs/plugin-host-contract.md](docs/plugin-host-contract.md)).

### 2. Profile compatibility and unavailable plugins

- [x] Preserve missing, incompatible, or failed plugin slots (reference, parameters, opaque state, enabled flag) across edits, saves, exports, and imports (`v0.9.0`).
- [x] Display unavailable plugin cards with format badge and diagnostic message while remaining effects keep processing (`v0.9.0`).
- [x] Verify original `0.6.1` VST3 and JSFX profiles and cross-platform round trips across all six plugin formats ([`crates/otozane-service/tests/fixtures/profiles-v0.6.1/README.md`](crates/otozane-service/tests/fixtures/profiles-v0.6.1/README.md)).

### 3. Repeatable installation, updates, and publication

- [x] Disable unauthenticated in-app installation on all channels and enforce `Action::ReleasePage` with per-channel manual update instructions (`v0.7.0`, [docs/update-trust-matrix.md](docs/update-trust-matrix.md)).
- [x] Add staging, `root:wheel` ownership, and automatic rollback to macOS HAL driver install/reinstall (`v0.7.0`).
- [x] Add staging and automatic rollback to Linux tarball installs in `scripts/install.sh` (`v0.7.0`).
- [x] Make GitHub release publication idempotent and checksum-verified via draft staging in `scripts/publish-release.py` and [`.github/workflows/release.yml`](.github/workflows/release.yml).
- [x] Redesign desktop interface across Overview, Effects, Profiles, and Settings for compact `720 × 480` usability (`v0.10.0`).

### 4. Qualify the 1.0.0 release candidate

- [ ] Build release candidate packages via [`.github/workflows/release.yml`](.github/workflows/release.yml) and run the clean-host Linux `x86_64` and Apple Silicon macOS checklists ([docs/release-checklist.md](docs/release-checklist.md), [#58](https://github.com/binido/Otozane/issues/58), [#59](https://github.com/binido/Otozane/issues/59), [#60](https://github.com/binido/Otozane/issues/60)).
- [ ] Verify packaged plugin matrix on both targets ([#61](https://github.com/binido/Otozane/issues/61)) and confirm clean upgrade from `0.6.1` with preserved profiles.
- [ ] Fix any reproducible audio loss, unexpected unmute, lost profile data, or broken upgrade before tagging `v1.0.0`.

## Deferred past 1.0

- **Apple Developer ID signing, notarization, and authenticated in-app updates**: Requires maintainer signing keys or signed package repositories meeting [docs/update-trust-matrix.md](docs/update-trust-matrix.md#criteria-for-re-enabling-in-app-installation-post-10).
- **Plugin editor windows and JSFX graphics (`@gfx`)**: All plugins are edited through Otozane's effect cards in 1.0.
- **Runtime plugin latency updates**: Initial plugin latency is applied at activation; dynamic latency changes during playback are tracked in [#67](https://github.com/binido/Otozane/issues/67).
- **Hush paced CPU/energy optimization**: Tracked in [#20](https://github.com/binido/Otozane/issues/20); see [docs/research/hush-accelerators.md](docs/research/hush-accelerators.md).
- **Linux `aarch64` release packages, Windows support, MIDI/instruments, AAX, and CPU architecture bridges**: Outside 1.0 scope.

## Workspace overview

| Crate | Role |
| --- | --- |
| `otozane-core` | Platform-independent DSP engine, built-in effects (including RNNoise and Hush FFI), config/profile types, shared backend helpers, IPC protocol |
| `otozane-pipewire` | Linux PipeWire/WirePlumber backend: device discovery, capture stream, `Otozane Microphone` virtual source, `Otozane Monitor` |
| `otozane-coreaudio` | macOS Core Audio backend: HAL device polling/watches, capture resampling, clock-matched playback to `Otozane.driver`, monitor |
| `otozane-plugins` | Native plugin hosting and scanning for VST3, CLAP, Audio Units (AUv2), LV2, LADSPA 1.1, and JSFX (via ysfx) |
| `otozane-service` | `otozaned` background service: engine/backend lifecycle, plugin scanner helpers, persistence, Unix socket IPC server |
| `otozane-ui` | `otozane` egui/eframe desktop client (Roboto + Lucide icons, monochrome Material 3 theme), tray/menu bar, release checker, macOS HAL driver manager |
