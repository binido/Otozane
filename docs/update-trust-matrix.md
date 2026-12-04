# Update trust matrix for Otozane 1.0

This specification resolves [#52](https://github.com/binido/Otozane/issues/52)
against the [1.0 installation and publication milestone](../PLAN.md#3-make-installation-and-publication-repeatable)
and [audit finding C-22](../audit/REMEDIATION.md). It defines the update trust
policy and per-channel fallback behavior for #53 to implement directly.

## Decision summary

**Otozane 1.0 disables in-app installation on all release channels.**

- **Version checks and release notes remain enabled on every channel.** The app
  continues to query GitHub Releases over HTTPS, compare semantic versions,
  display release notes, and honor the automatic check schedule in `ui.toml`.
- **Every channel routes installation to `Action::ReleasePage` with a named
  fallback** (package manager / AUR helper or the GitHub release page).
- **Same-release unsigned `SHA256SUMS` is integrity data only.** Because
  `SHA256SUMS` is generated and uploaded alongside the release assets in the
  same mutable GitHub release
  ([`.github/workflows/release.yml`](../.github/workflows/release.yml)), it
  detects accidental download corruption or truncation, not tampering or
  signer identity.
- **No channel currently meets the roadmap's in-app installation rule**
  ("independently authenticated packages or a signed manifest verified by
  Otozane"). macOS remains ad-hoc signed and manual by roadmap policy; Linux
  `.deb`, `.rpm`, and `.tar.gz` artifacts are unsigned; and Arch `otozane-bin`
  belongs to pacman/AUR.

## Current updater baseline

| Module / script | Current behavior traced |
| --- | --- |
| [`update.rs`](../crates/otozane-ui/src/update.rs) | Owns the background update worker, `Prefs` / `Interval` scheduling, `Action::{Update, ReleasePage}`, `Phase` state machine, and `open_page` browser launcher. |
| [`update_release.rs`](../crates/otozane-ui/src/update_release.rs) | Queries `https://api.github.com/repos/binido/Otozane/releases/latest` over HTTPS with size/time limits, compares semver tags, and downloads exact asset names verified only against the same release's unsigned `SHA256SUMS`. |
| [`update_backend.rs`](../crates/otozane-ui/src/update_backend.rs) | Connects `update_release` to platform selection. Currently returns `Action::Update` for macOS bundles and Linux `.deb`, `.rpm`, and prefix tarball installs, and `Action::ReleasePage` only for Arch and unrecognized installs. |
| [`update_macos.rs`](../crates/otozane-ui/src/update_macos.rs) | Detects writable `Otozane.app` outside `/AppTranslocation/`, checks `codesign --verify --deep --strict` (ad-hoc structural consistency only), strips `com.apple.quarantine`, and swaps the bundle via a detached shell helper. Also provides `driver_state()` for post-upgrade HAL driver comparison. |
| [`update_linux.rs`](../crates/otozane-ui/src/update_linux.rs) | Detects `Arch`, `Deb`, `Rpm`, `User { prefix }`, or `Unknown`. Installs `.deb` via `pkexec /usr/bin/apt-get install -y`, `.rpm` via `pkexec /usr/bin/dnf install -y` or `pkexec /usr/bin/zypper --non-interactive install --allow-unsigned-rpm`, and tarballs via `tar --no-same-owner -xzf` plus `Swap` rollback. |
| [`package-macos.sh`](../scripts/package-macos.sh) | Builds `Otozane.app` and `otozane-v<ver>-macos-arm64.dmg` with ad-hoc `codesign --sign -` (no Developer ID, no notarization). |
| [`package-linux.sh`](../scripts/package-linux.sh) | Builds unsigned `.tar.gz`, `.deb` (`dpkg-deb`), and `.rpm` (`rpmbuild` with [`otozane.spec`](../packaging/linux/otozane.spec)). |
| [`release.yml`](../.github/workflows/release.yml) & [`PKGBUILD.in`](../packaging/linux/PKGBUILD.in) | Generates `PKGBUILD` (referencing the release tarballs and their SHA-256 digests) and unsigned `SHA256SUMS`, then publishes all assets to the GitHub release using `GITHUB_TOKEN`. No signing keys exist in CI. |
| [`install.sh`](../scripts/install.sh) | Manual CLI installer that fetches the release asset and checks same-release `SHA256SUMS` (transfer integrity only), then invokes `makepkg`, `apt-get`, `dnf`/`zypper --allow-unsigned-rpm`, or tarball extraction. For tarballs, `install_files` overwrites `otozane` and `otozaned` before copying `lib/otozane` under `set -e` without backup/rollback and does not stop a running `otozaned`. |

## Per-channel trust matrix (1.0)

Every channel below keeps in-app version checks and release notes (`update_release::check`).
None is permitted to perform in-app download, staging, or installation in 1.0.

| Channel | Installation detection | Platform, arch & asset binding | Trusted verifier & scope (current) | Permitted 1.0 action | Named fallback & user guidance |
| --- | --- | --- | --- | --- | --- |
| **macOS DMG** | Running executable inside `*.app/Contents/MacOS/otozane` with `CFBundleIdentifier == io.github.binido.otozane` ([`update_macos::detect_in`](../crates/otozane-ui/src/update_macos.rs)). | macOS `aarch64` (Apple Silicon) -> `otozane-v<ver>-macos-arm64.dmg`. Non-`aarch64` has no release asset. | **None.** Ad-hoc `codesign --verify` checks only internal bundle seal, not signer identity. Same-release `SHA256SUMS` is integrity only. Developer ID / notarization is deferred past 1.0. | Check + release notes only (`Action::ReleasePage`). | **Release page.** Direct the user to download the latest DMG from the GitHub release page, replace `Otozane.app`, and reopen Otozane. Keep `Settings -> Virtual microphone` driver-mismatch detection (`driver_state()`) for post-upgrade driver reinstall. |
| **Debian / Ubuntu (`.deb`)** | Executable at `/usr/bin/otozane` owned by dpkg (`/var/lib/dpkg/info/otozane.list` lists the executable) ([`update_linux::Install::detect_at`](../crates/otozane-ui/src/update_linux.rs)). | Linux `x86_64` -> `otozane_<ver>-1_amd64.deb`; `aarch64` -> `otozane_<ver>-1_arm64.deb`. | **None.** `.deb` is unsigned and not served from a GPG-signed APT repository. `apt-get install ./file.deb` performs no cryptographic signature verification before running as root. Same-release `SHA256SUMS` is integrity only. | Check + release notes only (`Action::ReleasePage`). | **Release page + package manager.** Direct the user to download the matching `.deb` from the GitHub release page and install it with `sudo apt install ./otozane_<ver>-1_<arch>.deb` (or re-run the documented install flow), then restart Otozane. |
| **Fedora / openSUSE (`.rpm`)** | Executable at `/usr/bin/otozane` owned by RPM (`rpm -qf --queryformat %{NAME}` returns `otozane`). | Linux `x86_64` -> `otozane-<ver>-1.x86_64.rpm`; `aarch64` -> `otozane-<ver>-1.aarch64.rpm`. | **None.** `.rpm` is unsigned and not served from a GPG-signed repository. Local `dnf install` skips local GPG checks by default and `zypper` explicitly passed `--allow-unsigned-rpm`. Same-release `SHA256SUMS` is integrity only. | Check + release notes only (`Action::ReleasePage`). | **Release page + package manager.** Direct the user to download the matching `.rpm` from the GitHub release page and install it with `sudo dnf install ./otozane-<ver>-1.<arch>.rpm` or `sudo zypper install ./otozane-<ver>-1.<arch>.rpm`, then restart Otozane. |
| **Arch (`PKGBUILD` / `otozane-bin`)** | Executable at `/usr/bin/otozane` with `/var/lib/pacman/local/otozane-*` present. | Linux `x86_64` / `aarch64` -> `PKGBUILD` (consumes `otozane-v<ver>-linux-<arch>.tar.gz` with embedded SHA-256). | **External package manager workflow.** Pacman/AUR owns system package upgrades; Otozane must not bypass pacman. | Check + release notes only (`Action::ReleasePage`). | **Package manager / AUR helper + release page.** Show the AUR upgrade hint (`yay -S otozane-bin` or `paru -S otozane-bin`, or `makepkg -si` with the release `PKGBUILD`) and link to the GitHub release page. |
| **Linux tarball** | Executable at `<prefix>/bin/otozane` where `<prefix>` is not `/` or `/usr` and `<prefix>/lib/otozane` is a directory (default `~/.local`). | Linux `x86_64` -> `otozane-v<ver>-linux-x86_64.tar.gz`; `aarch64` -> `otozane-v<ver>-linux-aarch64.tar.gz`. | **None.** Tarball is unsigned; same-release `SHA256SUMS` is integrity only. | Check + release notes only (`Action::ReleasePage`). | **Release page.** Direct the user to stop the running audio service (for example `systemctl --user stop otozane.service`, or stop the service from Otozane), download the matching `.tar.gz` from the GitHub release page, extract it and enter the extracted directory, run `./install.sh` (with `--prefix` if non-default), and then start Otozane and start the audio service (`systemctl --user start otozane.service` if enabled, or **Start service** in the app when no user unit exists and stop-on-close is disabled) so the new `otozaned` runs. **Rollback gap:** current `scripts/install.sh` overwrites binaries before copying `lib/otozane` without restore-on-error and does not yet satisfy `PLAN.md`'s requirement that failed upgrades leave the previous version usable (prerequisite below). |
| **Unknown / unsupported** | Dev builds, hand-copied binaries, macOS outside `.app` / App Translocation / read-only folder, or unsupported CPU arch. | No bound asset. | **None.** | Check + release notes only (`Action::ReleasePage`). | **Release page.** Show a generic hint pointing to the GitHub release page. |

## Enforcement contract for #53

Issue #53 implements this matrix directly without introducing signing keys or
new cryptographic dependencies:

1. **Preserve version checks and release notes.** Keep `update_release::check`,
   automatic scheduling (`Prefs`, `Interval`, `ui.toml`), tray/menu-bar
   announcements, and the release notes view in `Settings -> Updates`.
2. **Enforce `Action::ReleasePage` on every channel.** In `update_backend.rs`,
   both macOS and Linux selection must return `Action::ReleasePage { hint }`
   with the channel-specific fallback hint from the matrix above. Never return
   `Action::Update` for any channel in 1.0.
3. **Eliminate unauthenticated install execution.** Ensure no UI action or
   backend path invokes in-app asset download, `pkexec` package installation,
   tarball overwrite, `xattr -dr com.apple.quarantine`, or the macOS bundle
   swap helper (`update_macos::stage` / `Staged::restart`). Remove or gate dead
   in-app install code paths cleanly while keeping `update_macos::driver_state()`
   and `update_linux::Install::detect()` (for accurate per-channel hints).
4. **Add recoverable rollback to `scripts/install.sh` before retiring in-app
   `Swap` (prerequisite).** Because `scripts/install.sh` currently overwrites
   `otozane` and `otozaned` before copying `lib/otozane` and exits under
   `set -e` without restoring previous files, it does not currently satisfy
   `PLAN.md`'s requirement that failed upgrades leave the previous version
   usable. Either in #53 or in a linked prerequisite landed before disabling
   in-app `Swap` for tarball installs, update `scripts/install.sh` to stage
   and swap (or back up and restore on failure) so a partial or failed manual
   tarball upgrade leaves the prior installation intact. Keep the tarball
   fallback hint aligned with stopping the audio service before running
   `install.sh` and starting Otozane plus the audio service (`otozane.service`
   or **Start service** in the app) afterward.
5. **Preserve failure safety and existing installation.** Failed version checks
   (offline, rate-limited, HTTP error, invalid JSON/tag) must report an
   actionable error and leave the running installation and `current_version`
   unchanged.
6. **Align documentation and honesty about `SHA256SUMS`.** Update `README.md`,
   `DEVELOPMENT.md`, and `ARCHITECTURE.md` in #53 so they describe manual
   updates via the release page or package manager and explicitly state that
   `SHA256SUMS` verifies transfer integrity only, not cryptographic authenticity.
7. **Audit impact.** Disabling unauthenticated in-app installation resolves
   C-22 for 1.0 and removes live exposure to C-23 (macOS bundle swap recovery),
   C-26 (failed Linux update with Holding daemon), and C-27 (in-app tar
   extraction).

## Criteria for re-enabling in-app installation (post-1.0)

A channel may only move from `Action::ReleasePage` to `Action::Update` in a
future release after meeting one of the two trust roots below and passing
rollback verification so that any failed download, verification, or install
leaves the installed version usable.

### Option 1: Independently authenticated native packages

- **macOS DMG:** Signed with an Apple Developer ID certificate, notarized by
  Apple, and verified before swap against a pinned Team ID and designated
  requirement (`codesign --verify --deep --strict -R ...`). Do not strip
  `com.apple.quarantine` to bypass Gatekeeper.
- **Debian `.deb`:** Published in a GPG-signed APT repository (`InRelease`)
  trusted via a keyring under `/etc/apt/keyrings/`, updated through APT
  repository metadata rather than local unsigned `.deb` files.
- **Fedora / openSUSE `.rpm`:** Signed with `rpmsign` using a maintainer GPG
  key imported into the RPM keyring, installed with signature verification
  enforced (never `--allow-unsigned-rpm`; require `localpkg_gpgcheck=1`).

### Option 2: Signed release manifest verified by Otozane

If a future release enables in-app installation using an Otozane-verified
signed manifest (for example, for the Linux tarball channel), it must specify
and implement all five controls before flipping `Action::Update`:

- **Key ownership:** The signing private key is owned by the maintainer and
  kept offline (or in an isolated signing custody separate from ordinary
  repository write tokens). Routine CI `GITHUB_TOKEN` permissions must not be
  able to mint valid signatures.
- **Public key pinning:** The verification public key (for example, an Ed25519
  / minisign public key) is compiled into the `otozane` binary as a static
  constant, never fetched from GitHub at runtime.
- **Signature and payload binding:** A detached signature covers a canonical
  manifest that binds the release version/tag, target OS and architecture,
  exact asset filename, and SHA-256 digest of the asset. The updater must
  verify the signature first, confirm the manifest version matches the checked
  release and is strictly newer than `app_version()`, and then verify the
  downloaded asset's SHA-256 against the signed manifest.
- **Key rotation:** The binary pins a small set of trusted public keys
  (current + successor, identified by key ID) for at least one release cycle
  before retiring a key. Emergency revocation ships a release removing the
  compromised key ID.
- **Older and unsigned releases:** Any release lacking a valid signature from a
  pinned key (including 0.6.x and unsigned 1.0.x releases) must fail closed
  to `Action::ReleasePage` (manual update) and must never fall back to
  unsigned `SHA256SUMS`.
