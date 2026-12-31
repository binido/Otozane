# Update Trust Matrix (Otozane 1.0)

This specification defines the implemented 1.0 update trust policy (resolving [#52](https://github.com/binido/Otozane/issues/52), [#53](https://github.com/binido/Otozane/issues/53), and [audit finding C-22](../audit/REMEDIATION.md)) and the security prerequisites required before re-enabling in-app installation after 1.0.

## Policy summary

**Otozane 1.0 disables in-app update installation on every release channel.**

- **Version checks and release notes stay enabled**: `otozane` queries `https://api.github.com/repos/binido/Otozane/releases/latest` over HTTPS, compares semantic versions, displays release notes, and honors automatic check intervals saved in `ui.toml`.
- **Every channel routes to `Action::ReleasePage { hint }`**: Both `update_backend.rs` and the platform modules (`update_linux.rs`, `update_macos.rs`) fail closed on `stage()`, `apply()`, `install()`, and `restart()` without downloading assets or modifying installed files.
- **Same-release `SHA256SUMS` is integrity data only**: Because `SHA256SUMS` is generated and uploaded alongside the binaries inside the same mutable GitHub release by [`.github/workflows/release.yml`](../.github/workflows/release.yml), it detects download corruption or truncation, not tampering or signer identity.
- **Rollback safety for manual tarball installs**: `scripts/install.sh` stages all files into a temporary directory under the target prefix, backs up replaced files before moving new files into place, and automatically restores backups if any swap step fails (verified by `scripts/tests/test_install_rollback.sh`).

## Implemented modules

| Module / script | Current 1.0 implementation |
| --- | --- |
| [`crates/otozane-ui/src/update.rs`](../crates/otozane-ui/src/update.rs) | Background update worker, `Prefs`/`Interval` scheduling, `Phase` state machine, `Action::ReleasePage`, and browser launcher. |
| [`crates/otozane-ui/src/update_release.rs`](../crates/otozane-ui/src/update_release.rs) | Bounded HTTPS fetch of `/releases/latest` and semver comparison. Never invoked for asset downloads in 1.0. |
| [`crates/otozane-ui/src/update_backend.rs`](../crates/otozane-ui/src/update_backend.rs) | Connects release checks to platform hints; always returns `Action::ReleasePage { hint }` and fails closed on `stage`/`apply`/`restart`. |
| [`crates/otozane-ui/src/update_macos.rs`](../crates/otozane-ui/src/update_macos.rs) | Detects writable `Otozane.app` outside `/AppTranslocation/`, checks `arm64` asset name, compares bundled vs. installed HAL driver bytes (`driver_state()`), and fails closed on `stage()`/`Staged::restart()`. |
| [`crates/otozane-ui/src/update_linux.rs`](../crates/otozane-ui/src/update_linux.rs) | Detects `Arch`, `Deb`, `Rpm`, `User { prefix }`, or `Unknown`, returning channel-specific manual upgrade commands; fails closed on `install()`/`restart()`. |
| [`scripts/install.sh`](../scripts/install.sh) | CLI installer checking `SHA256SUMS` (transfer integrity) before invoking `makepkg`, `apt-get`, `dnf`/`zypper`, or staging a Linux tarball or macOS app with automatic rollback on failure. |

## Per-channel trust matrix (1.0)

| Channel | Detection rule | Release asset | Cryptographic verifier (1.0) | 1.0 action | User fallback |
| --- | --- | --- | --- | --- | --- |
| **macOS DMG** | Executable inside `*.app/Contents/MacOS/otozane` with bundle ID `io.github.binido.otozane` | `otozane-v<ver>-macos-arm64.dmg` | **None** (ad-hoc `codesign` checks internal bundle seal only; not notarized) | `Action::ReleasePage` | Stop service, quit, download DMG from release page, replace `Otozane.app`, reopen, start service, reinstall HAL driver if prompted. |
| **Debian / Ubuntu (`.deb`)** | `/usr/bin/otozane` listed in `/var/lib/dpkg/info/otozane.list` | `otozane_<ver>-1_amd64.deb` | **None** (unsigned local `.deb`, not a GPG-signed APT repo) | `Action::ReleasePage` | Stop service, download `.deb`, run `sudo apt install ./otozane_<ver>-1_amd64.deb`, restart Otozane and service. |
| **Fedora / openSUSE (`.rpm`)** | `/usr/bin/otozane` owned by RPM package `otozane` | `otozane-<ver>-1.x86_64.rpm` | **None** (unsigned local `.rpm`, not a GPG-signed repo) | `Action::ReleasePage` | Stop service, download `.rpm`, run `sudo dnf install` or `sudo zypper install`, restart Otozane and service. |
| **Arch (`otozane-bin`)** | `/usr/bin/otozane` with `/var/lib/pacman/local/otozane-*` | `PKGBUILD` | Managed by pacman / AUR workflow | `Action::ReleasePage` | Stop service, update via AUR helper (`yay`/`paru -S otozane-bin`) or `makepkg -si`, restart Otozane and service. |
| **Linux tarball** | `<prefix>/bin/otozane` (outside `/` and `/usr`) with `<prefix>/lib/otozane` dir | `otozane-v<ver>-linux-x86_64.tar.gz` | **None** (unsigned tarball) | `Action::ReleasePage` | Stop service, download and extract `.tar.gz`, run `./install.sh --prefix '<prefix>'` (rollback-safe), restart Otozane and service. |
| **Unknown / unsupported** | Dev builds, hand-copied binaries, App Translocation, read-only folder, unsupported arch | None | **None** | `Action::ReleasePage` | Link to GitHub release page with contextual explanation. |

Failed version checks (offline, rate-limited, HTTP error, malformed JSON) display an actionable error and leave installed binaries, `otozaned`, and user profiles untouched.

## Criteria for re-enabling in-app installation (post-1.0)

A release channel may only move from `Action::ReleasePage` to `Action::Update` in a future release after passing rollback verification (any failure leaves the existing install usable) **and** meeting one of the two trust roots below:

### Option 1: Independently authenticated native packages

- **macOS DMG**: Signed with an Apple Developer ID certificate, notarized by Apple, and verified before swap against a pinned Team ID and designated requirement (`codesign --verify --deep --strict -R ...`) without stripping `com.apple.quarantine`.
- **Debian `.deb`**: Served from a GPG-signed APT repository (`InRelease`) trusted via a keyring under `/etc/apt/keyrings/`.
- **Fedora / openSUSE `.rpm`**: Signed with `rpmsign` using a maintainer GPG key imported into the RPM keyring and installed with signature verification enforced (never `--allow-unsigned-rpm`).

### Option 2: Signed release manifest verified by Otozane

If a future release uses an Otozane-verified signed manifest (for example for Linux tarballs), all five controls are required before enabling `Action::Update`:

1. **Key ownership**: Signing private key held offline or in isolated custody separate from routine CI `GITHUB_TOKEN` permissions.
2. **Public key pinning**: Verification public key (such as Ed25519 / minisign) compiled into `otozane` as a static constant, never fetched from GitHub at runtime.
3. **Signature and payload binding**: Detached signature over a canonical manifest binding version/tag, OS, architecture, exact asset filename, and asset SHA-256. Verify signature first, confirm version matches the release and is strictly newer than `app_version()`, then verify downloaded asset SHA-256 against the signed manifest.
4. **Key rotation**: Pin a small set of trusted key IDs (current + successor) across at least one release cycle before retiring a key; emergency revocation ships a release removing the compromised key ID.
5. **Fail-closed fallback**: Releases lacking a valid signature from a pinned key must fail closed to `Action::ReleasePage` and never fall back to unsigned `SHA256SUMS`.
