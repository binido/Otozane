# User Guide

Otozane runs two components:

- **`otozaned`** — the background audio service that captures your physical microphone, runs the effect chain, and feeds **Otozane Microphone**.
- **`otozane`** — the desktop app that controls `otozaned`. Closing the window leaves audio processing running unless **Stop processing on close** is enabled.

```text
Physical microphone → effect chain (otozaned) → Otozane Microphone → recording & call apps
```

Otozane processes microphone input only. It never alters system playback output, other applications' audio, or system default devices.

## Overview

The **Overview** page shows live status and everyday controls:

- **Mode selector**:
  - **On** — captures the microphone and runs the active effect chain.
  - **No effects** — captures the microphone and passes it straight through to **Otozane Microphone** with all effects bypassed.
  - **Muted** — stops microphone capture and outputs digital silence to **Otozane Microphone** with minimal CPU usage. Muted state is never persisted across service restarts.
- **Levels**: Real-time input and output level meters with peak hold (in dBFS).
- **Input**:
  - **Microphone** — pick a specific microphone or choose **Automatic**. **Automatic** tracks the system default input while ignoring virtual microphones (including **Otozane Microphone** and EasyEffects sources) so feedback loops cannot form. Unplugging and reconnecting a selected microphone resumes capture automatically.
  - **Profile** — switch quickly between saved effect chains.
  - **Listen to myself** — routes the processed microphone signal (exactly as apps hear it) to your system default output, appearing in the system mixer as **Otozane Monitor**. Always starts off when the service launches. Use headphones to avoid acoustic feedback.
- **Signal chain**: Interactive strip from **Microphone** through each effect chip to **Otozane Microphone**. Click any effect chip to toggle bypass live; click **Edit effects** to jump to the **Effects** page.

## Effects

Effects run top to bottom. On the **Effects** page:

- Click **Add effect** to append a built-in effect or open the plugin browser (**VST3 / CLAP / JSFX plugin...**, which lists all discovered plugin formats).
- **Drag the grip handle** (or click the up/down arrows) to reorder effects. Reordering preserves internal DSP state for matching effects.
- **Toggle the switch** on any card to bypass an effect. Bypass crossfades over 10 ms against latency-aligned dry audio without clicks, and a fully bypassed effect consumes no CPU.
- **Collapse or expand** individual cards by clicking the effect title chevron.
- **Unavailable effects** (for example, a plugin missing on the current machine or Hush without its runtime) remain in the chain as pass-through cards showing the format badge and diagnostic message while preserving saved parameters and state.

For exact parameters, ranges, and latency of every built-in effect, see [Built-in effects](effects.md). For third-party plugin setup, see [Plugins](plugins.md).

## Profiles

Profiles store complete effect chains as `.toml` files:

- The active profile is highlighted with **`(active)`** and saves edits automatically within 100 ms.
- Use **New profile → Save as new profile** to snapshot the current chain under a new name and switch to it.
- Use the row actions on each saved profile to **Switch to**, **Rename**, **Export to a file** (`.toml`), or **Delete** (the active profile cannot be deleted).
- Click **Import** to import a `.toml` profile without immediately switching to it. Name collisions receive numeric suffixes (`Name 2`, `Name 3`, ...).
- **Presets → Voice → Create** creates a new profile pre-configured for spoken voice (Gain, RNNoise with voice detection, Noise Gate, Compressor, and Limiter). New installations start with this preset as `Default`.

## Settings

Settings are organized into five sections:

- **Audio**:
  - **Virtual microphone** *(macOS)* — install, reinstall, or remove `Otozane.driver`.
  - **Microphone** — choose **Automatic** or a specific device.
  - **Channels** — switch between **Mono** and **Stereo** (at 48 kHz) without restarting the service.
  - **Input sample rate** *(macOS)* — choose **Auto**, **44.1 kHz**, or **48 kHz** for the physical microphone; unsupported rates fall back to the device default.
- **Startup and closing**: **Stop processing on close**, **Start processing at login**, and **Open in tray at login** *(Linux)*. See [Installation and updates](installation.md#session-startup-and-stop-on-close).
- **Application**: **Theme** (**System**, **Light**, **Dark**), installed version, manual **Check for updates**, and **Check for updates automatically** interval.
- **Diagnostics**: Estimated end-to-end latency, **Stop service** button, and expandable **Audio details** (effect latency, capture/output quanta, active capture sample rate, queued frames, underruns, overruns, latency corrections, processed blocks, service version).
- **About**: Creator attribution, MIT license, and GitHub repository link.

## System tray and menu bar

- **Linux**: Exposes a StatusNotifierItem tray icon (requires a tray host such as Waybar, KDE Plasma, or Noctalia). Closing the window hides it to the tray while `otozaned` keeps running.
- **macOS**: Adds a monochrome microphone icon to the menu bar. Closing the window hides it; click the menu bar icon or Dock icon to reopen it.
- **Icon states**:
  - Solid microphone: processing active (**On**).
  - Dimmed microphone: effects bypassed (**No effects**).
  - Crossed-out microphone: **Muted**, **Audio error**, or **Service stopped**.
- Right-click (or click on macOS) to inspect status, switch between **On / No effects / Muted**, open a found update (**Update to X**), show/hide the window, or quit the app.

## Coexistence with EasyEffects (Linux)

Otozane runs alongside EasyEffects without modifying EasyEffects settings:

- Otozane marks its own PipeWire capture stream with `node.dont-move`, `node.dont-fallback`, and `node.dont-reconnect`, so EasyEffects cannot reroute Otozane's physical microphone capture.
- If EasyEffects has **Process all inputs** enabled, EasyEffects may still move recording apps (such as Discord or OBS) away from **Otozane Microphone** onto EasyEffects' own source. Exclude those recording apps inside EasyEffects if you want them to stay on **Otozane Microphone**.
