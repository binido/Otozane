# Native plugin host contract for Otozane 1.0

This design starts from the [0.6.1 release](https://github.com/binido/Otozane/tree/v0.6.1)
and applies to the [format expansion in the 1.0 roadmap](../PLAN.md#1-expand-plugin-format-support).
The matrix lists acceptance targets. Use the README for support in a released build.

## Host interface

| Module | Responsibility |
| --- | --- |
| [Core configuration](../crates/otozane-core/src/config.rs) | Persist the chain ID, enabled flag, plugin reference, normalized parameters and opaque state. |
| [Plugin adapters](../crates/otozane-plugins/src/lib.rs) | Discover and validate classes, instantiate an audio `Processor` and a separate `PluginControl`, and translate format-specific parameters, state and errors. |
| [Service entry point](../crates/otozane-service/src/main.rs) and [service](../crates/otozane-service/src/service.rs) | Own the scanner helpers, discovery cache, active instances, profile state capture and IPC. |
| [Core engine](../crates/otozane-core/src/engine.rs) | Split blocks, convert the interleaved stream to planar buffers, apply the chain and provide latency-aligned bypass. |
| [IPC](../crates/otozane-core/src/protocol.rs) and [UI](../crates/otozane-ui/src/effects.rs) | The browser displays the last inventory and scan errors. Cards use service-provided parameter descriptors, values, text and load errors. Parameter and chain edits travel through the [background client](../crates/otozane-ui/src/client.rs). |

The backend supplies 48 kHz interleaved `f32`, with one or two channels. The
engine splits larger buffers into 1–1024-frame blocks, deinterleaves into
planar `f32` in place for `Processor::process`, and sanitizes non-finite
samples while clamping to ±1.0e6 at the input boundary and after every slot.
Prefer the requested channel layout. When an adapter supports a mono/stereo
fallback, document and test its mapping. Existing VST3 averages stereo input
for a mono main input bus, duplicates a mono main output bus to stereo, and
averages a stereo main output bus when the chain is mono. Existing JSFX
averages stereo inputs for a mono script, duplicates a single output, and
feeds both inputs from the same mono signal for stereo scripts, keeping the
first output. Reject layouts or required features the adapter cannot provide.
Only admit real-time effects with usable audio input and output. Instruments,
required MIDI or note input, OS/CPU bridges, AAX, and plugin editor windows
are outside the 1.0 contract.

Initialize, restore state, allocate scratch buffers and start the instance
before routing audio into it. Publish chain edits through the engine controller
and reclaim retired processors off the callback. Keep the same instance and
its state across a reorder when `id`, `kind` and `plugin` match. Removed
effects fade out over 10 ms (480 frames) with a 25 ms service wait before the
chain swap. For each new adapter, keep host allocation, deallocation, blocking
locks, I/O and logging out of processing. Honor the format's required thread
affinity for setup, control calls and teardown. The existing JSFX control path
uses a nonblocking `try_lock` and passes a contended block through dry during
state capture.

Report fixed latency in frames after setup, including any saved settings
that affect initial latency. The engine delays the dry path and crossfades
it for bypass, including during warm-up on
re-enable. VST3 and JSFX currently cap reported latency at one second. Apply
that budget to new adapters and reject a declared delay above it so that the
dry path can remain aligned. Runtime latency changes are tracked in [#67](https://github.com/binido/Otozane/issues/67).

## Discovery and failure handling

`plugin_dirs` in settings adds search directories to file-based formats.
Process environment overrides belong to `otozaned`, including when started by
launchd. Use absolute roots, skip empty path entries, deduplicate identical
resolved scan candidates, and keep traversal bounded and cycle-safe. Keep
bundles intact. Candidate recognition and native binary validation belong to
each format adapter. Validate the ELF machine or the selected Mach-O slice
before loading native files, for both discovery and explicit profile paths.
Report a useful reason for wrong OS, architecture, ABI, missing dependency
or unsupported audio layout. For a registered AU, require native in-process
instantiation and verify any bundle executable the adapter can locate.

Run native discovery that loads plugin code in isolated scanner helpers. Use
one helper per candidate file, bundle or AU component identity. The existing
`otozaned --scan BUNDLE` VST3 entry point uses a 30-second timeout, a 1 MiB
stdout cap, a 250 ms post-exit drain window (so descendants holding stdout
open cannot stall a scan), and kills and reaps a cancelled, over-budget or
timed-out helper. Preserve `otozaned --scan BUNDLE` for VST3, add a
format-scoped helper entry point (for example `otozaned --scan-format FORMAT TARGET`)
for new native formats, and apply the same limits to every native scanner.
AU registry enumeration returns identities before any per-component validation.
LV2 metadata enumeration can inspect RDF before any executable is probed.
JSFX discovery reads metadata without compiling or executing it. Preserve its
four-level walk, root source size limit and patched ysfx import budget on load,
and skip `.clap`, `.lv2` and `.component` bundles alongside `.vst3` so native
bundle contents are not misread as extensionless scripts.

`scan_plugins` acknowledges scheduling and `list_plugins` returns the last
inventory with its `scanning` flag. Keep the previous inventory while scanning
and after a cancelled or globally failed scan. In a completed scan, publish
good results alongside per-candidate errors. Replace a removed or rejected
candidate with its observed result while retaining every working candidate.
Write the versioned plugin cache atomically (`PluginList` with `scanning`, `dirs`,
`plugins`, and `errors`); if an existing cache is unreadable or uses an
incompatible schema on startup, remove it and trigger a rescan. A scan leaves
running instances alone.

An ordinary load error, including an explicit restore failure returned by
an adapter, appears on that card through
`Status.effects`, using a pass-through slot so later effects keep processing.
Preserve the failed slot's plugin reference, parameters, opaque state and
enabled flag through save, export and import. If saving current plugin state
fails, report the error and keep the last saved blob. Profile preservation
across missing formats is verified in [#49–#51](https://github.com/binido/Otozane/issues/51).
The scanner isolates scan failures. Loaded processors execute in `otozaned`,
where a native crash can stop the service.

## 0.6.1 compatibility and shared schemas

All 1.0 format additions must preserve backward compatibility with serialized
0.6.1 profiles, settings, identifiers, and IPC behavior:

- **Profiles and `EffectConfig` (`crates/otozane-core/src/config.rs`)**: Keep
  `kind = "plugin"`, `id`, `enabled`, `plugin`, `params` and `state` in TOML
  and JSON. Preserve `PluginRef` fields (`format`, `path`, `uid`, `name`,
  `vendor`) and lowercase `vst3` / `jsfx` format tokens. Treat `name` and
  `vendor` as display labels.
- **Locators and identity**: For file-based formats, use the saved `path` as
  the locator and validate `uid` inside it. If an adapter offers a
  cross-install lookup, it must resolve one unambiguous exact format/class
  match without mutating the saved reference on failure. JSFX has no class ID,
  so keep its path and empty `uid`. AU may leave `path` empty and resolve via
  the system registry.
- **Parameters and opaque state**: Parameters use finite normalized 0–1 values
  keyed by the adapter's stable identifier, independently of display label and
  enumeration order. Sanitize non-finite `ParamDesc` bounds/defaults and drop
  non-finite `EffectConfig.params` before IPC serialization. Restore opaque
  state first, then apply known explicit `params` so user edits win. Preserve
  unknown keys for round trips and omit read-only, hidden and plugin bypass
  controls from cards. Store opaque bytes as lowercase hex (`encode_state` /
  `decode_state`), as shipped in 0.6.1 (note that the legacy doc comment in
  `config.rs` says base64, but the wire and file format is hex and must not
  change). Legacy adapters can fall back to defaults for unreadable blobs; keep
  legacy profiles readable and preserve saved state for slots that fail to load.
- **Settings (`config.toml`)**: Preserve `plugin_dirs: Vec<String>`, `channels`
  (1 or 2), `active_profile`, `processing_enabled`, `stop_on_close`, and
  `input_device`. Existing 0.6.1 settings files without new keys must load
  unchanged.
- **IPC and UI (`protocol.rs`, `client.rs`, `effects.rs`)**: Preserve
  newline-delimited JSON with the 1 MiB request cap, existing request/response
  shapes (`set_chain`, `set_param`, `set_effect_enabled`, `list_plugins`,
  `scan_plugins`, `get_profile`, `import_profile`, `status`), `PluginList` /
  `PluginInfo`, and `Status.effects: Vec<EffectInfo>` (`error`, `params`,
  `values`, `texts`). Keep the UI browser and effect cards format-agnostic via
  `PluginFormat::name()` and service-supplied `EffectInfo`. Treat new
  `PluginFormat` tokens as additive for matching service/UI versions.

## Format matrix: discovery, identity, filtering and state

Each roadmap format maps to a dedicated adapter module under
`crates/otozane-plugins/src/`, a frozen lowercase `PluginFormat` token, and
explicit audio-only filtering rules:

| Format (`token`, module) | Linux x86_64 and aarch64 | macOS arm64 | Plugin UID, parameter keys and audio-only filter | State and initial latency |
| --- | --- | --- | --- | --- |
| VST3 (`vst3`, `vst3.rs` + `vst3/{linux,macos,macho}.rs`) | Retain `~/.vst3`, `/usr/lib/vst3`, `/usr/local/lib/vst3` and `Contents/<arch>-linux/*.so`. | Retain `~/Library/Audio/Plug-Ins/VST3` and `/Library/Audio/Plug-Ins/VST3`. Resolve `CFBundleExecutable` under `Contents/MacOS` with Mach-O host-slice validation. [Steinberg bundle layout](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical%2BDocumentation/Locations%2BFormat/Plugin%2BFormat.html) | Preserve 32-hex-digit class ID and decimal `ParamID` strings. Admit `Audio Module Class`. Exclude `Instrument` and components that report no audio output bus after initialization. | Preserve u32 LE component length, component bytes, then controller bytes. Read `getLatencySamples` after activation. |
| CLAP (`clap`, `clap.rs`) | Add `~/.clap`, `/usr/lib/clap`. | Add `~/Library/Audio/Plug-Ins/CLAP` and `/Library/Audio/Plug-Ins/CLAP`. | Descriptor ID and decimal `clap_id` for parameters. Search `CLAP_PATH` as additional roots on both OSes. Admit `audio-effect` plugins with audio I/O ports; exclude `instrument` and MIDI/note-only plugins. [CLAP entry contract](https://github.com/free-audio/clap/blob/main/include/clap/entry.h) | Use the state extension when available and save explicit parameters independently. Read the latency extension when present. |
| Audio Units (`au`, `au.rs`) | Format unavailable (out of scope). | Enumerate native registered AUv2 audio effects. Standard installation roots are `~/Library/Audio/Plug-Ins/Components` and `/Library/Audio/Plug-Ins/Components`. Use the registry for discovery. [Apple Audio Components](https://developer.apple.com/documentation/audiotoolbox/audio-components) | Component type/subtype/manufacturer tuple and parameter scope/element/ID tuple. Admit `kAudioUnitType_Effect` (`aufx`) with usable audio I/O; exclude instruments, generators, and mixers. | Persist class info when supported. Convert reported latency in seconds to frames at 48 kHz. AUv3 extensions need a separate lifecycle design. |
| LV2 (`lv2`, `lv2.rs`) | Add `~/.lv2`, `/usr/local/lib/lv2`, `/usr/lib/lv2`. | Add `~/Library/Audio/Plug-Ins/LV2`, `/Library/Audio/Plug-Ins/LV2`, `/usr/local/lib/lv2`, `/usr/lib/lv2`. | Plugin URI and port symbol. If set, `LV2_PATH` replaces defaults, plus `plugin_dirs`. Admit plugins with audio input and output ports; exclude `lv2:InstrumentPlugin` and MIDI-only classes. [LV2 directory layout](https://lv2plug.in/pages/filesystem-hierarchy-standard.html) | Save supported portable State extension data plus explicit control values. Keep state needing unsupported external files out of the support claim. Read a designated latency port after priming off the callback when required. [State](https://lv2plug.in/c/html/group__state.html) · [Ports](https://lv2plug.in/ns/lv2core) |
| LADSPA (`ladspa`, `ladspa.rs`) | Add `~/.ladspa`, `/usr/local/lib/ladspa`, `/usr/lib/ladspa`. | Use those same roots for native Mach-O libraries. | Descriptor `UniqueID` and control input port index, as decimal strings. If set, `LADSPA_PATH` replaces defaults, plus `plugin_dirs`. Admit descriptors with audio input and output ports. [LADSPA directory guidance](https://www.ladspa.org/ladspa_sdk/shared_plugins.html) | Persist control values. LADSPA has no standard opaque state or declared latency API. Verify alignment only for effects with a supported, documented latency convention. |
| JSFX (`jsfx`, `jsfx.rs`) | Retain `~/.config/REAPER/Effects` and scanning in other plugin roots as in 0.6.1. | Retain `~/Library/Application Support/REAPER/Effects` and scanning in other plugin roots as in 0.6.1. | Script path, empty UID and one-based `sliderN` keys. Admit scripts with usable audio I/O. | Preserve u32 LE slider count, u32 LE index and f64 LE value per slider, then `@serialize` bytes. Read `pdc_delay` after the setup slider pass. |
| VST2 (`vst2`, `vst2.rs`, conditional) | Blocked by [#46](https://github.com/binido/Otozane/issues/46). | Same decision. | Record the elected ABI, roots, identity scheme, audio-effect filter (excluding synths/instruments), and authorized fixtures in that decision if approved. | The conditional implementation in [#47](https://github.com/binido/Otozane/issues/47) must specify supported parameter and state forms and initial delay. |

## Test effects

| Fixture | Formats and targets | Acquisition and expected result |
| --- | --- | --- |
| DISTRHO DPF **Parameters** 1.0.0, ISC | VST3, CLAP, LV2, LADSPA on all three targets. AU on macOS arm64. | Check out [DPF at `4238e1c`](https://github.com/DISTRHO/DPF/tree/4238e1c7f0351bbe488d79f0899c540543ac7583/examples/Parameters) and initialize submodules with `git submodule update --init --recursive` (for VST3, `scripts/build-test-vst3.sh` automates this). On each native target, run `make -C examples/Parameters HAVE_OPENGL=false ladspa lv2_sep vst3 clap`. On macOS include `au` in the same build. For LV2, run `make -C utils/lv2-ttl-generator` and `./utils/generate-ttl.sh` from the DPF root before staging the bundle from `bin/`. Stereo channels should pass through unchanged, and the nine switches should be editable and round-trip. Expect zero delay. |
| DISTRHO DPF **Latency** 1.0.0, ISC | VST3, CLAP, LV2, LADSPA on all three targets. AU on macOS arm64. | Same pinned [DPF commit `4238e1c`](https://github.com/DISTRHO/DPF/tree/4238e1c7f0351bbe488d79f0899c540543ac7583/examples/Latency) (`scripts/build-test-vst3.sh` builds `d_latency.vst3`). Build with `make -C examples/Latency HAVE_OPENGL=false <formats>`. At 48 kHz mono, expect a reported latency of 48,000 frames (the 1 s cap) and an impulse delayed by exactly 48,000 frames, with aligned dry bypass. Note that its startup ring discards the initial `(N - (48,000 mod N)) mod N` frames when block size `N` does not divide 48,000 (at 1024-frame blocks, input frames 0–127 are discarded and output begins at frame 48,128 from input frame 128), so place acceptance impulses at least 128 frames after activation for 1024-frame runs. |
| Otozane **Test Gain**, [v0.6.1 source](https://github.com/binido/Otozane/blob/v0.6.1/crates/otozane-plugins/tests/gain.jsfx), [MIT](../LICENSE) | JSFX on all three targets. | Build Otozane with the pinned ysfx sources using [development setup](../DEVELOPMENT.md#setup). Copy the script to a fixture root. A 0.5 input becomes 0.0005 at −60 dB in mono and stereo. Restore the saved slider setting and confirm the same output. |
| DISTRHO **3BandEQ** 1.0.0, LGPL v3, independent effect | VST3, CLAP, LV2, LADSPA on all three targets. | Use the native tarball or macOS universal DMG from [DPF-Plugins v1.7](https://github.com/DISTRHO/DPF-Plugins/releases/tag/v1.7). If the selected format is missing, build the [pinned source](https://github.com/DISTRHO/DPF-Plugins/tree/v1.7/plugins/3BandEQ) with the corresponding target and LV2 metadata generation as above, using the release's vendored `dpf/`. For a steady stereo tone with neutral EQ bands, changing Master from 0 to −6 dB should scale amplitude by about 0.501. |
| Brummer **Rumor** 0.1.3, GPL-2.0-or-later, independent effect | AU on macOS arm64. | Obtain the universal DMG from [ToneTwistPlugs v0.8](https://github.com/brummer10/ToneTwistPlugs/releases/tag/v0.8). Stage `rumor.component` in the test user's Components directory and confirm its arm64 slice. On a steady mono tone with fixed Intensity, raising Level from 0.3 to 0.7 should raise settled RMS. [Plugin source](https://github.com/brummer10/ToneTwistPlugs/tree/v0.8/plugins/Rumor) |
| reincore **MegaGrit** v2.0, [MIT](https://github.com/reincore/megagrit-jsfx/blob/main/LICENSE), independent effect | JSFX on all three targets. | Copy the [pinned ReaPack script](https://raw.githubusercontent.com/ReaTeam/JSFX/9ff4669c904ab09d2109007e66d3eb1ecafeae11/Distortion/reincore_MegaGrit.jsfx) into a fixture root. With Distortion Mix at 0 and Output Volume at 0.5, expect half the left input amplitude on both outputs. Use Test Gain to verify independent stereo processing. |

Keep third-party artifacts in disposable fixture directories. Preserve
upstream notices, including [DPF's per-format attribution](https://github.com/DISTRHO/DPF/blob/4238e1c7f0351bbe488d79f0899c540543ac7583/LICENSING.md).
Record the exact revision and artifact SHA-256, and confirm the native
architecture before a run. Use a deterministic impulse fixture
with known nonzero delay when the listed effect only exposes zero delay.
Add a minimal source fixture if the selected effects cannot exercise an
advertised capability. For opaque state, vary a value carried in that
state, verify a fresh instance restores it, and verify an explicit saved
parameter still takes precedence.

## Acceptance runs

Run each applicable fixture on native Linux x86_64, Linux aarch64 and macOS
arm64 as listed below. Use isolated config, socket, and fixture roots, plus an
isolated PipeWire node prefix on Linux. Use a disposable macOS user for AU
registration. Run adapter tests first, then use the service and UI with the
same fixture. Use a steady tone, distinct left/right signals, and impulses at
48 kHz. Include 1, 64, 480, and 1024-frame blocks and a split at a block
boundary. Exercise mono and stereo at the host level even if the independent
effect is only used in its native layout.

1. Discover each fixture by a default root and any supported override.
   Verify stable identity across rescans, advertised class filtering, and
   wrong-architecture and unsupported-layout rejection.
2. Load, edit from the effect card, and measure output against the fixture's
   expected result. Verify bypass and re-enable with impulses when the effect
   reports latency. Check continuity through a downstream working effect.
3. Save, restart or reload, export, and reimport a profile. Check audible
   settings and serialized data, including an unavailable effect, then
   restore the fixture and load it again. Use original 0.6.1 VST3/JSFX profiles
   for compatibility qualification.
4. Rescan with a valid effect and a malformed candidate or a test helper that
   fails or times out. Verify that the good entries remain visible, the
   failure is reported, and the live chain keeps processing. Exercise a
   failed load separately and verify that the downstream effect still works.

### Reproducible test record

Record one result per `(format, target, fixture, scenario)` using these fields:

- **Build**: Otozane git revision or packaged artifact + SHA-256
- **Target**: OS, OS version, CPU architecture
- **Fixture**: plugin name, version/revision, format, artifact SHA-256, confirmed native architecture
- **Environment**: discovery root/override, isolated config/socket (and `OTOZANE_NODE_PREFIX` on Linux), exact command
- **Signal**: 48 kHz, channel count (mono/stereo), block sizes (`1`, `64`, `480`, `1024`, split boundary)
- **Result**: `Verified`, `Failed`, or `Pending` (missing dependencies, skipped test bodies, and unavailable hardware are `Pending`; every `Failed` or `Pending` entry must state a reason)
- **Observed vs expected**: measured signal/latency/state or exact error string, plus evidence link (CI run, test log, or issue comment)
- **Virtual microphone runs (when applicable)**: input device, audio backend, recording app, and app version

### Acceptance matrix

| Format | Linux x86_64 | Linux aarch64 | macOS arm64 |
| --- | --- | --- | --- |
| VST3 | **Pending** — full target matrix not yet run; existing LSP integration test available. | **Pending** — native DPF Parameters and Latency **Verified** in-process (`vst3_fixture`); full matrix, independent effect, and service/UI/virtual-mic checks pending. | **Pending** — native DPF Parameters and Latency **Verified** in-process (`vst3_fixture`); audio-app, independent effect, and full matrix checks pending in [#37](https://github.com/binido/Otozane/issues/37). |
| CLAP | **Pending** — adapter not yet implemented and target matrix not run. | **Pending** — adapter not yet implemented and target matrix not run. | **Pending** — adapter not yet implemented and target matrix not run. |
| AU | Out of scope (macOS format). | Out of scope (macOS format). | **Pending** — adapter not yet implemented and target matrix not run. |
| LV2 | **Pending** — adapter not yet implemented and target matrix not run. | **Pending** — adapter not yet implemented and target matrix not run. | **Pending** — adapter not yet implemented and target matrix not run. |
| LADSPA | **Pending** — adapter not yet implemented and target matrix not run. | **Pending** — adapter not yet implemented and target matrix not run. | **Pending** — adapter not yet implemented and target matrix not run. |
| JSFX | **Pending** — target matrix not yet run on Linux x86_64. | **Pending** — target matrix not yet run on Linux aarch64. | **Pending** — in-process Test Gain discovery, mono/stereo DSP, and state restore **Verified**; independent effect (MegaGrit), service/UI, and virtual-mic checks pending. |
| VST2 | **Pending** — blocked by distribution decision in [#46](https://github.com/binido/Otozane/issues/46). | **Pending** — blocked by distribution decision in [#46](https://github.com/binido/Otozane/issues/46). | **Pending** — blocked by distribution decision in [#46](https://github.com/binido/Otozane/issues/46). |

Baseline evidence on 2026-12-02 at Otozane `77f37e6`, macOS 27.2.1 arm64:
`cargo test --locked -p otozane-plugins -- --nocapture` with ysfx linked ran
six unit and eight JSFX integration tests successfully. The LSP test body
skipped because its Linux bundle was absent. No failing runtime cases were
observed in that run. Use the format issues in [#70](https://github.com/binido/Otozane/issues/70)
to record the full matrix.

The Parameters recipe built VST3, CLAP, AU, LV2 and LADSPA on macOS arm64
on the same date. The binaries were inspected for architecture and the LV2
metadata was generated. Host loading and the Linux builds remain pending.

On 2026-12-04, the macOS arm64 and Debian 12 aarch64 DPF VST3 tests measured
lossless stereo pass-through, switch restoration, and a 48,000-frame mono impulse delay.
`scripts/build-test-vst3.sh` builds both pinned DPF bundles.
`OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --release --locked -p otozane-plugins --test vst3_fixture`
runs the checks. The recorded verification covers the host library tests.
