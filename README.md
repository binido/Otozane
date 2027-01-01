<p align="center">
  <img src="packaging/otozane.svg" width="96" height="96" alt="Otozane icon">
</p>

<h1 align="center">Otozane</h1>

<p align="center">
  Real-time microphone processor for Linux (PipeWire) and macOS (Core Audio).<br>
  Captures a physical microphone, runs it through a live effect chain, and exposes <strong>Otozane Microphone</strong> for recording and call apps.
</p>

<p align="center">
  <a href="https://github.com/binido/Otozane/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/binido/Otozane/ci.yml?branch=main&style=flat-square&label=CI"></a>
  <a href="https://github.com/binido/Otozane/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/binido/Otozane?style=flat-square&color=1c1c1c"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/github/license/binido/Otozane?style=flat-square&color=1c1c1c"></a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/overview-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/overview-light.png">
  <img alt="Otozane Overview page showing mode selector, input and output level meters, microphone and profile selectors, Listen to myself toggle, and interactive signal chain" src="docs/screenshots/overview-light.png" width="100%">
</picture>

## What Otozane does

Otozane processes microphone input in a background service (`otozaned`) and publishes the result as **Otozane Microphone**. Select it in Discord, OBS, browsers, or any other recording app without altering system output or other applications' audio. The desktop app (`otozane`) controls the service and can be closed or hidden to the tray/menu bar while processing continues.

**Supported platforms:**

- **Linux (`x86_64`)**: PipeWire 0.3.49+ with WirePlumber, glibc 2.36+
- **macOS (`arm64` / Apple Silicon)**: macOS 26 or later (ships a bundled Core Audio HAL driver)

## Install

Run the same command on Linux and macOS to download and verify the matching package from the latest [GitHub release](https://github.com/binido/Otozane/releases/latest):

```bash
curl -fsSL https://raw.githubusercontent.com/binido/Otozane/main/scripts/install.sh | bash
```

On Apple Silicon with macOS 26+, the installer copies **Otozane.app** into **Applications**. Continue with [first launch and permissions](docs/installation.md#first-launch-and-permissions).

### Linux (`x86_64`)

Supported packages: Arch family (`otozane-bin` via `makepkg`), Debian 12+ / Ubuntu 24.04+ (`.deb`), Fedora / openSUSE (`.rpm`), or a user tarball into `~/.local`.

<details>
<summary>Manual Linux package installation</summary>

**Arch / CachyOS / Manjaro / EndeavourOS:**

```bash
mkdir otozane-bin && cd otozane-bin
curl -fsSLO https://github.com/binido/Otozane/releases/latest/download/PKGBUILD
makepkg -si
```

**Debian / Ubuntu:**

```bash
sudo apt install ./otozane_<version>-1_amd64.deb
```

**Fedora / openSUSE:**

```bash
sudo dnf install ./otozane-<version>-1.x86_64.rpm
# or: sudo zypper install ./otozane-<version>-1.x86_64.rpm
```

**Tarball (any `x86_64` distribution):**

```bash
./install.sh                # installs into ~/.local (use --prefix DIR to change)
./install.sh --uninstall    # removes files; keeps configuration
```

</details>

### macOS (Apple Silicon, macOS 26+)

1. If installing manually, download `otozane-v<version>-macos-arm64.dmg` from the [latest release](https://github.com/binido/Otozane/releases/latest) and drag **Otozane** into **Applications**.
2. Open **Otozane** from **Applications**. If macOS blocks the ad-hoc signed app, approve it in **System Settings → Privacy & Security → Open Anyway**.
3. Click **Start service** on **Overview** and grant microphone access when prompted.
4. Click **Install** for **Otozane Microphone** (requires administrator approval and briefly restarts `coreaudiod`), then select **Otozane Microphone** in your recording app.

See [Installation and updates](docs/installation.md) for full macOS driver management, login autostart, stop-on-close, and per-channel manual update steps.

## Capabilities

- **Built-in effects**: RNNoise noise suppression (with optional voice-activity gate), Hush neural noise and competing-speaker suppression, Gain, Noise Gate, 16-band parametric Equalizer with a live spectrum, Compressor, and lookahead Limiter. See [Built-in effects](docs/effects.md).
- **Third-party plugins**: Native VST3, CLAP, LV2, LADSPA 1.1, JSFX (via ysfx), and macOS Audio Units (AUv2). Plugins are scanned in isolated helper processes, parameters and supported state persist in profiles, and missing plugins stay preserved as pass-through cards. See [Plugins](docs/plugins.md).
- **Live effect chain**: Reorder effects without resetting state, adjust parameters live, and bypass individual effects click-free with latency-aligned dry audio and zero CPU use when bypassed.
- **Modes and monitoring**: Switch between **On**, **No effects** (passthrough), and **Muted** (stops capture and outputs digital silence). Enable **Listen to myself** (`Otozane Monitor`) with headphones to hear your processed voice as apps receive it.
- **Profiles**: Automatic saving of the active profile, named profiles, `.toml` export/import, and the built-in **Voice** preset.
- **Tray and menu bar**: StatusNotifierItem tray on Linux and menu bar icon on macOS showing live state and mode switching.

**Known limits:**

- Loaded native plugins execute inside `otozaned`; a plugin crash stops the audio service.
- VST2 plugins are excluded (see [VST2 decision](docs/vst2-decision.md)), and third-party plugin editor windows are not yet implemented.
- In-app update installation is disabled in 1.0; Otozane checks for new releases and provides channel-specific manual update instructions (see [Update trust matrix](docs/update-trust-matrix.md)).

## Interface

<table>
  <tr>
    <td width="33%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/effects-dark.png">
        <img src="docs/screenshots/effects-light.png" width="100%" alt="Effects page showing Gain, Noise Suppression, and Noise Gate cards with sliders, reorder buttons, and bypass switches">
      </picture>
      <strong>Effects</strong><br>
      Top-to-bottom chain with drag-to-reorder, live sliders, bypass switches, and plugin browser.
    </td>
    <td width="33%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/profiles-dark.png">
        <img src="docs/screenshots/profiles-light.png" width="100%" alt="Profiles page showing saved profiles, active profile indicator, save-as field, import/export, and the Voice preset">
      </picture>
      <strong>Profiles</strong><br>
      Auto-saved active profile, TOML import/export, and built-in presets.
    </td>
    <td width="33%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/settings-dark.png">
        <img src="docs/screenshots/settings-light.png" width="100%" alt="Settings page showing microphone selection, channel format, input sample rate, startup and closing toggles, theme, and update checks">
      </picture>
      <strong>Settings</strong><br>
      Audio routing, startup behavior, theme, update checks, and live diagnostics.
    </td>
  </tr>
</table>

## Documentation

Browse the full [documentation index](docs/README.md) or jump straight to a topic:

| Guide | Topics |
| --- | --- |
| [Installation and updates](docs/installation.md) | Linux packages, macOS Gatekeeper & HAL driver, autostart, stop-on-close, manual upgrades |
| [User guide](docs/user-guide.md) | Everyday workflow, modes, profiles, monitoring, tray/menu bar, EasyEffects coexistence |
| [Built-in effects](docs/effects.md) | Parameters, ranges, defaults, meters, and latency for all seven built-in effects |
| [Plugins](docs/plugins.md) | VST3, CLAP, AU, LV2, LADSPA, and JSFX search paths, env vars, and limitations |
| [Configuration and CLI](docs/configuration.md) | `config.toml`, profiles, `ui.toml`, CLI flags, and environment variables |
| [IPC protocol](docs/ipc.md) | Unix socket JSON commands, status payloads, and `scripts/ipc.py` usage |
| [Troubleshooting](docs/troubleshooting.md) | Audio routing, macOS permissions/recovery, plugin failures, and diagnostics |
| [Architecture](docs/architecture.md) | Crate layout, PipeWire/Core Audio paths, real-time engine model, plugin hosting |
| [Development](docs/development.md) | Building from source, native dependencies, tests, scripts, and CI |
| [Release checklist](docs/release-checklist.md) | Cutting releases and clean-host Linux/macOS qualification |

Project governance and tracking: [CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) · [CHANGELOG.md](CHANGELOG.md) · [PLAN.md](PLAN.md) · [THIRD_PARTY.md](THIRD_PARTY.md)

## License

MIT — see [LICENSE](LICENSE). Bundled fonts, icons, audio runtimes, and dependencies retain their respective licenses listed in [THIRD_PARTY.md](THIRD_PARTY.md).
