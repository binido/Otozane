# Architecture

Otozane separates audio processing from the desktop interface into two binaries backed by six workspace crates. Real-time DSP runs lock-free inside the audio service (`otozaned`), while the desktop client (`otozane`) communicates exclusively over a local Unix socket.

## Workspace layout

```mermaid
flowchart LR
    UI["otozane-ui (otozane binary)"]
    SVC["otozane-service (otozaned binary)"]
    CORE["otozane-core (engine, DSP, config, IPC)"]
    PW["otozane-pipewire (Linux)"]
    CA["otozane-coreaudio (macOS)"]
    PLG["otozane-plugins (VST3, CLAP, AU, LV2, LADSPA, JSFX)"]

    UI -->|Unix socket JSON| SVC
    UI --> CORE
    SVC --> CORE
    SVC --> PLG
    SVC -->|Linux| PW
    SVC -->|macOS| CA
    PW --> CORE
    CA --> CORE
    PLG --> CORE
```

| Crate | Responsibility |
| --- | --- |
| `otozane-core` | Platform-independent DSP engine (`Engine` / `Controller`), built-in effects, RNNoise and Hush FFI, shared `backend` helpers (`auto_input`, ring helpers, counters), `config`/`Profile`/`Settings` types, and the Unix-socket IPC protocol. |
| `otozane-pipewire` | Linux PipeWire/WirePlumber backend: device discovery, capture stream, client-linked playback feed into `Otozane Microphone`, and `Otozane Monitor`. Compiles empty on non-Linux targets. |
| `otozane-coreaudio` | macOS Core Audio backend: HAL device polling and property watches, windowed-sinc capture resampling, clock-matched playback into `Otozane.driver`, and default-output monitoring. Compiles empty on non-macOS targets. |
| `otozane-plugins` | Native plugin discovery and real-time hosting for VST3, CLAP, LV2, LADSPA 1.1, JSFX (ysfx), and macOS Audio Units (AUv2). |
| `otozane-service` | `otozaned` daemon: owns `Controller`, platform backend, `Store` persistence, plugin scanner helpers, active `PluginControl` handles, and the IPC server. |
| `otozane-ui` | `otozane` egui/eframe desktop client: background IPC polling thread, monochrome Material 3 theme, tray/menu bar integration, GitHub release checker, and macOS HAL driver installer. |

## Linux audio path (PipeWire)

```mermaid
flowchart LR
    MIC["Physical mic node"] --> CAP["otozane_capture (pw_stream in)"]
    CAP --> ENG["Engine::process (48 kHz)"]
    ENG --> RING["SPSC output ring (rtrb)"]
    RING --> OUT["otozane_output (pw_stream out)"]
    OUT -->|client-owned link| VMIC["otozane_microphone (null-audio-sink, Audio/Source/Virtual)"]
    VMIC --> APPS["Recording apps"]
    ENG -.->|when monitoring| MRING["SPSC monitor ring"]
    MRING -.-> MON["otozane_monitor (Otozane Monitor)"]
    MON -.-> SPK["Default output"]
```

- **Capture stream (`otozane_capture`)**: Targets the selected node explicitly by `node.name` with `node.dont-fallback`, `node.dont-reconnect`, and `node.dont-move`. WirePlumber cannot fall back to the default source (which may be **Otozane Microphone**) and session tools such as EasyEffects cannot move the stream. Requests `node.latency = 1024/48000` so the graph quantum stays within one engine block (required by Hush's frame budget). `Engine::process_interleaved` runs directly inside this capture callback.
- **Virtual microphone (`otozane_microphone`)**: Created as a `support.null-audio-sink` adapter on its own PipeWire connection with `media.class = Audio/Source/Virtual` and `object.linger = false`.
  - When **Stop processing on close** is enabled and `Shutdown` arrives, `otozaned` releases capture, output, monitor, and the effect chain and enters `State::Holding`, keeping only the PipeWire virtual node and IPC listener alive so existing recording apps stay connected and receive digital silence until `Start` arrives.
  - Because the node is client-owned, PipeWire removes it automatically if `otozaned` exits or crashes. While `Holding`, the service checks once per second whether its executable still exists on disk so package removal also releases the node cleanly.
- **Output stream (`otozane_output`)**: Not autoconnected; the backend creates client-owned links from `otozane_output` to `otozane_microphone` because WirePlumber does not auto-link playback streams into source nodes.
- **Decoupling and drift**: A 24,000-frame stereo lock-free `rtrb` ring decouples capture and playback quanta. `pull_stereo` discards stale backlog beyond one playback buffer plus one capture quantum (with a 256-frame margin) so latency stays bounded after idle periods without resampling.
- **Monitor stream (`otozane_monitor`)**: Created only while **Listen to myself** is on. The capture callback copies processed audio into a second ring when `monitor_on` is true; WirePlumber routes `Otozane Monitor` to the default output and tracks output switches. Always starts off on service launch.
- **Device discovery and Automatic mode**: Uses the PipeWire registry and `default` metadata (`default.audio.source`). **Otozane Microphone** is never listed and is rejected by `SetInput`. `auto_input` picks the system default only if physical, else the last physical default seen while running, else the first physical device. Unplugged devices tear down capture and resume automatically when `node.name` reappears. Lost PipeWire connections retry every second.

## macOS audio path (Core Audio)

```mermaid
flowchart LR
    MIC["Physical mic (device rate)"] --> CPALIN["cpal input stream"]
    CPALIN --> RESAMP["Windowed-sinc resampler → 48 kHz"]
    RESAMP --> ENG["Engine::process (48 kHz)"]
    ENG --> RING["SPSC output ring (rtrb)"]
    RING --> PLAY["Clock-matched playback (±1000 ppm)"]
    PLAY --> DRV["Otozane.driver (Core Audio HAL loopback)"]
    DRV --> APPS["Recording apps"]
    ENG -.->|when monitoring| MRING["SPSC monitor ring"]
    MRING -.-> MON["Default output stream"]
```

- **Virtual microphone HAL driver (`packaging/macos/driver/Driver.cpp`)**: Built on pinned libASPL (`v3.1.2`) by `scripts/build-driver.sh` and installed into `/Library/Audio/Plug-Ins/HAL/Otozane.driver`.
  - Publishes one device (`OtozaneMicrophone_UID`, 48 kHz, stereo, 32-bit float, 64-frame safety offset, `EnableMixing = false`) that can be the default input but refuses default-output status.
  - Accepts writes in `Loopback::OnWriteClientOutput` only when `client->GetBundleID() == "io.github.binido.otozane.service"` and `channelCount == 2`. `crates/otozane-service/build.rs` embeds `packaging/macos/otozaned-Info.plist` into `otozaned`'s `__TEXT,__info_plist` section so both the bundle ID and `NSMicrophoneUsageDescription` are present even when launched directly by `launchd`. This bundle-ID string check prevents accidental audio leakage from other apps; it is not cryptographic client authentication.
  - Uses a 32,768-frame sample-time-indexed ring. Short write gaps (up to 4,096 frames / ~85 ms) are zero-filled in place so readers preserve valid preceding audio; larger gaps, stop/restart, or new I/O epochs (`OnStartIO`) reset the active run so readers receive digital silence when `otozaned` is stopped.
- **HAL polling, reconfiguration watches, and App Nap**:
  - Input devices are polled once per second directly via Core Audio HAL properties without enumerating all format ranges. Virtual and aggregate transport types are marked `is_virtual = true` so **Automatic** skips them.
  - Active streams attach Core Audio property watches (`DeviceHasChanged`, `IOStoppedAbnormally`, `Streams`, `StreamConfiguration`, `BufferFrameSize`) backed by process-lifetime atomic slots.
  - Output and monitor streams rebuild after a **500 ms** settle window (`RECONFIG_DEBOUNCE`). Capture streams use a **1,500 ms** settle window (`CAPTURE_RECONFIG_DEBOUNCE`) and wait while **Otozane Microphone** is reconfiguring so Voice Processing (`VPAU`) aggregate attach/detach finishes releasing `AudioDeviceDuck` on duplex interfaces instead of latching capture at ~−30 dB.
  - While capture is active, the backend holds an `NSProcessInfo` latency-critical activity (still permitting idle sleep) to prevent App Nap and timer coalescing during quiet stretches.
- **Capture and resampling**: Opens the physical input at its default rate or the user's preferred `input_sample_rate` (`44.1 kHz` or `48 kHz`, falling back to device default if unsupported), takes the first two channels (duplicating mono), and converts to 48 kHz in chunks of up to 1,024 input frames using a stateful windowed-sinc filter (passthrough at 48 kHz). Switching mono/stereo chains keeps the capture stream open.
- **Clock-matched virtual microphone playback (`playback.rs`)**: Waits for the first capture quantum plus one playback buffer, `max(capture, playback)`, and **384 frames (8 ms)** of jitter headroom before priming or recovering. Smooths ring fill with a 2-second time constant and adjusts stereo interpolation ratio by up to **±1000 ppm** to match independent hardware and virtual clocks. Applies a **128-frame (2.7 ms)** fade ramp on underruns, recovery, and stale-audio trims while retaining the learned clock ratio across transient trims.
- **Monitor**: Drains the monitor ring to the system default output at the output's nominal rate, discarding stale audio beyond one monitor buffer plus one capture buffer plus 256 frames. Recreates when default output changes and skips if the default output is **Otozane Microphone**.
- **HAL driver staging and rollback (`crates/otozane-ui/src/driver.rs`)**:
  1. Pre-flight validation (unprivileged) checks `Info.plist` (`io.github.binido.otozane.driver`, executable `Otozane`, package type `BNDL`, non-empty version), `arm64` Mach-O slice via `lipo -archs`, and `codesign --verify --deep --strict`.
  2. Privileged install (`osascript`) copies via `ditto --norsrc` into a temporary directory under `/Library/Audio/Plug-Ins/.otozane-driver-stage.XXXXXX`, enforces `root:wheel` and `u-s,g-s,go-w`, and re-verifies before touching `HAL/`.
  3. On reinstall, backs up the existing driver inside the stage directory before moving the new bundle into place and restarting `coreaudiod`. On failure, automatically restores the backup; if restoration fails, preserves the staging directory and reports the backup path to the UI.

## Real-time engine model

`otozane_core::engine::new` returns a lock-free pair:

- **`Engine` (audio callback thread)**: Processes interleaved `f32` at 48 kHz (1 or 2 channels), splitting host buffers into internal blocks of up to **1,024 frames** using preallocated planar buffers.
- **`Controller` (service main thread)**: Instantiates effects/plugins and sends new chains to `Engine`.

### Real-time invariants

- **No allocation or deallocation on the audio thread**: `Controller` sends boxed `Chain` updates over a 4-slot `rtrb` SPSC queue (`outgoing` → `incoming`). Slots matching `(id, kind, plugin)` are moved out of the previous chain into the new chain in place so DSP state survives reorders without recreating processors. The replaced `Chain` is pushed to a return `garbage` queue and freed off-thread by `Controller::collect_garbage()`. `Engine` refuses to accept a new chain if `garbage` is full, guaranteeing nothing is ever dropped in the callback.
- **No blocking locks**: Parameters, enable flags, latency, and meters use `AtomicF32` / `AtomicBool` / `AtomicU32` / `AtomicU64`. The audio callback only calls `try_lock()` on the backend's `RtState` mutex.
- **No I/O or logging**: Callback diagnostics increment atomic counters only.
- **Idle pumping**: When no capture callback runs for a full period, the backend loop pumps `Engine::pump()` every 100 ms so pending chain updates still apply.
- **Sample sanitization**: At input entry and after every chain slot, non-finite samples (`NaN`/`Inf`) are zeroed and finite samples are clamped to `±1.0e6` so a misbehaving plugin cannot poison downstream biquad or dynamics state.

### Click prevention and latency-aligned bypass

- Every slot maintains a per-channel `Delay` line equal to `processor.latency()` primed continuously so dry audio stays time-aligned with wet output.
- Toggling enable/disable crossfades over **480 frames (10 ms)** between processed and delayed dry audio.
- A fully bypassed slot skips `processor.process()` (zero CPU) and sets `warmup = latency`. On re-enable, the slot stays dry for `latency` frames before fading in so stale pre-bypass buffers are never heard.
- When removing an enabled effect, `Service` disables it and waits **25 ms** (`FADE_OUT_WAIT`, covering a full 1,024-frame block plus margin) before swapping the chain.
- Gain ramps linearly per block; dynamics smooth gain per sample; EQ clears biquad state when a band turns off.

## Built-in DSP and Hush worker

Built-in effects implement `effects::Processor` (`process`, `latency`, `meter`) and declare static `ParamSpec` metadata from which the UI renders controls automatically (Equalizer adds an interactive response plot).

Each equalizer taps aligned dry and processed frames into a preallocated 4096-frame SPSC queue. The callback skips frames when full. The first request, a request after more than 200 ms without polling, or a request with an empty or full queue clears the analysis history and returns no bins. Otherwise the controller analyzes the latest 2048 frames with a Hann window and takes the larger channel magnitude per bin. Only levels cross IPC. The desktop client requests data for visible plots with at least one spectrum enabled.

### Hush architecture (`crates/otozane-core/src/effects/hush.rs`)

- **Runtime loading**: `libweya_nc.{so,dylib}` and `advanced_dfnet16k_model_best_onnx.tar.gz` are loaded once per process via `libloading` on the controller thread (failed loads are not cached). Each channel gets its own session.
- **Dedicated worker thread**: Because `weya_nc_process_frame` allocates tensors per call, inference runs off the audio thread on a named `hush` thread (configured with `QOS_CLASS_USER_INTERACTIVE` on macOS to prevent efficiency-core throttling during quiet intervals).
- **Resampling and fixed latency**: Audio is decimated 48 → 16 kHz and interpolated 16 → 48 kHz using a stateful 127-tap linear-phase windowed-sinc low-pass filter (7.6 kHz cutoff, Blackman window, polyphase upsampling). The audio thread exchanges sequenced 160-sample (10 ms) frames over 8-frame `rtrb` rings with a 345-sample (16 kHz) worker budget (> 1,024 frames at 48 kHz). Total constant latency is `3 × (160 + 345 + 160) + 124 = 2,119 frames (~44.1 ms)`.
- **Missed deadlines and live controls**: Late frames are discarded and crossfaded over 48 samples (`FALLBACK_FADE`) to latency-aligned dry audio without shifting latency. Attenuation limit and mix are computed live against the aligned dry signal (preserving > 8 kHz content in the dry blend). Note that `libweya_nc` is compiled with `panic = "abort"`, so an internal panic terminates `otozaned`.

## Service, persistence, and IPC

- `otozaned` runs a bounded 64-slot `CommandSender` queue from per-connection socket reader threads to the service main thread, which owns `Controller`, `PluginControl`, `Store`, and teardown.
- On every 100 ms tick, the service frees retired chains/CLAP leases, polls plugin control callbacks, and flushes dirty settings/profiles atomically (`.toml.tmp` → `rename`).
- Unreadable `config.toml` or profile files are renamed to `.bak` rather than overwritten.
- Profile import/export file dialogs and filesystem reads/writes happen exclusively in `otozane`; `otozaned` only exchanges structured `Profile` JSON over IPC (`get_profile`, `import_profile`).

## Desktop UI and update architecture

- `otozane` runs an `eframe`/`egui` render loop using monochrome Material 3 styling, bundled Roboto fonts, and a Lucide icon subset (`scripts/icons.py`). Linux renders with `glow` (OpenGL, custom window chrome); macOS renders with `wgpu` (Metal, native window frame with full-size content view).
- A background `ServiceClient` thread polls `Status` at ~30 Hz and queues outbound IPC requests so frames never block. Local chain edits apply immediately with a **500 ms** edit-debounce window (preserved across active-profile renames and save-as operations) so sliders remain smooth.
- `update.rs` runs a background worker for HTTPS release checks (`update_release.rs`) and installation-channel detection (`update_linux.rs`, `update_macos.rs`). Under the 1.0 trust policy ([`update-trust-matrix.md`](update-trust-matrix.md)), `update_backend.rs` always returns `Action::ReleasePage { hint }` and fails closed on `stage()`, `apply()`, and `restart()`.

## Plugin hosting architecture

All six plugin formats implement `Processor` (audio thread) + `PluginControl` (service main thread) under `crates/otozane-plugins/src/` according to the [Native plugin host contract](plugin-host-contract.md).

### Discovery and scanner isolation

- File-based roots (`vst3`, `clap`, `lv2`, `ladspa`, `jsfx`) plus `plugin_dirs` are deduplicated per format using canonical paths.
- Every native candidate runs in a separate helper subprocess: `otozaned --scan <bundle>` (VST3) or `otozaned --scan-format clap|au|lv2|ladspa <target>`.
- Helpers isolate C `stdout` (`F_DUPFD_CLOEXEC` + `dup2` to `stderr`/`/dev/null`) so noisy plugins cannot corrupt JSON output. Parents enforce a **30 s** timeout, **1 MiB** stdout cap, and **250 ms** post-exit drain window (so stray descendants cannot stall a scan). On Linux, `PR_SET_PDEATHSIG(SIGKILL)` ensures helpers die immediately if `otozaned` terminates mid-scan.
- Results are cached atomically in `plugins-v5.json`; unreadable or incompatible caches trigger a fresh scan. Active chain instances are untouched during rescans.
- Loaded instances run **in-process** inside `otozaned` (no runtime crash isolation). Failed loads become `Passthrough` slots with the error reported via `Status.effects`, preserving saved `plugin`, `params`, and `state`.

### Per-format summary

| Format | Module(s) | Key implementation details |
| --- | --- | --- |
| **VST3** | `vst3.rs`, `vst3/{linux,macos,macho}.rs` | `vst3` COM bindings. Linux `Contents/<arch>-linux/*.so` (`ModuleEntry`/`ModuleExit`); macOS `CFBundleExecutable` with Mach-O host-slice validation (`bundleEntry`/`bundleExit` keeping `CFBundleRef` alive). Setup order: init → connect component/controller → bus arrangement → `setupProcessing` (realtime, f32, 1024) → restore state → `setActive`. Preallocated parameter queues (64 output IDs × 64 points per block, outputs discarded after block). |
| **CLAP** | `clap.rs`, `clap/{audio,module,stream}.rs` | `clap-sys` bindings. Main thread owns module/host/instance; audio processor holds preallocated planar buffers and a retired-instance lease. Sends parameter edits as block-start events. Handles mono↔stereo channel adaptation (average/duplicate). Main thread polls requested plugin callbacks and destroys instances after audio lease retirement. |
| **Audio Units (AUv2)** | `au.rs`, `au/{audio,macos}.rs` | macOS only. Enumerates synchronous `aufx` components from `AudioComponent` registry (excludes AUv3 & async). Validates bundle executable Mach-O slice when locatable. Uses render-callback non-interleaved `f32` I/O, `ClassInfo` binary plist state, and `scope:element:id` parameter keys. |
| **LV2** | `lv2.rs`, `lv2/{audio,ffi,metadata,module,turtle}.rs` | Custom Turtle parser indexing RDF subjects in document order; skips vocabulary-only bundles. Validates binaries stay inside bundle (or on Linux, direct root-owned symlink under `/usr/lib/lv2` to non-writable root-owned `.so` under `/usr/lib`, supporting Calf). Supports portable LV2 State extension, `urid:map`/`unmap`, `buf-size` options, and latency port probing. |
| **LADSPA 1.1** | `ladspa.rs`, `ladspa/{audio,ffi,module}.rs` | Statically validates ELF/Mach-O binary and exported `ladspa_descriptor` symbol before `dlopen`. Identifies plugins by decimal `UniqueID`, control inputs by decimal port index (mapping range/default/log/integer/toggle/sample-rate hints). Separate input/output buffers honor `LADSPA_PROPERTY_INPLACE_BROKEN`. Probes optional `latency`/`_latency` control output port off-callback. |
| **JSFX** | `jsfx.rs` + `build.rs` | Static `ysfx` built via CMake with graphics disabled and tracked source-budget patches (1 MiB/file, 8 MiB/load, non-regular file rejection). Metadata scanned in-process up to 4 levels deep without executing scripts. Compiles on load, runs `@init`, restores sliders + `@serialize` state, runs an empty block to read `pdc_delay`. Instance sits behind a mutex that the audio callback `try_lock`s (passing dry on contention during state saves). |
