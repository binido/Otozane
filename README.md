<p align="center">
  <img src="packaging/otozane.svg" width="112" height="112" alt="Otozane icon">
</p>

<h1 align="center">Otozane</h1>

<p align="center">
  <b>Real-time microphone processor for Linux and macOS.</b><br>
  Captures a microphone through PipeWire or Core Audio, runs it through an effect chain<br>
  and publishes the result as a virtual input device.
</p>

<p align="center">
  <a href="https://github.com/binido/Otozane/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/binido/Otozane?style=flat-square&color=1c1c1c"></a>
  <a href="https://github.com/binido/Otozane/actions/workflows/release.yml"><img alt="Release build" src="https://img.shields.io/github/actions/workflow/status/binido/Otozane/release.yml?style=flat-square&label=build"></a>
  <img alt="Platform: Linux | macOS" src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS-1c1c1c?style=flat-square">
  <img alt="Audio: PipeWire | Core Audio" src="https://img.shields.io/badge/audio-PipeWire%20%7C%20Core%20Audio-1c1c1c?style=flat-square">
  <img alt="Language: Rust" src="https://img.shields.io/badge/language-Rust-1c1c1c?style=flat-square">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/github/license/binido/Otozane?style=flat-square&color=1c1c1c"></a>
</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#interface">Interface</a> ·
  <a href="#install">Install</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="#configuration">Configuration</a> ·
  <a href="#documentation">Documentation</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/overview-dark.png">
    <img src="docs/screenshots/overview-light.png" width="100%" alt="Overview page: processing status, input and output level meters, the signal chain from the physical microphone to Otozane Microphone, and the microphone selector">
  </picture>
</p>

## Overview

```
Physical microphone → effect chain → Otozane Microphone → applications
```

Otozane creates a virtual input device named **Otozane Microphone**. Discord,
OBS, browsers and any other application that records from PipeWire can select it
as a regular microphone. On macOS the device comes from a small audio driver
shipped with the app, see [macOS](#macos).

Scope:

- Processes microphone input only.
- Does not modify system output, audio of other applications, or default devices.
- Audio runs in a background service (`otozaned`). The desktop app (`otozane`)
  is optional and only controls the service.

## Features

| Area | Details |
|---|---|
| Virtual device | Apps record from **Otozane Microphone**. It stays available when processing stops through **Stop processing on close**. |
| Input | Microphone selection. **Automatic** follows the system default microphone. A device that is unplugged and plugged back in is picked up again. |
| Built-in effects | RNNoise noise suppression with optional voice-activity gate, Hush noise and background-speaker suppression, gain, noise gate, five-band parametric EQ, compressor, lookahead limiter. |
| Effect chain | Reorderable. Parameters apply live. Bypass is click-free and a bypassed effect uses no CPU. |
| Modes | **On**, **No effects** (microphone passes through unchanged), **Muted** (capture stops, `Otozane Microphone` outputs silence, almost no CPU). Muted is not remembered: the service always starts unmuted. |
| Listen to myself | **Overview → Input** plays the processed microphone, as apps hear it, to the system default output. Appears in the system mixer as `Otozane Monitor` for volume control. Not remembered: the service always starts with it off. Use headphones, speakers feed back into the microphone. |
| Voice preset | Gain, RNNoise with voice detection, gate, compressor, limiter. Default for new setups; **Profiles → Presets** creates it as a new profile. |
| Profiles | Create, rename, delete, switch, export to and import from `.toml`. The active profile is saved automatically. |
| VST3 plugins | Native Linux and macOS (Apple Silicon) `.vst3` bundles (for example `lsp-plugins-vst3` on Linux, or arm64/universal bundles in `~/Library/Audio/Plug-Ins/VST3` and `/Library/Audio/Plug-Ins/VST3` on macOS). Plugin browser with search, parameters, state stored in profiles. |
| CLAP plugins | Native Linux and Apple Silicon macOS audio effects with a single mono or stereo input and output. Search `~/.clap` and `/usr/lib/clap` on Linux, `~/Library/Audio/Plug-Ins/CLAP` and `/Library/Audio/Plug-Ins/CLAP` on macOS, and extra roots from `CLAP_PATH`. Profiles retain parameters and supported plugin state. |
| Audio Unit plugins | Native Apple Silicon macOS AUv2 audio effects (`aufx`) discovered via the system Audio Component registry (AUv3 and asynchronous Audio Units are excluded). Parameters and supported plugin state are stored in profiles. |
| LV2 plugins | Native Linux and Apple Silicon macOS `.lv2` bundles. Search `~/.lv2`, `/usr/local/lib/lv2`, and `/usr/lib/lv2` (plus `~/Library/Audio/Plug-Ins/LV2` and `/Library/Audio/Plug-Ins/LV2` on macOS), or absolute entries in `LV2_PATH` (relative entries are ignored; defaults apply if none are absolute). Linux also supports [system bundles with shared libraries](ARCHITECTURE.md) such as Calf. Profiles retain parameters and supported plugin state. |
| LADSPA plugins | Native Linux and Apple Silicon macOS LADSPA 1.1 audio effects. Search `~/.ladspa`, `/usr/local/lib/ladspa`, and `/usr/lib/ladspa` (or absolute entries in `LADSPA_PATH`; relative entries are ignored and defaults apply if none are absolute) plus configured `plugin_dirs`. Parameters are stored in profiles. |
| JSFX plugins | Scripts from `~/.config/REAPER/Effects` (macOS: `~/Library/Application Support/REAPER/Effects`) and the plugin directories, run through ysfx. Sliders as parameters, state stored in profiles. No graphics (`@gfx`) or MIDI. |
| Desktop app | egui. Light, dark and system themes, level meters, diagnostics. |
| Tray | StatusNotifierItem. Shows the service state, switches the mode, shows or hides the window, quits the app. Requires a tray host such as Waybar, KDE or Noctalia. |

Limitations:

- Native plugins (VST3, CLAP, Audio Unit, LV2, and LADSPA) are scanned in
  separate processes but run inside the service. A plugin that crashes during
  processing stops the service.
- VST2 plugins are not supported. Steinberg discontinued the VST2 SDK and
  stopped issuing new VST2 host licenses in October 2018, and native Apple
  Silicon VST2 support was never standardized. Use VST3, CLAP, Audio Unit, LV2,
  LADSPA, or JSFX instead. See [docs/vst2-decision.md](docs/vst2-decision.md).
- Use Otozane's effect cards to edit plugins. Plugin editor windows are deferred. See [PLAN.md](PLAN.md).

## Interface

<table>
  <tr>
    <td width="33%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/effects-dark.png">
        <img src="docs/screenshots/effects-light.png" width="100%" alt="Effects page: gain, noise suppression and noise gate cards with sliders, reorder buttons and bypass switches">
      </picture>
      <h4>Effects</h4>
      The chain is processed top to bottom. Each effect can be reordered, removed or bypassed.
    </td>
    <td width="33%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/profiles-dark.png">
        <img src="docs/screenshots/profiles-light.png" width="100%" alt="Profiles page: saved profiles with switch, rename, export and delete actions, a field for a new profile, and the Voice preset">
      </picture>
      <h4>Profiles</h4>
      Saved chains, import and export to <code>.toml</code>, built-in presets.
    </td>
    <td width="33%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/settings-dark.png">
        <img src="docs/screenshots/settings-light.png" width="100%" alt="Settings page showing microphone, channels, startup, theme and updates">
      </picture>
      <h4>Settings</h4>
      Microphone, channels, startup, theme, updates and audio diagnostics.
    </td>
  </tr>
</table>

### Updates

**Settings → Application** shows the installed version and checks
[GitHub releases](https://github.com/binido/Otozane/releases/latest) on request
or on the automatic schedule in `ui.toml`. A newer version shows its release
notes, channel-specific update instructions, and an **Open release page**
button. In Otozane 1.0, in-app installation is disabled on all release channels
(`Action::ReleasePage` only); updates are installed manually through your
package manager or the GitHub release page. Failed version checks leave the
installed app, audio service, and profiles untouched.

Release `SHA256SUMS` files are published alongside the release assets and verify
transfer integrity only (corruption or truncation), not cryptographic
authenticity.

| Install | Release asset | Manual update |
| --- | --- | --- |
| macOS app in Applications | `otozane-vX-macos-arm64.dmg` | Stop the audio service (**Settings → Diagnostics → Stop service**), quit Otozane, download the latest DMG from the release page, replace `Otozane.app` in **Applications**, reopen Otozane, and start the audio service so the new `otozaned` runs. If the virtual microphone driver changed, **Settings → Audio → Virtual microphone** prompts to reinstall it. |
| Debian/Ubuntu package | `otozane_X-1_<arch>.deb` | Stop the audio service (`systemctl --user stop otozane.service` or ensure `otozaned` has exited), download the `.deb` from the release page, install with `sudo apt install ./otozane_X-1_<arch>.deb`, then start Otozane and start the audio service afterward. |
| Fedora/openSUSE package | `otozane-X-1.<arch>.rpm` | Stop the audio service (`systemctl --user stop otozane.service` or ensure `otozaned` has exited), download the `.rpm` from the release page, install with `sudo dnf install ./otozane-X-1.<arch>.rpm` or `sudo zypper install ./otozane-X-1.<arch>.rpm`, then start Otozane and start the audio service afterward. |
| Tarball in a prefix, `~/.local` by default | `otozane-vX-linux-<arch>.tar.gz` | Stop the audio service (`systemctl --user stop otozane.service` or ensure `otozaned` has exited), download and extract the `.tar.gz`, enter the extracted directory, run `./install.sh` (with `--prefix` if non-default), then start Otozane and start the audio service afterward. Failed `install.sh` swaps roll back to the previous version. |
| Arch `otozane-bin` | `PKGBUILD` | Stop the audio service (`systemctl --user stop otozane.service` or ensure `otozaned` has exited), update with your AUR helper (for example `yay -S otozane-bin` or `paru -S otozane-bin`, or `makepkg -si` with the release `PKGBUILD`), then start Otozane and start the audio service afterward. |
| Unknown or unsupported method | none | Use the **Open release page** link to download the matching release. |

**Check automatically** looks for a new version while Otozane runs: every
6 hours, 12 hours, 1 day (default) or 1 week. The setting and the last check
time are saved in `ui.toml`, so a restart does not check again early. A found
update is announced in the window and the tray or menu bar entry becomes
**Update to X**. **Open release page** opens the GitHub release in your
browser so you can follow the manual update steps above when convenient.

## Install

The installer selects a package from the latest
[release](https://github.com/binido/Otozane/releases/latest). Supported
architecture: x86_64.

```sh
curl -fsSL https://raw.githubusercontent.com/binido/Otozane/main/scripts/install.sh | bash
```

| Distribution | Installed package |
|---|---|
| Arch, CachyOS, Manjaro, EndeavourOS | `otozane-bin`, built with `makepkg` from the release `PKGBUILD` |
| Debian 12+, Ubuntu 24.04+, Mint, Pop!_OS | `.deb` via `apt` |
| Fedora, openSUSE | `.rpm` via `dnf` or `zypper` |
| Other | Release tarball into `~/.local` |

Runtime requirements: PipeWire 0.3.49+, glibc 2.36+. RNNoise is built into the
release binaries; the Hush runtime and model ship in `/usr/lib/otozane/hush/`
(inside `Otozane.app` on macOS).

After installation, select **Otozane Microphone** as the input device in the
application you record with.

<details>
<summary>Manual installation from the release page</summary>

Arch family:

```sh
mkdir otozane-bin && cd otozane-bin
curl -fsSLO https://github.com/binido/Otozane/releases/latest/download/PKGBUILD
makepkg -si
```

Debian, Ubuntu:

```sh
sudo apt install ./otozane_<version>-1_amd64.deb
```

Fedora:

```sh
sudo dnf install ./otozane-<version>-1.x86_64.rpm
```

Any distribution, from the unpacked tarball:

```sh
./install.sh                # into ~/.local; use --prefix DIR for another location
./install.sh --uninstall
```

</details>

### macOS

macOS 26 or later, Apple Silicon.

The macOS DMG (`otozane-v<version>-macos-arm64.dmg`) is signed ad-hoc and is not
notarized. Apple Developer ID signing and notarization are deferred past 1.0,
so Gatekeeper prompts on first launch and updates are manual through the
[GitHub release page](https://github.com/binido/Otozane/releases/latest).

#### First launch and permissions

1. Download `otozane-v<version>-macos-arm64.dmg` from the
   [release page](https://github.com/binido/Otozane/releases/latest) and drag
   **Otozane** into **Applications**. Run Otozane from **Applications** rather
   than the mounted DMG or `Downloads` (macOS runs quarantined apps outside
   **Applications** from a read-only temporary copy via App Translocation).
2. On first launch, macOS Gatekeeper blocks the app because it is ad-hoc signed
   and not notarized. Open **Otozane.app** from **Applications** once, dismiss
   the Gatekeeper dialog, then open **System Settings → Privacy & Security**,
   click **Open Anyway**, and confirm.
3. Click **Start service** on the **Overview** page to start `otozaned`, then
   allow microphone access when macOS asks. If you denied the prompt earlier,
   enable Otozane in **System Settings → Privacy & Security → Microphone** and
   restart the audio service.
4. Click **Install** next to "Otozane Microphone is not installed" on the
   **Overview** page (or **Install** in **Settings → Audio → Virtual microphone**) and
   enter the administrator password. This installs the Core Audio HAL driver to
   `/Library/Audio/Plug-Ins/HAL/Otozane.driver` and restarts `coreaudiod`, so
   all system sound pauses for a moment.
5. Select **Otozane Microphone** as the input device in the application you record with.

#### Virtual microphone driver reinstall and recovery

**Settings → Audio → Virtual microphone** installs, reinstalls, or removes the
`Otozane.driver` bundle. When an upgraded `Otozane.app` ships a different
driver build, **Settings → Audio → Virtual microphone** shows
`Installed from another release. Reinstall it to match Otozane` and offers
**Reinstall**.

Before asking for administrator privileges, Otozane validates the bundled
driver's metadata, Apple Silicon executable, and code signature. During install
or reinstall, the replacement is staged outside `/Library/Audio/Plug-Ins/HAL/`,
assigned `root:wheel` ownership, and verified before swapping into place. If
validation or staging fails, Otozane leaves the existing driver in place. If
swapping or the `coreaudiod` restart fails, Otozane attempts to restore the
previous driver automatically; if restoring the backup also fails,
`Otozane.driver` may be absent from `/Library/Audio/Plug-Ins/HAL/`, and Otozane
keeps the backup on disk and reports its path so you can either retry
**Install** in **Settings → Audio → Virtual microphone** or move the reported backup
back to `/Library/Audio/Plug-Ins/HAL/Otozane.driver` and run
`sudo killall coreaudiod`. Failures appear both as a notification and inline in
**Settings → Audio → Virtual microphone** (cancelling the password dialog reports
`Cancelled` without keeping an error banner).

#### Manual updates

In-app installation is disabled in Otozane 1.0. When **Settings → Application**
reports a new version, use **Open release page** and upgrade manually:

1. Stop the audio service from **Settings → Diagnostics → Stop service**,
   then quit Otozane.
2. Download the new `otozane-v<version>-macos-arm64.dmg` from the GitHub
   release page. You can optionally check `SHA256SUMS` to verify download
   transfer integrity (not cryptographic authenticity).
3. Open the DMG and drag **Otozane** into **Applications**, replacing the
   previous `Otozane.app`. Existing settings and profiles in
   `~/Library/Application Support/Otozane/` are preserved.
4. Reopen Otozane. Because the replacement bundle is ad-hoc signed, repeat the
   **System Settings → Privacy & Security → Open Anyway** approval if Gatekeeper
   prompts, and re-allow microphone access if prompted.
5. Start the audio service (**Start service** on **Overview** if it does not
   start automatically) so the updated `otozaned` runs.
6. Check **Settings → Audio → Virtual microphone** and click **Reinstall** if it
   reports that the installed driver is from another release.

Differences from Linux:

- Otozane Microphone is a HAL driver, so it stays in the device list while the
  service is stopped and outputs silence then. The driver checks the Core Audio
  client bundle ID (`io.github.binido.otozane.service`) and drops writes from
  other apps so system or application audio does not leak into the microphone.
- **Automatic** skips virtual devices (BlackHole, Otozane Microphone and the
  like), even when one is the system default input.
- Devices running at other rates (Bluetooth headsets at 16 kHz, outputs at
  44.1 kHz) are resampled to and from 48 kHz.
- **Settings → Startup and closing → Start processing at login** installs a launchd agent,
  `~/Library/LaunchAgents/io.github.binido.otozane.plist`, pointing at the
  service inside `Otozane.app`. After moving the app, turn the option off and on again.
- The window uses the system frame. A microphone icon in the menu bar shows the
  service state, switches **On / No effects / Muted**, shows the window and quits.
  By default, closing the window hides it. The menu bar icon or the Dock icon brings it back.
- VST3 plugins load native Apple Silicon or universal bundles from
  `~/Library/Audio/Plug-Ins/VST3`, `/Library/Audio/Plug-Ins/VST3` and any
  configured `plugin_dirs`. Intel-only bundles are rejected with a diagnostic.

### Start with the session

Both options are off by default.

- **Settings → Startup and closing → Start processing at login** writes `~/.config/systemd/user/otozane.service`
  pointing at the `otozaned` binary next to the app, and enables it. After moving
  the binaries, turn the option off and on again.
- **Settings → Startup and closing → Open in tray at login** writes `~/.config/autostart/otozane.desktop`,
  which starts the app with `--hidden` (tray only, no window). Available only
  while a tray host is running.

<details>
<summary>Enable the service manually</summary>

```sh
install -Dm755 target/release/otozaned ~/.local/bin/otozaned
install -Dm644 packaging/otozane.service ~/.config/systemd/user/otozane.service
systemctl --user daemon-reload
systemctl --user enable --now otozane
```

</details>

By default, closing the window hides it when a tray host is available. The service
continues to run.

### Stop processing on close

Turn on **Settings → Startup and closing → Stop processing on close**
to start audio processing when you open Otozane and stop it when you close the
window. The window and its tray or menu bar icon exit. **Otozane Microphone**
remains selected in recording apps and outputs silence until you reopen Otozane.
On Linux a small part of the service keeps the PipeWire device alive while
processing is stopped. macOS uses the installed virtual microphone driver.
This setting is off by default. Turning it on turns off and disables login start.

## Build from source

Requirements:

- Linux with PipeWire and WirePlumber (developed on CachyOS, PipeWire 1.6).
- Rust stable 1.95+, `clang` (for PipeWire bindings), `pkgconf`.
- System libraries `pipewire` and `rnnoise`. On Arch: `pacman -S pipewire rnnoise clang`.
- For Hush Noise Suppression: `git` and `scripts/build-hush.sh` (Linux and macOS), which builds
  the Hush runtime from source into `third_party/hush` (about 2 minutes). Without
  it Otozane works, and a Hush effect shows "Hush is not installed".

```sh
cargo build --release
./target/release/otozaned &      # audio service
./target/release/otozane          # desktop app; can start the service itself
```

Add the app to the application menu:

```sh
install -Dm644 packaging/otozane.svg ~/.local/share/icons/hicolor/scalable/apps/otozane.svg
install -Dm644 packaging/otozane.desktop ~/.local/share/applications/otozane.desktop
```

The desktop entry runs `otozane` from `PATH`.

On macOS (Rust, Xcode command line tools, `cmake`):

```sh
scripts/build-rnnoise.sh          # once: static RNNoise into third_party/rnnoise
scripts/build-hush.sh             # once: Hush runtime into third_party/hush
scripts/build-driver.sh           # once: Otozane.driver into third_party/driver
cargo build --release
scripts/package-macos.sh 0.3.0 dist   # optional: Otozane.app in a .dmg
```

Releases are built by [`.github/workflows/release.yml`](.github/workflows/release.yml)
when a `vX.Y.Z` tag matching the version in `Cargo.toml` is pushed.

## Configuration

Location: `$XDG_CONFIG_HOME/otozane/` (usually `~/.config/otozane/`).
On macOS: `~/Library/Application Support/Otozane/`, or `$XDG_CONFIG_HOME/otozane/` when it is set.

| File | Contents |
|---|---|
| `config.toml` | Selected microphone, processing on/off, active profile, channel count |
| `profiles/<name>.toml` | Effect chains |
| `ui.toml` | UI theme and update checks |

Example profile:

```toml
[[chain]]
id = 1
kind = "rnnoise"
enabled = true
params = { mix = 100.0, vad_threshold = 0.0, vad_grace = 200.0 }

[[chain]]
id = 2
kind = "compressor"
params = { threshold = -18.0, ratio = 3.0 }
```

## Coexistence with EasyEffects

Otozane runs alongside EasyEffects and does not change its configuration.

With **Process all inputs** enabled, EasyEffects may move recording applications
onto its own source. Otozane's internal streams are excluded from this.
Applications that record from Otozane Microphone can still be moved; exclude them
in EasyEffects if needed.

## Documentation

| Document | Contents |
|---|---|
| [ARCHITECTURE.md](ARCHITECTURE.md) | Design and real-time model |
| [DEVELOPMENT.md](DEVELOPMENT.md) | Building, testing, verification scripts |
| [PLAN.md](PLAN.md) | Roadmap and status |
| [THIRD_PARTY.md](THIRD_PARTY.md) | Bundled assets and dependency licenses |

## License

MIT, see [LICENSE](LICENSE). Bundled fonts and icons keep their own licenses,
listed in [THIRD_PARTY.md](THIRD_PARTY.md).
