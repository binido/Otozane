# IPC Protocol Reference

`otozaned` exposes a local Unix domain stream socket for `otozane` and scripting clients such as `scripts/ipc.py`.

## Transport and limits

- **Socket path**: `$OTOZANE_SOCKET`, else `$XDG_RUNTIME_DIR/otozane.sock`, else `<temp_dir>/otozane-<uid>.sock`.
- **Permissions**: `0600` (owner read/write only).
- **Framing**: Newline-delimited JSON (`\n` after every request and response). Each request produces exactly one response on the same connection.
- **Line limit**: Requests exceeding **1 MiB** (`1,048,576` bytes) terminate the connection with an error.
- **Single instance**: `otozaned` acquires an exclusive lock file beside the socket (`*.lock`) and verifies no live server answers before binding.

## Requests

Requests are internally tagged with `"cmd"` (`snake_case`).

| `cmd` | Parameters | Persistence / Behavior |
| --- | --- | --- |
| `spectrum` | `id: u64` | Read the latest input and output spectra of one equalizer. |
| `status` | — | Returns `Response::Status` snapshot; resets peak meters accumulated since the previous `status` call. |
| `start` | — | On Linux in `Holding` state (after `shutdown` with `stop_on_close = true`), restarts processing and returns `ok`. Returns `ok` if already active. |
| `shutdown` | — | Flushes pending config/profile changes and stops processing. Exits the service unless on Linux with `stop_on_close = true` (which transitions to `Holding` to keep the PipeWire node alive). |
| `set_stop_on_close` | `enabled: bool` | Saves `stop_on_close` immediately to `config.toml`. |
| `set_input` | `device: string \| null` | Selects a microphone by PipeWire `node.name` or Core Audio UID (`null` = Automatic). Rejects Otozane's own virtual microphone. Persisted to `config.toml`. |
| `set_input_sample_rate` | `sample_rate: u32 \| null` | Sets preferred physical input rate (`44100`, `48000`, or `null` = Auto; applied on macOS). Rejects other values. Persisted to `config.toml`. |
| `set_processing` | `enabled: bool` | Switches between **On** (`true`) and **No effects** (`false`). Persisted to `config.toml`. |
| `set_muted` | `muted: bool` | Stops capture and outputs digital silence when `true`. **Not persisted** (resets to `false` on restart). |
| `set_monitor` | `on: bool` | Toggles **Listen to myself** (`Otozane Monitor`). **Not persisted** (resets to `false` on restart). |
| `set_channels` | `channels: u32` | Switches channel count (`1` or `2`) live without restarting the service; rebuilds effects and preserves state. Persisted to `config.toml`. |
| `set_chain` | `chain: EffectConfig[]` | Replaces the active effect chain. Preserves state for matching `(id, kind, plugin)` slots and fades removed effects out before swapping. Marks active profile dirty. |
| `set_param` | `id: u64`, `key: string`, `value: f32` | Updates one parameter atomically on the audio thread (clamped to parameter bounds). Marks active profile dirty. |
| `set_effect_enabled` | `id: u64`, `enabled: bool` | Enables or bypasses one chain slot (10 ms latency-aligned crossfade). Marks active profile dirty. |
| `list_profiles` | — | Returns `Response::Profiles` with sorted profile names. |
| `load_profile` | `name: string` | Flushes the current profile, loads `name`, rebuilds plugins from saved state, and updates `active_profile`. |
| `save_profile_as` | `name: string` | Flushes the current chain and saves it under `name` (appending ` 2`, ` 3`, ... if another profile exists), then makes it active. |
| `delete_profile` | `name: string` | Deletes a non-active profile. Rejects deleting the active profile. |
| `rename_profile` | `from: string`, `to: string` | Flushes pending changes, renames the profile file, and updates `active_profile` if renamed. |
| `get_profile` | `name: string` | Returns `Response::Profile` (capturing live plugin states when `name` is active) for UI export. |
| `import_profile` | `name: string`, `profile: Profile` | Validates profile name and unique effect IDs, sanitizes non-finite parameter values, and saves under `name` (or `name 2`, ...) without switching to it. |
| `list_plugins` | — | Returns `Response::Plugins` containing the last scan inventory and errors. |
| `scan_plugins` | — | Starts a background plugin rescan if none is running; returns `ok` immediately. |

## Responses

Responses are internally tagged with `"type"` (`snake_case`):

| `type` | Fields | Meaning |
| --- | --- | --- |
| `ok` | — | Request succeeded. |
| `stopped` | — | Service is shutting down or in Linux `Holding` state (any command except `start`). |
| `error` | `message: string` | Request failed or JSON was invalid. |
| `spectrum` | `id`, `bins` | 1024 pairs of before/after levels in dBFS, or an empty array while priming or unavailable. Bin `i` represents `i × 48000 / 2048` Hz. Reads drain the analysis queue shared by clients. |
| `status` | All `Status` fields (flattened) | Full runtime snapshot. |
| `profiles` | `names: string[]` | Sorted list of saved profile names. |
| `plugins` | `scanning`, `dirs`, `plugins`, `errors` | Plugin discovery state and entries (`PluginList`). |
| `profile` | `name: string`, `profile: Profile` | Profile payload returned by `get_profile`. |

### `Status` fields

| Field | Type | Description |
| --- | --- | --- |
| `version` | `string` | Running `otozaned` version. |
| `capture` | `CaptureState` | Tagged object `{"state": "...", "detail": ...}`: `starting`, `waiting_for_device` (`string \| null`), `connecting` (`string`), `running` (`string`), `muted`, or `error` (`string`). |
| `input_device` | `string \| null` | Configured input device (`null` = Automatic). |
| `input_sample_rate` | `u32 \| null` | Configured preferred physical input sample rate (`null` = Auto). |
| `devices` | `DeviceInfo[]` | Discovered inputs: `{ name, description, is_virtual }`. |
| `virtual_source_ready` | `bool` | Whether **Otozane Microphone** is currently ready. |
| `processing_enabled` | `bool` | Whether effects are enabled (**On** vs **No effects**). |
| `stop_on_close` | `bool` | Current `stop_on_close` setting. |
| `muted` | `bool` | Current mute state. |
| `monitoring` | `bool` | Current **Listen to myself** state. |
| `input_peak`, `output_peak` | `f32` | Linear peak amplitudes since the previous `status` call. |
| `chain` | `EffectConfig[]` | Active effect chain. |
| `meters` | `f32[]` | Per-effect meter values parallel to `chain`. |
| `effects` | `EffectInfo[]` | Runtime details parallel to `chain`: `{ error?, params, values, texts }`. |
| `active_profile` | `string` | Currently active profile name. |
| `diagnostics` | `Diagnostics` | Counters and latency fields below. |

### `Diagnostics` fields

| Field | Type | Description |
| --- | --- | --- |
| `sample_rate` | `u32` | Internal engine sample rate (`48000`). |
| `capture_sample_rate` | `u32` | Active physical input capture rate in Hz (`0` when not capturing). |
| `channels` | `u32` | Active channel count (`1` or `2`). |
| `chain_latency_frames` | `u32` | Sum of active effect latencies in frames at 48 kHz. |
| `capture_quantum` | `u32` | Frames in the most recent capture buffer. |
| `playback_quantum` | `u32` | Frames in the most recent output buffer. |
| `ring_fill_frames` | `u32` | Frames remaining in the output ring buffer after the last output cycle. |
| `underrun_frames` | `u64` | Silence frames emitted because processed audio was unavailable. |
| `overrun_frames` | `u64` | Frames dropped because the output ring buffer was full. |
| `skipped_frames` | `u64` | Stale frames discarded to bound output latency. |
| `processed_blocks` | `u64` | Total engine processing calls completed. |

Estimated end-to-end latency in milliseconds is computed as:

```text
(capture_quantum + chain_latency_frames + ring_fill_frames) * 1000 / sample_rate
```

## Examples with `scripts/ipc.py`

`scripts/ipc.py` connects to `protocol::socket_path()` and sends one or more JSON requests (pass `--expect-ok` to exit non-zero on any error response):

```bash
# Query full service status
python3 scripts/ipc.py '{"cmd":"status"}'

# Mute and unmute the virtual microphone
python3 scripts/ipc.py --expect-ok '{"cmd":"set_muted","muted":true}'
python3 scripts/ipc.py --expect-ok '{"cmd":"set_muted","muted":false}'

# Switch to stereo and set effect 1 gain to +3 dB
python3 scripts/ipc.py --expect-ok \
  '{"cmd":"set_channels","channels":2}' \
  '{"cmd":"set_param","id":1,"key":"gain","value":3.0}'

# Trigger a plugin rescan and inspect discovered plugins
python3 scripts/ipc.py '{"cmd":"scan_plugins"}' '{"cmd":"list_plugins"}'
```
