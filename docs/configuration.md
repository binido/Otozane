# Configuration, CLI, and Environment Reference

## File locations

Configuration directory resolution (`otozane_core::config::config_dir()`):

1. `$XDG_CONFIG_HOME/otozane/` when `XDG_CONFIG_HOME` is set to an absolute path (both Linux and macOS).
2. Otherwise `~/.config/otozane/` on Linux, or `~/Library/Application Support/Otozane/` on macOS.

| Path | Owner | Purpose |
| --- | --- | --- |
| `config.toml` | `otozaned` | Persistent audio service settings |
| `profiles/<name>.toml` | `otozaned` | Saved effect chains |
| `plugins-v5.json` | `otozaned` | Versioned plugin discovery cache |
| `ui.toml` | `otozane` | UI theme and update-check preferences |
| `ui.lock` | `otozane` | Lock file synchronizing `ui.toml` writes |
| `updates/` | `otozane` | Update failure logs and staging cleanup directory |

**IPC socket path (`otozane_core::protocol::socket_path()`):**

1. `$OTOZANE_SOCKET` if set.
2. Otherwise `$XDG_RUNTIME_DIR/otozane.sock` if `XDG_RUNTIME_DIR` is set.
3. Otherwise `<temp_dir>/otozane-<uid>.sock`.

An exclusive instance lock file sits beside the socket with the `.lock` extension (for example `otozane.lock`).

**Login startup entries (written only when enabled in Settings):**

- Linux service unit: `$XDG_CONFIG_HOME/systemd/user/otozane.service` (usually `~/.config/systemd/user/otozane.service`)
- Linux tray autostart: `$XDG_CONFIG_HOME/autostart/otozane.desktop`
- macOS launchd agent: `~/Library/LaunchAgents/io.github.binido.otozane.plist`

## `config.toml`

All keys are optional; omitted keys use defaults. Unparseable or unreadable `config.toml` files are moved aside to `config.toml.bak` rather than overwritten.

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `input_device` | `string` *(optional)* | omitted (`Automatic`) | PipeWire `node.name` or Core Audio device UID. Omit to follow the system default physical microphone. |
| `input_sample_rate` | `u32` *(optional)* | omitted (`Auto`) | Preferred physical input sample rate in Hz (`44100` or `48000`; macOS). Unsupported values fall back to device default. |
| `processing_enabled` | `bool` | `true` | `true` = **On**, `false` = **No effects**. |
| `stop_on_close` | `bool` | `false` | When `true`, opening `otozane` starts processing and closing the window stops processing. |
| `active_profile` | `string` | `"Default"` | Name of the active profile under `profiles/`. |
| `channels` | `u32` | `1` | Processing channel count: `1` (mono) or `2` (stereo). Clamped to `1..=2`. |
| `plugin_dirs` | `array<string>` | `[]` | Extra absolute directories scanned for VST3, CLAP, LV2, LADSPA, and JSFX plugins. |

Example:

```toml
input_device = "alsa_input.usb-Audient_iD4-00.analog-stereo"
processing_enabled = true
stop_on_close = false
active_profile = "Default"
channels = 1
plugin_dirs = ["/opt/audio/plugins"]
```

## Profile files (`profiles/<name>.toml`)

Profile names must be 1–64 bytes, non-empty after trimming, must not start with `.`, and must not contain `/`, `\`, or control characters. Unreadable or truncated (empty) active profiles are backed up to `<name>.toml.bak` before falling back to defaults.

A profile contains an ordered array of `[[chain]]` tables:

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `id` | `u64` | Yes | Stable unique ID within the chain (preserves DSP state on reorder). |
| `kind` | `string` | Yes | `"gain"`, `"rnnoise"`, `"hush"`, `"gate"`, `"equalizer"`, `"compressor"`, `"limiter"`, or `"plugin"`. |
| `enabled` | `bool` | No (default `true`) | `false` bypasses the effect. |
| `params` | `table<string, f32>` | No (default `{}`) | Built-in parameter keys (see [Built-in effects](effects.md)) or plugin parameter keys (normalized `0.0..=1.0`). Non-finite values are dropped. |
| `plugin` | `table` | Only for `kind = "plugin"` | Plugin locator: `format` (`"vst3"`, `"clap"`, `"au"`, `"lv2"`, `"ladspa"`, `"jsfx"`), `path`, `uid`, `name`, `vendor`. |
| `state` | `string` | No | Lowercase hex-encoded opaque plugin state, restored before `params` are applied. |

Example:

```toml
[[chain]]
id = 1
kind = "rnnoise"
enabled = true
params = { mix = 100.0, vad_threshold = 60.0, vad_grace = 250.0 }

[[chain]]
id = 2
kind = "compressor"
enabled = true
params = { threshold = -18.0, ratio = 3.0, makeup = 2.0 }

[[chain]]
id = 3
kind = "plugin"
enabled = true
state = "01000000000000000000000000004ee0"

[chain.plugin]
format = "jsfx"
path = "/home/alice/.config/REAPER/Effects/utility/gain.jsfx"
uid = ""
name = "Test Gain"
vendor = ""

[chain.params]
slider1 = 0.5
```

## `ui.toml`

Written atomically by the desktop app under `ui.lock`.

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `theme` | `string` | `"system"` | `"system"`, `"light"`, or `"dark"`. |
| `updates.check_automatically` | `bool` | `false` | Check GitHub Releases periodically while `otozane` runs. |
| `updates.interval` | `string` | `"1d"` | `"6h"`, `"12h"`, `"1d"`, or `"1w"`. |
| `updates.last_check` | `i64` *(optional)* | omitted | Unix timestamp (seconds) of the last update check. |

Example:

```toml
theme = "dark"

[updates]
check_automatically = true
interval = "1d"
last_check = 1798300000
```

## Command-line interface

### `otozaned` (audio service)

| Invocation | Description |
| --- | --- |
| `otozaned` | Starts the audio service and listens on the IPC socket. |
| `otozaned --version` | Prints `otozaned <version>` and exits. |
| `otozaned --scan <BUNDLE>` | Internal scanner helper: probes one VST3 bundle and prints JSON `PluginInfo[]` to stdout. |
| `otozaned --scan-format clap\|au\|lv2\|ladspa <TARGET>` | Internal scanner helper: probes one CLAP bundle, AU component UID, LV2 bundle, or LADSPA library and prints JSON `PluginInfo[]` to stdout. |

### `otozane` (desktop app)

| Invocation | Platform | Description |
| --- | --- | --- |
| `otozane` | Linux, macOS | Opens the desktop window (and starts `otozaned` if `stop_on_close = true`). |
| `otozane --hidden` | Linux | Starts hidden in the system tray (used by the XDG autostart entry). Exits immediately when `stop_on_close = true`. |

## Environment variables

### Runtime and plugin discovery

| Variable | Consumer | Purpose |
| --- | --- | --- |
| `XDG_CONFIG_HOME` | `otozane`, `otozaned` | Overrides config root to `$XDG_CONFIG_HOME/otozane/` when absolute. |
| `XDG_RUNTIME_DIR` | `otozane`, `otozaned`, `scripts/ipc.py` | Default directory for `otozane.sock` on Linux. |
| `XDG_CACHE_HOME` | `otozane` *(Linux)* | Cache root used for tray icon files (defaults to `~/.cache`). |
| `OTOZANE_SOCKET` | `otozane`, `otozaned`, `scripts/ipc.py` | Overrides the Unix socket path (useful for parallel test instances). |
| `OTOZANE_NODE_PREFIX` | `otozaned` *(Linux)* | Prefixes PipeWire node names (`otozane_microphone`, etc.) so a test service does not collide with a live session. |
| `OTOZANE_HUSH_DIR` | `otozaned` | First directory searched for `libweya_nc.{so,dylib}` and `advanced_dfnet16k_model_best_onnx.tar.gz`. |
| `CLAP_PATH` | `otozaned` | Colon-separated extra absolute directories appended to CLAP defaults. |
| `LV2_PATH` | `otozaned` | Colon-separated absolute directories replacing LV2 defaults when at least one entry is absolute. |
| `LADSPA_PATH` | `otozaned` | Colon-separated absolute directories replacing LADSPA defaults when at least one entry is absolute. |

### Build, test, and screenshot variables

| Variable | Consumer | Purpose |
| --- | --- | --- |
| `RNNOISE_STATIC_DIR` | `otozane-core/build.rs` | Directory containing `librnnoise.a` for static RNNoise linking. |
| `OTOZANE_REQUIRE_TEST_FIXTURES` | `cargo test` | When set, fails tests instead of skipping if Hush, ysfx, or DPF fixtures are absent. |
| `OTOZANE_TEST_CLAP_DIR`, `OTOZANE_TEST_LADSPA_DIR` | `otozane-plugins` tests | Alternate fixture directories for `clap_fixture` and `ladspa_fixture`. |
| `OTOZANE_SCREENSHOT` | `otozane` | Renders one raw RGBA frame to the given path, prints `WxH`, and exits. |
| `OTOZANE_SCREENSHOT_SIZE` | `otozane` | Window dimensions `WxH` when `OTOZANE_SCREENSHOT` is set (default `1100x720`). |
| `OTOZANE_PAGE` | `otozane` | Initial page on launch: `overview`, `effects`, `plugins` (opens plugin browser), `profiles`, or `settings`. |
| `OTOZANE_THEME` | `otozane` | Overrides theme for the session (`dark` or `light`). |
