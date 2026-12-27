# Troubleshooting

## Audio routing and virtual microphone

### Recording app hears silence or no input

| Likely cause | How to verify and fix |
| --- | --- |
| Otozane is **Muted** | Open **Overview** (or tray/menu bar) and switch from **Muted** to **On** or **No effects**. |
| Audio service (`otozaned`) is stopped | Click **Start service** on **Overview** or **Settings → Audio**. With **Stop processing on close** enabled, **Otozane Microphone** stays visible and outputs silence while the window is closed. |
| Wrong microphone selected in Otozane | Check **Overview → Input → Microphone**. If **Automatic** picked an unexpected physical input, select your microphone explicitly. |
| Recording app is not using **Otozane Microphone** | Select **Otozane Microphone** as the input device inside Discord, OBS, or your browser. |
| macOS microphone permission denied | Open **System Settings → Privacy & Security → Microphone**, enable **Otozane**, then stop and restart the audio service. |

### EasyEffects moves recording apps off Otozane Microphone (Linux)

Otozane protects its own capture stream from being moved by EasyEffects, but when EasyEffects has **Process all inputs** enabled, EasyEffects can still reroute Discord, OBS, or browsers away from **Otozane Microphone**. Add those apps to EasyEffects' blocklist/exclusions so they stay connected to **Otozane Microphone**.

### Acoustic feedback when using **Listen to myself**

**Listen to myself** plays your processed voice to the system default output (`Otozane Monitor`). Always use headphones while it is enabled; open speakers feed back into the microphone.

## macOS setup and recovery

### Gatekeeper blocks `Otozane.app` on first launch or after an update

Release DMGs are ad-hoc signed and not notarized. Move **Otozane.app** into **Applications**, open it once and dismiss the warning, then go to **System Settings → Privacy & Security**, click **Open Anyway**, and confirm.

### "macOS is running Otozane from a temporary copy"

You launched `Otozane.app` directly from the mounted DMG or `Downloads`, triggering macOS App Translocation. Drag **Otozane.app** into `/Applications` and launch it from there.

### Virtual microphone driver missing, outdated, or failed to reinstall

1. Open **Settings → Audio → Virtual microphone**.
2. If you see *"Installed from another release. Reinstall it to match Otozane"*, click **Reinstall** and enter your administrator password.
3. If an automatic rollback after a failed reinstall could not restore the previous driver, Otozane prints the preserved backup path in **Settings → Audio → Virtual microphone**. Retry **Install** in the UI, or restore the backup manually:

   ```bash
   sudo mv "<reported-backup-path>" /Library/Audio/Plug-Ins/HAL/Otozane.driver
   sudo killall coreaudiod
   ```

### Microphone volume drops or audio resets when joining a browser or VoIP call on macOS

Apps using macOS Voice Processing (`VPAU`) attach aggregate devices and temporarily reconfigure Core Audio hardware. Otozane watches Core Audio reconfiguration notifications and rebuilds capture after a 1.5-second settle window (and output/monitor after 0.5 seconds) so hardware unducks before capture restarts. If a device still sounds stuck after a driver/interface glitch:

1. Check **Settings → Audio → Input sample rate** (try switching between **Auto**, **44.1 kHz**, and **48 kHz**).
2. Click **Stop service** under **Settings → Diagnostics**, wait a moment, and start the service again.

## Effects and plugins

### Hush card shows *"Hush is not installed"*

`otozaned` could not find `libweya_nc.{so,dylib}` and `advanced_dfnet16k_model_best_onnx.tar.gz`.

- **Prebuilt packages**: Verify `/usr/lib/otozane/hush/` (Linux) or `Otozane.app/Contents/Resources/hush/` (macOS) exists and was not deleted.
- **Source builds**: Run `scripts/build-hush.sh` to build the runtime into `third_party/hush`, or set `OTOZANE_HUSH_DIR` to the directory containing both files. Re-add or toggle the Hush effect afterward (failed loads are not cached).

### JSFX scripts fail with *"built without JSFX support"*

You are running a source build compiled without `third_party/ysfx`. Run `scripts/fetch-ysfx.sh` and rebuild with `cargo build --locked`.

### Plugin does not appear in the plugin browser

- Click **Rescan** inside the plugin browser after installing new plugins.
- Confirm the plugin is in one of the [supported search roots](plugins.md#supported-formats) or added to `plugin_dirs` in `config.toml`.
- Verify the plugin is a **real-time audio effect** (instruments and MIDI-only plugins are filtered out).
- On macOS, check that the plugin contains a native **`arm64`** slice (Intel-only plugins are rejected) and, for Audio Units, is a synchronous **AUv2** (`aufx`) effect rather than AUv3.
- Check the scan error list inside the plugin browser for per-bundle rejection messages, timeouts (30 s), or crashes.

### A plugin shows an unavailable error card

A profile may reference a plugin installed on another machine, moved to another path, or unavailable on the current OS/architecture. Otozane keeps the slot as a pass-through and preserves its parameters and saved state so you can keep editing other effects without losing settings. Install the plugin at the expected path (or remove and re-add it from the plugin browser) to restore it.

### Audio service stops when adding or using a third-party plugin

Loaded native plugins run inside `otozaned` without process isolation. If a plugin crashes during processing, `otozaned` exits. Remove the crashing plugin from the active profile file (`profiles/<name>.toml`) or start Otozane and remove the card, then avoid that plugin.

## Startup, autostart, and diagnostics

### Login autostart stopped working after moving Otozane

**Start processing at login** records the path to `otozaned` at the time you enabled it (in `~/.config/systemd/user/otozane.service` on Linux or `~/Library/LaunchAgents/io.github.binido.otozane.plist` on macOS). After moving `Otozane.app` or local binaries, toggle **Start processing at login** off and back on under **Settings → Startup and closing**.

### Login options are greyed out

**Stop processing on close** disables login autostart by design. Turn off **Stop processing on close** in **Settings → Startup and closing** to re-enable **Start processing at login** and **Open in tray at login**.

### Reading `Settings → Diagnostics → Audio details`

| Metric | What healthy looks like | If numbers climb continuously |
| --- | --- | --- |
| **Estimated latency** | Capture quantum + effect latency + queued output (for example ~55–70 ms with Hush, ~15–25 ms without Hush). | Check whether Hush (`44.1 ms`), RNNoise (`10 ms`), Limiter (`5 ms`), or a high-latency plugin is active. |
| **Capture quantum** | At or below `1024` frames (`21.3 ms`). | Forced PipeWire quanta above `1024` frames cause Hush to miss its worker deadline and fade to dry audio. |
| **Underruns** | `0` (or small one-time increments during device plug/unplug). | CPU overload (try disabling **Heavy** effects or stereo mode) or hardware buffer pressure. |
| **Overruns / Latency corrections** | `0` or occasional small trims after idle/reconnect. | Clock drift or stalled virtual-mic consumer; verify no conflicting audio daemon settings are forcing mismatched buffers. |
