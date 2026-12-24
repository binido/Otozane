# Architecture

## Crates

```
otozane-core       platform-independent: engine, effects, config, IPC protocol
otozane-pipewire   Linux backend (depends on core)
otozane-coreaudio  macOS backend (depends on core)
otozane-service    otozaned binary (core + the backend for the target OS)
otozane-plugins    third-party plugin hosting (VST3, JSFX)
otozane-ui         otozane binary (core only; talks to the service over IPC)
```

`otozane-core` has no Linux- or GUI-specific code apart from the Unix-socket
client helper. Both backends share its `backend` module: device and status
types, the "Automatic" input rule and the stereo ring helpers. Each backend
crate compiles to nothing on the other OS.

## Audio path (Linux)

```
 mic node ──► otozane_capture ─┐                       ┌─► otozane_output ──► otozane_microphone ──► apps
             (pw_stream, in)   │  Engine::process      │   (pw_stream, out)   (null-audio-sink,
                               └─► SPSC ring buffer ───┘                       Audio/Source/Virtual)
```

- **Capture stream** targets the selected node by `node.name` with
  `node.dont-fallback`, `node.dont-reconnect` and `node.dont-move`, so
  WirePlumber never falls back to the default source (which might be our own
  virtual microphone) and tools that retarget streams through metadata
  (e.g. EasyEffects) cannot move it. The engine runs inside this stream's
  real-time process callback.
- **Virtual microphone** is a `support.null-audio-sink` adapter on its own
  PipeWire connection with `media.class = Audio/Source/Virtual` and
  `object.linger = false`. With stop on close enabled, `Shutdown` releases
  the capture, playback, monitor and effect chain. The service keeps only the
  node and IPC listener. `Start` rebuilds processing and links it to the same
  node. Existing recording links stay attached and receive silence in between.
  The node remains client-owned so PipeWire removes it on process exit or
  crash. The holder checks once a second for removal of its executable so an
  uninstall also releases the node. This keeps the node ID through option
  changes and needs no persistent PipeWire configuration or session cleanup.
- The capture stream requests `node.latency = 1024/48000`, so the graph
  quantum stays at or below one engine block (see Hush below).
- **Output stream** is not autoconnected; the backend links its ports to the
  virtual microphone's input ports itself (client-owned links), because
  WirePlumber will not link a playback stream into a source node.
- The two sides can run on different graph drivers (and quanta). A lock-free
  ring buffer decouples them. The playback side discards stale audio beyond
  one capture quantum, so latency stays bounded after idle periods or clock
  drift. There is no resampling; drift is corrected by dropping frames.
- **Monitor stream** (`Otozane Monitor`) exists only while "Listen to myself"
  is on. The capture callback copies its processed output into a second ring,
  which this autoconnected playback stream drains with the same stale-audio
  rule; WirePlumber routes it to the default output and follows changes. The
  capture side writes to that ring only while the stream exists. Not saved:
  the service always starts with monitoring off.
- "Automatic" input follows the system default source (the `default`
  metadata's `default.audio.source`), switching live when it changes. A virtual
  default (our own microphone, EasyEffects' output) is skipped: the last
  physical default seen while running is kept, else the first physical device.
- Device discovery uses the registry. Our own virtual microphone is never
  listed, and the service rejects it as an input. When the selected device
  disappears the capture stream is destroyed; it is recreated when a node with
  the same `node.name` appears again.
- If the PipeWire connection is lost, the backend thread reconnects every second.

## Audio path (macOS)

```
 microphone ──► cpal input stream ──► resample to 48 kHz ──► Engine::process ──► SPSC ring ──► cpal output stream ──► Otozane Microphone ──► apps
                (device rate)                                                                    (48 kHz, stereo)
```

- **Virtual microphone driver.** `packaging/macos/driver` is a Core Audio
  server plug-in built on libASPL (`scripts/build-driver.sh`). It publishes one
  device, Otozane Microphone (UID `OtozaneMicrophone_UID`, 48 kHz, stereo,
  float, 64-frame safety offset), with an output and an input stream joined by a
  ring indexed by device sample time. Writes are accepted only from the client
  with bundle id `io.github.binido.otozane.service` (otozaned's embedded
  Info.plist), so no other app can leak into the microphone. Short write gaps
  (up to 4096 frames) are zero-filled in place so readers keep valid frames
  written before a missed cycle; larger gaps or clock resets start a new run and
  reads outside the current run return silence, so a stopped service leaves no
  stale audio. The device can be the default input but not the default output.
  The app installs it into `/Library/Audio/Plug-Ins/HAL` with an administrator
  prompt and restarts coreaudiod. The backend finds the device by UID and never
  lists it as an input.
- **Devices are polled once a second** directly through Core Audio HAL
  properties (ids are Core Audio device UIDs, transport type marks virtual and
  aggregate devices so "Automatic" skips them) without querying every device's
  format ranges on each poll. A stream whose error callback fired (device
  unplugged or sample rate invalidated) is dropped and recreated on the next
  100 ms tick. Each active stream also attaches a Core Audio property watch
  (`DeviceHasChanged`, `IOStoppedAbnormally`, `Streams`, `StreamConfiguration`,
  `BufferFrameSize`) backed by a process-lifetime atomic slot; after a 500 ms
  settle window following HAL reconfiguration bursts (such as Voice Processing
  aggregate attach/detach), the affected stream is cleanly rebuilt without
  downgrading a user's preferred input sample rate. While capture is active, the
  backend holds an `NSProcessInfo` latency-critical activity (allowing idle
  system sleep) to prevent App Nap and timer coalescing during prolonged
  silence.
- **Capture** opens the device at its default rate or the user's preferred
  input sample rate (`Auto`, `44.1 kHz`, or `48 kHz`, falling back to the
  device default when unsupported), takes the first two channels (duplicates a
  mono input), and converts to 48 kHz in steps of up to 1024 input frames. The
  windowed-sinc filter suppresses spectral images and aliasing. Its coefficients
  are prepared before the stream starts, and its history is retained across
  callbacks. At 48 kHz the input passes through directly. The engine selects the
  left channel for a mono chain. Switching the chain format keeps the stream
  open.
- **Virtual microphone playback** waits for the first capture quantum to be
  published and for one playback buffer plus `max(capture, playback)` plus
  384 frames (8 ms) of jitter headroom before starting or recovering. The queue
  fill is smoothed with a two-second time constant and adjusts the stereo
  interpolation ratio by up to ±1000 ppm to match the independent clocks. A
  128-frame ramp (2.7 ms) fades to silence on underruns and blends back in on
  recovery or stale-audio skips, preserving the learned clock ratio across
  transient stale trims.
  The underrun counter includes recovery time, and the skipped-frame counter
  reports latency trims. Stopping capture clears queued audio, resets the
  published capture quantum, and emits digital silence. A stream replacement
  resets the playback timing state.
- **Monitor** plays the monitor ring to the system default output at that
  device's rate. It uses the nominal rate ratio and discards stale audio beyond
  one monitor buffer plus one capture buffer, with a 256-frame margin. It is
  recreated when the default output changes and skipped while the default
  output is Otozane Microphone.
- **Microphone permission.** `Otozane.app` declares `NSMicrophoneUsageDescription`.
  `otozaned` embeds its own Info.plist (`__TEXT,__info_plist`, see
  `crates/otozane-service/build.rs`) for when launchd starts it, macOS then
  attributes access to the app bundle.
- **Login start** is a launchd agent in `~/Library/LaunchAgents`, restarted
  by launchd after a crash but not after a clean exit.

## Real-time model

`engine::new` returns a pair:

- `Engine` (audio thread): processes interleaved `f32` at 48 kHz, 1 or 2
  channels, in internal blocks of up to 1024 frames with preallocated buffers.
- `Controller` (normal thread): builds effect instances and sends them over.

Rules followed on the audio thread:

- **No allocation or deallocation.** A new chain arrives as a boxed `Chain`
  through an `rtrb` SPSC queue. Effects that keep the same id and kind are
  *moved* from the old chain into the new one (their state survives
  reordering). The old chain is pushed back through a second queue and freed
  by the controller. A new chain is only accepted when the return queue has
  room, so nothing is ever dropped on the audio thread.
- **No blocking locks.** Parameters, enable flags and meters are atomics
  (`AtomicF32`). The backend shares the engine with its main loop through a
  mutex that the audio callback only `try_lock`s; it is uncontended in normal
  operation because only one capture stream exists at a time.
- **No I/O or logging.** Diagnostics are atomic counters read by the service.
- When no capture callback runs (no device), the main loop "pumps" the engine
  with empty blocks every 100 ms so chain updates are still applied. It only
  does so after the callback has been idle for a full period.

### Click prevention

- Each chain slot crossfades between processed and dry signal over 10 ms when
  enabled/disabled. The dry path is delayed by the effect's latency, so
  bypassing RNNoise or the limiter does not shift audio in time.
- A fully bypassed effect is not processed. When it is re-enabled, the slot
  stays dry for the effect's latency before fading in, so audio left in the
  effect's buffers from before the bypass is never heard.
- Effects that are removed are faded out (disabled, then removed 25 ms later,
  covering a full 1024-frame audio block plus scheduling margin).
- Gain ramps per block; dynamics effects smooth their gain per sample.
- Reordering is applied instantly and can produce a small discontinuity.

### Latency

Reported in Settings → Diagnostics: capture quantum + effect latency
(RNNoise 480 frames, Hush 2119 frames, limiter 240 frames) + audio queued
between streams.

## Effects

All effects implement `effects::Processor` (`process`, `latency`, `meter`) and
declare parameters as static `ParamSpec`s (key, range, default, unit, kind).
The UI renders controls from these specs, so adding an effect needs no UI code
(the equalizer has a custom editor for its response curve).

| Effect | Notes |
|--------|-------|
| RNNoise | FFI to system `librnnoise`; 480-sample frames, one frame latency regardless of host block size; wet/dry mix; optional VAD gate with grace period |
| Hush | FFI to the official `libweya_nc` (DeepFilterNet-based, 16 kHz), loaded at runtime; suppresses noise and competing speakers; attenuation limit, wet/dry mix; see below |
| Gain | ±36 dB, per-block ramp |
| Noise gate | Linked peak detector, hysteresis, hold, attack/release, range |
| Equalizer | 5 RBJ biquad bands (peak, shelves, low/high pass); coefficients recomputed only on change |
| Compressor | Feed-forward, soft knee, log-domain attack/release, makeup |
| Limiter | 5 ms lookahead, hold, release, final clamp to the ceiling |

### Hush

Hush (Weya AI) is a DeepFilterNet3 model fine-tuned to keep one speaker and
suppress background noise and other voices. Otozane uses the project's own C
library, `libweya_nc`, built from the pinned Hush sources by
`scripts/build-hush.sh`, and its `advanced_dfnet16k` model bundle.

- **Loading.** `EffectKind::create` loads the library with `libloading` and
  the model once per process (on the controller thread), then creates one
  session per channel. The files are looked up in `$OTOZANE_HUSH_DIR`,
  `<binary dir>/../lib/otozane/hush` (packages, `~/.local` installs),
  `<binary dir>/../Resources/hush` (the macOS app bundle) and
  `third_party/hush` in the source tree (development). If they are missing or
  fail to load, the slot becomes a pass-through with the error on its card;
  its parameters are kept in the profile. A failed load is not cached.
- **Worker thread.** `weya_nc_process_frame` allocates on every call (tract
  creates tensors per run), so it never runs on the audio thread. The audio
  thread sends 10 ms frames (160 samples at 16 kHz) to a `hush` worker thread
  through an `rtrb` queue, wakes it with `Thread::unpark`, and reads finished
  frames from a second queue. Frames carry sequence numbers; a frame that has
  not come back when it is due is played dry (the effect's own latency-aligned
  dry signal) and its late result is dropped, so latency never changes.
- **Budget.** A frame completed during one host callback can only be used in a
  later one, so results are read 345 samples at 16 kHz (1035 at 48 kHz) after
  the frame is complete: more than one 1024-frame quantum. This is why the
  capture stream caps the quantum at 1024. With larger forced quanta Hush
  falls back to dry audio for the frames that miss the deadline.
- **Resampling.** 48 kHz to 16 kHz and back with a 127-tap linear-phase
  windowed-sinc low-pass (7.6 kHz, Blackman), polyphase on the way up, with
  state kept across callbacks. The library's own resampler is not used: it
  interpolates each frame on its own (linear, endpoints stretched), which is
  not continuous across frames.
- **Latency** is constant: 3 × (160 frame + 345 budget + 160 model STFT delay)
  + 124 filter delay = 2119 frames (44 ms). The 160-sample model delay was
  measured with the real model.
- **Channels.** Each channel has its own session (stereo costs twice the CPU).
- **Parameters.** Attenuation limit (dB, 100 = unlimited) and Mix. The
  library applies its attenuation limit as `enhanced * (1 - lim) + noisy * lim`
  with the noisy signal aligned to the output, and only at session creation.
  Otozane computes the same blend against its latency-aligned dry signal, so
  the limit changes live without recreating sessions (and the noisy part
  keeps its content above 8 kHz). Mix then scales the wet amount. The meter
  shows the model's estimate of the input's speech-to-noise ratio.
- **Failure modes.** `libweya_nc` is built with `panic = "abort"`: a panic
  inside it would stop the service (like a crashing plugin).

## Service and IPC

`otozaned` owns the engine and backend. It listens on
`$XDG_RUNTIME_DIR/otozane.sock` (mode 0600) and speaks newline-delimited JSON
(`protocol::Request` / `protocol::Response`). Requests over 1 MiB are rejected.
A second instance refuses to start: it takes an exclusive lock file beside the
socket and also checks whether the socket answers.
Connection threads read and write the socket. A bounded command queue sends
requests to the service main thread, which owns plugin control and teardown.

State is saved under `$XDG_CONFIG_HOME/otozane/`. Changes to the active
profile are written within 100 ms. Unparseable `config.toml` is moved to
`config.toml.bak` instead of being overwritten. Profile names are validated
before being used as file names.

Profile export and import go through the UI: it asks the service for a
profile (`get_profile`) and writes the TOML file the user picks in the system
file dialog, or reads a file and sends it (`import_profile`). The service never
reads or writes paths chosen by a client. An imported profile is stored under
the file name (with ` 2`, ` 3`... if taken) and is not activated. Plugin
entries keep their bundle paths; a plugin missing on this machine shows a load
error on its card.

## UI

`otozane` is an egui/eframe app. A background thread polls status at ~30 Hz and
forwards requests; the render loop never blocks on IPC and never processes
audio. Edits apply to a local copy immediately, and incoming status does not
overwrite it for 500 ms after the last edit, so sliders stay responsive.
**Stop processing when the window is closed** is stored in `config.toml`.
It starts the service on window launch and sends `Shutdown` before exiting
the UI process. It overrides both login-start settings. On macOS the service
exits and the installed HAL driver continues to provide the input device.

Updates live in `update.rs`. A background thread owns the update backend
(GitHub release checks plus channel detection, selected by
`platform_backend()`); the UI queues typed commands and reads a typed state, so
no network call blocks a frame. The automatic check preference and the last check
time are in `ui.toml`.

`update_backend.rs` implements that backend under the 1.0 trust policy
([`docs/update-trust-matrix.md`](docs/update-trust-matrix.md)).
`update_release.rs` fetches `/releases/latest` over HTTPS and compares tags
with the running version. `update_linux.rs` and `update_macos.rs` detect how
Otozane was installed and return `Action::ReleasePage { hint }` with
channel-specific manual update instructions (GitHub release page, `apt`,
`dnf`/`zypper`, AUR, or `scripts/install.sh` with rollback recovery). In-app
installation is disabled on all channels in 1.0: both the UI and backend
`stage`/`apply`/`restart` entry points fail closed without downloading assets
or mutating files. `SHA256SUMS` published in GitHub releases verifies transfer
integrity only, not cryptographic authenticity.

Styling is monochrome Material 3 (fixed palette, tonal surfaces, M3 controls), using
bundled Roboto and a Lucide icon font subset. egui's default fonts stay as
fallbacks for scripts Roboto lacks.

## Plugin hosting

The [1.0 plugin host contract](docs/plugin-host-contract.md) specifies how
formats integrate with discovery, the engine, and profiles. Its matrix
records qualification evidence for each target.

`otozane-plugins` hosts VST3 effects through the `vst3` bindings crate:
Linux `.vst3` bundles (`Contents/<arch>-linux/*.so`, `ModuleEntry`/`ModuleExit`)
and macOS `.vst3` bundles (`Contents/MacOS/<CFBundleExecutable>` resolved via
Core Foundation, thin/universal Mach-O host-slice validation before `dlopen`,
and `bundleEntry`/`bundleExit` with a `CFBundleRef` kept alive until after
teardown).

- **Scanning** looks in `~/.vst3`, `/usr/lib/vst3`, `/usr/local/lib/vst3` on
  Linux, `~/Library/Audio/Plug-Ins/VST3` and `/Library/Audio/Plug-Ins/VST3` on
  macOS, plus the `plugin_dirs` setting. Identical resolved bundle paths are
  deduplicated. Each bundle is scanned by a separate `otozaned --scan BUNDLE`
  process with a 30 s timeout. A crash or timeout discards every result from
  that bundle. The scanner continues with the remaining bundles. It omits
  successfully initialized VST3 classes with no audio output buses. Classes
  that fail creation or initialization stay listed so selecting them can
  show the load error.
  Results are stored in a versioned cache in the config directory. The
  service scans when that cache is absent and on request. On Linux, each
  native scanner requests SIGKILL if the spawning thread exits, including
  abrupt service termination. Normal cancellation still kills and reaps it.

- **LV2 metadata** is indexed by RDF subject in document order during discovery
  and instance setup. Vocabulary bundles without plugins do not produce errors.
  Binaries must resolve inside the bundle. Linux also accepts a direct root-owned
  symlink in a system bundle under `/usr/lib/lv2` to a regular file under
  `/usr/lib`. The bundle, resolved file and their ancestors must be root-owned
  and deny group and other writes. This supports shared libraries packaged
  separately from LV2 metadata, including Calf.
- **Instances run inside `otozaned`.** There is no crash isolation: a plugin
  that crashes during processing stops the service (PipeWire then removes the
  virtual microphone on Linux; on macOS the HAL driver outputs silence).
- A chain entry with `kind = "plugin"` names the plugin (format, bundle path,
  class id). The engine controller asks the service's factory to build it; a
  plugin that fails to load becomes a pass-through slot and the error is shown
  on its card.
- Setup order: initialize, connect component and controller, set bus
  arrangements (mono/stereo main bus, all buses active, aux inputs get
  silence), `setupProcessing` (realtime, 32-bit, 1024 frames), then restore
  state, then `setActive`. State is restored after `setupProcessing` because
  some plugins (LSP) divide by the sample rate in `setState`.
- **Parameters** are normalized 0..1 and keyed by VST3 parameter id. Values
  reach the plugin as one-point parameter queues per block, built in
  preallocated host objects (no allocation on the audio thread from our side;
  what the plugin does inside `process` is up to the plugin). Hidden,
  read-only and bypass parameters are not exposed; bypass uses the chain's
  crossfade. Plugin output changes use separate preallocated queues scoped to
  each block, with room for 64 parameter IDs and 64 points per queue. The host
  rejects additional IDs and points and discards output values after the block.
- **State** (component + controller) is stored hex-encoded in the profile and
  refreshed whenever the profile is saved.
- **Latency** is read when the plugin is activated (capped at one second).
  Later `restartComponent` latency changes are not applied yet.
- Controller calls (parameter text, state) run on the service main thread.

CLAP effects use the `clap-sys` bindings. The scanner validates the native
executable and probes audio layouts in a per-module `--scan-format clap`
helper. The main thread initializes the plugin, restores saved state, selects
a single mono or stereo input/output layout, applies saved parameters and
reads latency after activation. It also delivers requested main-thread callbacks.
The audio processor uses preallocated planar buffers and sends changed
parameters as block-start events keyed by CLAP parameter ID. A mono plugin
averages stereo input and duplicates its output. A stereo plugin in a mono
chain receives two copies of the input, then its outputs are averaged.
The main thread stops and destroys an instance after its audio lease is retired.

LADSPA 1.1 effects (`src/ladspa.rs` and `src/ladspa/{ffi,module,audio}.rs`) are
discovered from `~/.ladspa`, `/usr/local/lib/ladspa`, and `/usr/lib/ladspa`
(replaced by `LADSPA_PATH` when it contains at least one absolute path entry;
empty or relative-only values retain the standard roots), plus `plugin_dirs`,
skipping native plugin bundles. The scanner statically validates the ELF or
Mach-O binary and exported `ladspa_descriptor` symbol before `dlopen` in a
per-library `--scan-format ladspa` helper, identifies effects by decimal
`UniqueID`, and admits 1–2 channel audio effects. Control input ports are keyed
by decimal port index and mapped through LADSPA range, default, toggle,
integer, logarithmic, and sample-rate hints; read-only control outputs are
excluded from cards. Separate preallocated input and output buffers honor
`LADSPA_PROPERTY_INPLACE_BROKEN` and apply the same mono/stereo channel mapping
as CLAP and LV2. LADSPA has no standard opaque state API (profiles persist
explicit control values); when a plugin exposes a `latency` or `_latency`
control output port, initial latency is probed off the callback and capped at
one second (runtime latency changes while processing are deferred to #67).

JSFX scripts run through ysfx (`src/jsfx.rs`), built from `third_party/ysfx`
by `build.rs` as a static library with graphics off.

- **Scanning** walks `~/.config/REAPER/Effects` (on macOS
  `~/Library/Application Support/REAPER/Effects`) and the other plugin
  directories (four levels deep, skipping native plugin bundles) for `*.jsfx` and
  extensionless files with a `desc:` line. Scripts are only parsed (imports
  ignored), so this happens in the scanning thread, not in helper processes.
- On load the script is compiled to native code, then `@init` runs, then the
  saved state is restored, then an empty block runs `@slider` so `pdc_delay`
  can be read as latency. Compile errors from ysfx become the card error.
- **Parameters** are the visible, non-file sliders, normalized 0..1 and keyed
  `sliderN`; the processor maps them to the slider range and step.
- **Channels**: a stereo chain mixes to mono for a one-input script and copies
  a one-output result to both channels; a mono chain feeds both inputs of a
  stereo script and keeps its first output (scripts often process only `spl0`).
- **State** is the slider values plus the `@serialize` data. Saving runs
  script code, so the instance sits behind a mutex; the audio thread only
  `try_lock`s it and passes that block through dry when a save holds it.
