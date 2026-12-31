# Installation and Updates

This guide covers installing Otozane from prebuilt releases, configuring login startup or stop-on-close behavior, managing the macOS virtual microphone driver, and upgrading across release channels. To compile from source, see the [Development guide](development.md#setup).

## Requirements

| Platform | Requirements |
| --- | --- |
| **Linux (`x86_64`)** | PipeWire `0.3.49+` with WirePlumber, glibc `2.36+` (Debian 12+ / Ubuntu 24.04+ / Fedora / openSUSE / Arch family). RNNoise is linked statically into release binaries; the Hush runtime and model ship under `/usr/lib/otozane/hush/`. |
| **macOS (`arm64`)** | macOS 26 or later on Apple Silicon. RNNoise, ysfx (JSFX), the Hush runtime, and `Otozane.driver` ship inside `Otozane.app`. |

## Automatic installer

Run the installer script to detect your operating system and CPU, download the latest release asset, verify its transfer checksum against `SHA256SUMS`, and install it:

```bash
curl -fsSL https://raw.githubusercontent.com/binido/Otozane/main/scripts/install.sh | bash
```

| Platform | Package selected |
| --- | --- |
| macOS 26+ on Apple Silicon | `otozane-v<version>-macos-arm64.dmg` via `hdiutil` and `ditto` into `/Applications` |
| Arch, CachyOS, Manjaro, EndeavourOS | `otozane-bin` built locally with `makepkg` from the release `PKGBUILD` |
| Debian 12+, Ubuntu 24.04+, Mint, Pop!_OS | `otozane_<version>-1_amd64.deb` via `apt-get` |
| Fedora, openSUSE | `otozane-<version>-1.x86_64.rpm` via `dnf` or `zypper` |
| Other `x86_64` distributions | `otozane-v<version>-linux-x86_64.tar.gz` extracted into `~/.local` |

On macOS, the script verifies the staged app with `codesign` before replacing an existing copy. Stop the service and quit Otozane before upgrading. If you cannot write to `/Applications`, append `-s -- --prefix "$HOME/Applications"` to the `bash` command. Continue with [first launch and permissions](#first-launch-and-permissions). The driver requires separate approval. The `--uninstall` flag is for Linux tarballs only.

Optional installer environment variables:

- `OTOZANE_VERSION=<X.Y.Z>` — install a specific release instead of `latest`.
- `OTOZANE_FORMAT=tarball|deb|rpm|arch` — override automatic package-manager detection on Linux.

## Linux installation

### Manual package installation

Download the release asset from [GitHub Releases](https://github.com/binido/Otozane/releases/latest):

- **Arch family (`PKGBUILD`):**

  ```bash
  mkdir otozane-bin && cd otozane-bin
  curl -fsSLO https://github.com/binido/Otozane/releases/latest/download/PKGBUILD
  makepkg -si
  ```

- **Debian / Ubuntu (`.deb`):**

  ```bash
  sudo apt install ./otozane_<version>-1_amd64.deb
  ```

- **Fedora / openSUSE (`.rpm`):**

  ```bash
  sudo dnf install ./otozane-<version>-1.x86_64.rpm
  # openSUSE:
  sudo zypper install ./otozane-<version>-1.x86_64.rpm
  ```

- **Tarball (`.tar.gz`):**

  Extract the archive, enter the extracted directory, and run:

  ```bash
  ./install.sh                  # installs into ~/.local
  ./install.sh --prefix /path   # installs into a custom prefix
  ```

  `install.sh` stages all files before swapping them into place and restores the previous installation automatically if a file swap fails. To remove a tarball installation while keeping configuration in `~/.config/otozane/`:

  ```bash
  ./install.sh --uninstall
  # or remotely:
  curl -fsSL https://raw.githubusercontent.com/binido/Otozane/main/scripts/install.sh | bash -s -- --uninstall
  ```

After installation, start **Otozane**, verify your microphone is active on **Overview**, and select **Otozane Microphone** as the input device in your recording or call app.

## macOS installation

Release DMGs (`otozane-v<version>-macos-arm64.dmg`) are ad-hoc signed and not notarized. Apple Developer ID signing and notarization are deferred past 1.0.

### First launch and permissions

1. If installing manually, download `otozane-v<version>-macos-arm64.dmg` from [GitHub Releases](https://github.com/binido/Otozane/releases/latest) and drag **Otozane** into **Applications**.
   - Always launch **Otozane.app** from **Applications**, not from the mounted DMG or `Downloads`. macOS runs quarantined apps outside **Applications** from a read-only temporary path (App Translocation).
2. Open **Otozane.app** once. If Gatekeeper blocks it, dismiss the warning, open **System Settings → Privacy & Security**, click **Open Anyway**, and confirm.
3. On the **Overview** page, click **Start service** to start `otozaned`, and allow microphone access when macOS prompts. If you denied it earlier, enable Otozane in **System Settings → Privacy & Security → Microphone** and restart the audio service.
4. Click **Install** next to *"Install Otozane Microphone to use it in other apps."* on **Overview** (or open **Settings → Audio → Virtual microphone** and click **Install**), then enter your administrator password.
   - Installing copies `Otozane.driver` into `/Library/Audio/Plug-Ins/HAL/Otozane.driver` and restarts `coreaudiod`, briefly pausing system audio.
5. Select **Otozane Microphone** in Discord, OBS, browsers, or any other app.

### Virtual microphone driver management and recovery

Open **Settings → Audio → Virtual microphone** to install, reinstall, or remove `/Library/Audio/Plug-Ins/HAL/Otozane.driver`.

- When a newer `Otozane.app` ships a changed driver executable, **Settings → Audio → Virtual microphone** displays *"Installed from another release. Reinstall it to match Otozane"* and offers **Reinstall**.
- Before requesting administrator credentials, Otozane validates the bundled driver metadata, Apple Silicon `arm64` slice, and code-signature seal. During elevation, the driver is staged outside `HAL/` with `root:wheel` ownership and verified before swapping into place.
- If a reinstall or `coreaudiod` restart fails, Otozane attempts to restore the previous driver automatically. If restoring the backup also fails, Otozane preserves the backup directory on disk and displays its path so you can either retry **Install** or restore it manually:

  ```bash
  sudo mv "<reported-backup-path>" /Library/Audio/Plug-Ins/HAL/Otozane.driver
  sudo killall coreaudiod
  ```

- Cancelling the administrator password dialog reports `Cancelled` without modifying the existing driver.

### Behavioral differences on macOS

- **Virtual microphone lifetime**: `Otozane.driver` is a Core Audio HAL plug-in, so **Otozane Microphone** remains visible in other apps and emits digital silence while `otozaned` is stopped. Only `otozaned` (bundle ID `io.github.binido.otozane.service`) is allowed to write audio to it; writes from other apps are dropped.
- **Resampling**: Physical microphones running at rates other than 48 kHz (such as 44.1 kHz interfaces or 16 kHz Bluetooth headsets) are resampled to 48 kHz internally. **Settings → Audio → Input sample rate** lets you choose **Auto**, **44.1 kHz**, or **48 kHz**.
- **Menu bar and window**: Closing the window hides it by default; click the menu bar icon or Dock icon to reopen it.

## Session startup and stop-on-close

Configure background behavior under **Settings → Startup and closing**. All three options are off by default.

| Setting | Platform | Behavior |
| --- | --- | --- |
| **Start processing at login** | Linux, macOS | Linux: writes and enables `~/.config/systemd/user/otozane.service` pointing to `otozaned` beside the app. macOS: installs `~/Library/LaunchAgents/io.github.binido.otozane.plist` pointing inside `Otozane.app`. If you move the binaries or app bundle, toggle this option off and back on. |
| **Open in tray at login** | Linux (when a tray host is running) | Writes `~/.config/autostart/otozane.desktop` launching `otozane --hidden`. |
| **Stop processing on close** | Linux, macOS | Starts audio processing when you open the window and stops it when you close the window (exiting the tray/menu bar icon too). Turning this on disables and turns off login start. **Otozane Microphone** remains available to recording apps and outputs silence until you reopen Otozane. |

<details>
<summary>Enabling the Linux systemd user service manually (source builds)</summary>

```bash
install -Dm755 target/release/otozaned ~/.local/bin/otozaned
install -Dm644 packaging/otozane.service ~/.config/systemd/user/otozane.service
systemctl --user daemon-reload
systemctl --user enable --now otozane.service
```

</details>

## Updating Otozane

**Settings → Application** checks [GitHub Releases](https://github.com/binido/Otozane/releases/latest) on demand or automatically (**Check for updates automatically**: every `6 hours`, `12 hours`, `1 day` default, or `1 week`). Preferences and last check timestamp are stored in `ui.toml`.

> [!NOTE]
> In Otozane 1.0, in-app update installation is disabled on all release channels. Otozane displays release notes, channel-specific instructions, and an **Open release page** button. Published `SHA256SUMS` files verify download transfer integrity only (corruption or truncation), not cryptographic authenticity. See [Update trust matrix](update-trust-matrix.md).

Settings and profiles (`~/.config/otozane/` on Linux; `~/Library/Application Support/Otozane/` on macOS) are preserved across upgrades.

| Install channel | Release asset | Upgrade steps |
| --- | --- | --- |
| **macOS (`Applications`)** | `otozane-v<ver>-macos-arm64.dmg` | 1. Stop the service (**Settings → Diagnostics → Stop service**) and quit Otozane.<br>2. Download the new DMG and drag **Otozane** into **Applications**, replacing the old bundle.<br>3. Reopen Otozane (repeat **Open Anyway** / microphone approval if prompted) and click **Start service**.<br>4. Open **Settings → Audio → Virtual microphone** and click **Reinstall** if prompted. |
| **Debian / Ubuntu** | `otozane_<ver>-1_amd64.deb` | Stop the service (`systemctl --user stop otozane.service` or **Stop service**), run `sudo apt install ./otozane_<ver>-1_amd64.deb`, then restart Otozane and the audio service. |
| **Fedora / openSUSE** | `otozane-<ver>-1.x86_64.rpm` | Stop the service (`systemctl --user stop otozane.service` or **Stop service**), run `sudo dnf install ./otozane-<ver>-1.x86_64.rpm` (or `sudo zypper install ...`), then restart Otozane and the audio service. |
| **Linux tarball** | `otozane-v<ver>-linux-x86_64.tar.gz` | Stop the service (`systemctl --user stop otozane.service` or **Stop service**), extract the archive, enter the extracted directory, run `./install.sh` (adding `--prefix DIR` if non-default), then start Otozane and the service. |
| **Arch (`otozane-bin`)** | `PKGBUILD` | Stop the service (`systemctl --user stop otozane.service` or **Stop service**), update via your AUR helper (`yay -S otozane-bin` / `paru -S otozane-bin`) or `makepkg -si` with the release `PKGBUILD`, then restart Otozane and the service. |
