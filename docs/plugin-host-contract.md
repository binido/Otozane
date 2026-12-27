# Native Plugin Host Contract (Otozane 1.0)

This contract defines how third-party audio plugin formats integrate with discovery, the real-time engine, and `0.6.1`-compatible profiles across Otozane's 1.0 targets (**Linux `x86_64`** and **macOS `arm64`**). For end-user plugin usage, see [Plugins](plugins.md).

## Host boundaries

| Component | Responsibility |
| --- | --- |
| [`crates/otozane-core/src/config.rs`](../crates/otozane-core/src/config.rs) | Persists chain `id`, `enabled`, `PluginRef`, normalized `params`, and lowercase-hex opaque `state`. |
| [`crates/otozane-plugins/src/lib.rs`](../crates/otozane-plugins/src/lib.rs) | Discovers and validates candidates, instantiates `Processor` + `PluginControl`, and translates parameters, state, and errors per format. |
| [`crates/otozane-service/src/main.rs`](../crates/otozane-service/src/main.rs), [`service.rs`](../crates/otozane-service/src/service.rs) | Runs isolated scanner helpers, maintains the `plugins-v5.json` cache, owns active `PluginControl` handles, captures state, and serves IPC. |
| [`crates/otozane-core/src/engine.rs`](../crates/otozane-core/src/engine.rs) | Splits blocks (1–1,024 frames), deinterleaves to planar `f32`, sanitizes samples (`±1.0e6`, no `NaN`/`Inf`), runs slots, and provides latency-aligned bypass. |
| [`protocol.rs`](../crates/otozane-core/src/protocol.rs), [`client.rs`](../crates/otozane-ui/src/client.rs), [`effects.rs`](../crates/otozane-ui/src/effects.rs) | Transports format-agnostic plugin inventories, parameter descriptors/values/texts, and load errors to the browser and effect cards. |

### Real-time and lifecycle rules

- **Audio format**: 48 kHz interleaved `f32`, 1 or 2 channels, processed in planar blocks of 1–1,024 frames.
- **Channel fallback**: Prefer the requested layout. When adapting mono↔stereo, average stereo inputs `(L + R) * 0.5` for mono plugins and duplicate mono output to both channels; feed mono input to both inputs of a stereo plugin and average stereo outputs (JSFX keeps `spl0` for mono chains). Reject unsupported layouts or required features.
- **Scope**: Real-time audio effects with usable audio input and output only. Instruments, required MIDI/note input, OS/CPU bridges, AAX, VST2, and plugin editor windows are outside the 1.0 contract.
- **Setup & teardown**: Initialize, restore state, allocate scratch buffers, and activate off the audio thread before routing audio. Preserve the live instance across reorders when `(id, kind, plugin)` match. Removed enabled slots fade out over 10 ms (480 frames) with a 25 ms service wait before chain swap. Reclaim retired processors off-thread.
- **Callback discipline**: Host code keeps allocation, deallocation, blocking locks, I/O, and logging out of `Processor::process` (JSFX state capture uses a non-blocking `try_lock` and passes a contended block through dry).
- **Latency**: Report constant initial latency in frames after setup, capped at **48,000 frames (1 second)**; reject declared delays above 1 second so dry-path alignment stays bounded. Runtime latency changes are deferred to [#67](https://github.com/binido/Otozane/issues/67).

## Discovery and failure handling

- `plugin_dirs` adds extra absolute directories to file-based formats. Process environment overrides (`CLAP_PATH`, `LV2_PATH`, `LADSPA_PATH`) belong to `otozaned`.
- Traversal is bounded, cycle-safe, deduplicated by canonical path per format, and never walks inside native bundles (`.vst3`, `.clap`, `.lv2`, `.component`) as JSFX scripts.
- Native binaries are statically validated (ELF machine or Mach-O host `arm64` slice) before `dlopen` for both discovery and explicit profile paths.
- Every native candidate is scanned in an isolated helper (`otozaned --scan <BUNDLE>` for VST3; `otozaned --scan-format clap|au|lv2|ladspa <TARGET>` for the other native formats) with:
  - C `stdout` isolated from plugin noise (`isolate_scanner_stdout`),
  - 30-second timeout, 1 MiB stdout limit, 250 ms post-exit drain window,
  - Linux `PR_SET_PDEATHSIG(SIGKILL)` parent-death binding,
  - kill + reap on cancel, timeout, or overflow.
- Scans retain the previous inventory while running or if cancelled. Completed scans publish working plugins alongside per-candidate errors, write `plugins-v5.json` atomically, and leave live chain instances untouched.
- Ordinary load or restore errors produce a pass-through slot with the diagnostic error shown on the effect card via `Status.effects`, preserving `plugin`, `params`, `state`, and `enabled` through edits, saves, exports, and imports. Failed state captures report an error and keep the previous saved blob.
- Loaded native plugins execute in-process inside `otozaned`; a runtime crash stops the service.

## `0.6.1` compatibility guarantees

All 1.0 format additions preserve compatibility with `0.6.1` profiles, settings, and IPC:

- **Profiles (`config.rs`)**: Keep `kind = "plugin"`, `id`, `enabled`, `plugin` (`format`, `path`, `uid`, `name`, `vendor`), `params`, and lowercase-hex `state`. Treat `name` and `vendor` as display labels.
- **Locators**: File-based formats locate by `path` and match `uid` inside it (JSFX uses empty `uid`). AU leaves `path` empty and resolves via the macOS `AudioComponent` registry.
- **Parameters and state**: Finite normalized `0.0..=1.0` values keyed by stable format-specific identifiers. Non-finite bounds/defaults and parameters are sanitized before IPC serialization. Restore opaque `state` first, then apply explicit `params` so user edits take precedence. Preserve unknown keys across round trips; omit hidden, read-only, and plugin bypass controls.
- **Settings & IPC**: Existing `0.6.1` `config.toml` files load without migration. Preserve newline-delimited JSON, 1 MiB request cap, and format-agnostic UI rendering via `PluginFormat::name()` and `Status.effects`.

## Format specification matrix

| Format (`token`, module) | Linux (`x86_64`) roots | macOS (`arm64`) roots | UID, parameter keys, and filter | State and initial latency |
| --- | --- | --- | --- | --- |
| **VST3** (`vst3`, `vst3.rs`) | `~/.vst3`, `/usr/lib/vst3`, `/usr/local/lib/vst3` (`Contents/<arch>-linux/*.so`) | `~/Library/Audio/Plug-Ins/VST3`, `/Library/Audio/Plug-Ins/VST3` (`Contents/MacOS/<CFBundleExecutable>`) | 32-hex-digit TUID; decimal `ParamID`. Admit `Audio Module Class`; exclude `Instrument` and components without audio outputs. | `u32 LE` component length + component bytes + controller bytes. `getLatencySamples` after activation. |
| **CLAP** (`clap`, `clap.rs`) | `~/.clap`, `/usr/lib/clap` (+ `CLAP_PATH`) | `~/Library/Audio/Plug-Ins/CLAP`, `/Library/Audio/Plug-Ins/CLAP` (+ `CLAP_PATH`) | Descriptor ID; decimal `clap_id`. Admit `audio-effect` with mono/stereo audio I/O; exclude instruments and MIDI-only plugins. | State extension (when present) + explicit params. Latency extension after activation. |
| **Audio Units** (`au`, `au.rs`) | Out of scope (macOS format) | System `AudioComponent` registry (`~/Library/Audio/Plug-Ins/Components`, `/Library/Audio/Plug-Ins/Components`) | `tttttttt:ssssssss:mmmmmmmm` hex tuple; `scope:element:id`. Admit synchronous AUv2 `aufx` effects; exclude AUv3, async, instruments, generators, mixers. | Binary plist `ClassInfo` (when supported) + explicit params. `kAudioUnitProperty_Latency` converted to frames at 48 kHz. |
| **LV2** (`lv2`, `lv2.rs`) | `~/.lv2`, `/usr/local/lib/lv2`, `/usr/lib/lv2` (or `LV2_PATH` if absolute; supports root-owned `/usr/lib/lv2` symlinks to `/usr/lib`) | `~/Library/Audio/Plug-Ins/LV2`, `/Library/Audio/Plug-Ins/LV2`, `~/.lv2`, `/usr/local/lib/lv2`, `/usr/lib/lv2` (or `LV2_PATH`) | Plugin URI; port symbol. Admit audio I/O effects; exclude `lv2:InstrumentPlugin` and MIDI-only classes. Skip vocabulary-only bundles. | Portable LV2 State extension (`OTZLV2S1` envelope) + explicit control values. Designated latency port probed off-callback. |
| **LADSPA 1.1** (`ladspa`, `ladspa.rs`) | `~/.ladspa`, `/usr/local/lib/ladspa`, `/usr/lib/ladspa` (or `LADSPA_PATH` if absolute) | Same roots for native `arm64` Mach-O libraries (or `LADSPA_PATH`) | Decimal `UniqueID`; decimal control input port index. Admit 1–2 channel audio I/O descriptors. | Explicit control values only (no standard opaque state API). Optional `latency` / `_latency` control output port probed off-callback. |
| **JSFX** (`jsfx`, `jsfx.rs`) | `~/.config/REAPER/Effects` + VST3/`plugin_dirs` (depth ≤ 4) | `~/Library/Application Support/REAPER/Effects` + VST3/`plugin_dirs` (depth ≤ 4) | Script path, empty UID; `sliderN` keys. Admit scripts with usable audio I/O; enforce 1 MiB/file and 8 MiB/load budgets. | `u32 LE` count + `(u32 index, f64 value)` pairs + `@serialize` bytes. `pdc_delay` after setup slider pass. |
| **VST2** | **Excluded** | **Excluded** | Excluded from Otozane 1.0 by [VST2 distribution decision](vst2-decision.md). | — |

## Test effects

Keep third-party fixtures in disposable directories outside release artifacts and preserve upstream notices (including DPF's per-format licensing).

| Fixture | Formats | Acquisition and expected result |
| --- | --- | --- |
| **DISTRHO DPF Parameters** (`1.0.0`, ISC) | VST3, CLAP, LV2, LADSPA (Linux & macOS), AU (macOS) | Built from [DPF `4238e1c`](https://github.com/DISTRHO/DPF/tree/4238e1c7f0351bbe488d79f0899c540543ac7583/examples/Parameters) (`scripts/build-test-vst3.sh` builds VST3, CLAP, and LADSPA; for LV2/AU run `make -C examples/Parameters HAVE_OPENGL=false lv2_sep au` + LV2 TTL generation). Stereo audio passes through unchanged; 9 switches edit and round-trip; zero latency. |
| **DISTRHO DPF Latency** (`1.0.0`, ISC) | VST3, CLAP, LV2, LADSPA (Linux & macOS), AU (macOS) | Same pinned DPF commit (`scripts/build-test-vst3.sh` builds VST3, CLAP, LADSPA). At 48 kHz mono, reports 48,000 frames (1 s cap) and delays impulses by 48,000 frames with aligned dry bypass. Place impulses ≥ 128 frames after activation when using 1,024-frame blocks. |
| **Otozane Test Gain** (MIT) | JSFX (Linux & macOS) | [`crates/otozane-plugins/tests/gain.jsfx`](../crates/otozane-plugins/tests/gain.jsfx). Requires ysfx (`scripts/fetch-ysfx.sh`). A `0.5` input becomes `0.0005` at −60 dB in mono and stereo; restores saved slider state. |
| **DISTRHO 3BandEQ** (`1.0.0`, LGPL-3.0) | VST3, CLAP, LV2, LADSPA | Independent effect from [DPF-Plugins v1.7](https://github.com/DISTRHO/DPF-Plugins/releases/tag/v1.7). On a steady stereo tone with neutral bands, changing Master from `0` to `−6 dB` scales amplitude by ~`0.501`. |
| **Brummer Rumor** (`0.1.3`, GPL-2.0-or-later) | AU (macOS `arm64`) | Independent effect from [ToneTwistPlugs v0.8](https://github.com/brummer10/ToneTwistPlugs/releases/tag/v0.8). On a steady mono tone with fixed Intensity, raising Level from `0.3` to `0.7` raises settled RMS. |
| **reincore MegaGrit** (`v2.0`, MIT) | JSFX (Linux & macOS) | Independent effect from [ReaTeam/JSFX `9ff4669`](https://raw.githubusercontent.com/ReaTeam/JSFX/9ff4669c904ab09d2109007e66d3eb1ecafeae11/Distortion/reincore_MegaGrit.jsfx). With Distortion Mix at `0` and Output Volume at `0.5`, outputs half left-input amplitude on both channels. |

## Acceptance runs and record format

Each qualification run tests discovery, parameter editing, bypass/latency alignment, profile save/reload/export/import (including unavailable slots and `0.6.1` captures), and scan failure isolation at 48 kHz across mono, stereo, and block sizes `1`, `64`, `480`, `1024`, plus split boundaries.

Record every run with: **Build** (git SHA or package + SHA-256), **Target** (OS/version/arch), **Fixture** (name/version/format/SHA-256/arch), **Environment** (discovery root, isolated config/socket/node prefix, exact command), **Signal**, **Result** (`Verified`, `Failed`, or `Pending` with reason), **Observed vs. expected** (+ evidence link), and **Virtual microphone details** when applicable.

## Current qualification status

| Format | Linux (`x86_64`) | macOS (`arm64`) |
| --- | --- | --- |
| **VST3** | **Verified** — automated DPF + LSP suites and full service/UI/virtual-mic run ([#37](https://github.com/binido/Otozane/issues/37)). | **Verified** — automated DPF + Mach-O suites and full service/UI/virtual-mic run ([#37](https://github.com/binido/Otozane/issues/37)). |
| **CLAP** | **Verified** — automated DPF suite plus controlled desktop/PipeWire/profile run on `v0.9.0` ([#39](https://github.com/binido/Otozane/issues/39)). | **Partial** — automated DPF adapter tests and cross-platform profile round-trips pass; desktop UI + live Core Audio recording pending ([#48](https://github.com/binido/Otozane/issues/48)). |
| **Audio Units (AUv2)** | Out of scope (macOS format). | **Verified** — automated native AU tests plus full service/UI/virtual-mic run ([#41](https://github.com/binido/Otozane/issues/41)). |
| **LV2** | **Verified** — automated LV2 suite plus controlled desktop/PipeWire/LSP/Calf run (`v0.9.0`–`v0.10.0`, [#43](https://github.com/binido/Otozane/issues/43), [PR #97](https://github.com/binido/Otozane/pull/97)). | **Partial** — automated LV2 adapter tests and cross-platform profile round-trips pass; desktop UI + live Core Audio recording pending ([#48](https://github.com/binido/Otozane/issues/48)). |
| **LADSPA 1.1** | **Verified** — automated DPF suite plus controlled desktop/PipeWire/profile run on `v0.9.0` ([#45](https://github.com/binido/Otozane/issues/45)). | **Partial** — automated DPF adapter tests and cross-platform profile round-trips pass; desktop UI + live Core Audio recording pending ([#48](https://github.com/binido/Otozane/issues/48)). |
| **JSFX** | **Verified** — automated ysfx suite plus controlled desktop/PipeWire/0.6.1 profile run ([#48](https://github.com/binido/Otozane/issues/48)). | **Partial** — automated ysfx + `0.6.1` profile suites pass; independent effect (MegaGrit) + desktop/Core Audio virtual-mic run pending ([#48](https://github.com/binido/Otozane/issues/48)). |
| **VST2** | **Excluded** ([VST2 decision](vst2-decision.md)). | **Excluded** ([VST2 decision](vst2-decision.md)). |

Original `0.6.1` VST3/JSFX captures and cross-platform unavailable-plugin round-trips across all six formats are verified in [`crates/otozane-service/tests/fixtures/profiles-v0.6.1/README.md`](../crates/otozane-service/tests/fixtures/profiles-v0.6.1/README.md). Release-candidate packaged matrix checks are tracked in [#61](https://github.com/binido/Otozane/issues/61).
