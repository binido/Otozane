# Release and Qualification Checklist

This runbook covers cutting a tagged release and running the manual host-level qualification checks that automated CI cannot cover (hardware microphones, Gatekeeper/permissions, installed HAL driver, and real recording apps).

## Cutting a release

1. Add user-facing release notes to [`CHANGELOG.md`](../CHANGELOG.md) under `## X.Y.Z - YYYY-MM-DD`. Validate extraction locally:

   ```bash
   scripts/release-notes.sh X.Y.Z
   ```

   The release workflow publishes this section as the GitHub release body and aborts if it is missing.
2. Bump `version` in [`Cargo.toml`](../Cargo.toml), run `cargo build --locked` (or `cargo check`) to refresh [`Cargo.lock`](../Cargo.lock), and commit:

   ```bash
   git commit -m "chore: release X.Y.Z"
   ```

3. Verify the local release publisher tests pass without touching GitHub:

   ```bash
   python3 -B -m unittest discover -s scripts/tests -v
   ```

   This suite uses a mocked `gh` binary to verify draft staging, missing/mismatched checksums, interrupted upload resume, stray asset cleanup, non-destructive reruns on published tags, and `--dry-run` mode.
4. Push `main` (via PR), tag `vX.Y.Z` on the merged commit, and push the tag:

   ```bash
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```

### What `.github/workflows/release.yml` executes

- Verifies tag `vX.Y.Z` matches `Cargo.toml` and `CHANGELOG.md`.
- Builds from scratch on Linux `x86_64` (`debian:bookworm`) and macOS `arm64` (`macos-26`) with `--release --locked`.
- Verifies `otozaned` does not dynamically link `librnnoise`.
- Packages Linux `.tar.gz`, `.deb`, `.rpm` (`scripts/package-linux.sh`) and macOS `.dmg` (`scripts/package-macos.sh`).
- Builds DPF fixtures (`scripts/build-test-vst3.sh`), runs `OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --release --locked --workspace` on both targets, and runs `scripts/e2e.sh --headless` on Linux.
- In the serialized `publish` job, runs `scripts/publish-release.py prepare` (validating all four platform packages and generating `PKGBUILD` and `SHA256SUMS`) and `scripts/publish-release.py publish` (staging all six assets into a draft release, reconciling mismatches idempotently, verifying remote checksums, and promoting the draft). Rerunning against an already-published tag verifies remote assets without modifying them.

## Clean Linux host qualification (`x86_64`)

Run on a real PipeWire + WirePlumber desktop session with a physical microphone:

- [ ] **Clean install**: Install the candidate package (`.deb`, `.rpm`, `PKGBUILD`, or `.tar.gz` via `./install.sh`) and confirm `otozane` and `otozaned` launch cleanly.
- [ ] **Virtual microphone & live recording**: Select **Otozane Microphone** in a real call or recording app (for example OBS or Discord), verify live audio with built-in effects (including RNNoise and Hush), bypass, mute, and **Listen to myself**.
- [ ] **Device reconnect**: Unplug and replug the physical microphone and confirm capture recovers automatically.
- [ ] **Stop processing on close**: Enable **Stop processing on close**, start recording from **Otozane Microphone**, close the window (recording continues with silence), reopen Otozane, and confirm processed audio resumes in the same recording.
- [ ] **System tray & login start**: Verify tray icon state transitions (**On** / **No effects** / **Muted** / **Stopped**), **Start processing at login**, and **Open in tray at login**.
- [ ] **Manual update notice & tarball rollback**: Verify **Settings → Application** detects the channel and offers **Open release page** with no in-app install button; run `bash scripts/tests/test_install_rollback.sh` to confirm rollback behavior.
- [ ] **0.6.1 upgrade rehearsal**: Start from saved `0.6.1` profiles (including VST3/JSFX and unavailable plugins), upgrade to the candidate, and verify settings and unavailable slots survive load, edit, save, export, and reimport.

## Clean macOS host qualification (`arm64`, macOS 26+)

Automated tests cover bundle/driver detection, staging/rollback logic, and fail-closed update gating. Run these checks on a clean Apple Silicon macOS 26+ host before tagging a release candidate ready:

- [ ] **First launch and permissions**: Download the release DMG, drag `Otozane.app` into `/Applications`, open it once and approve via **System Settings → Privacy & Security → Open Anyway**, click **Start service** on **Overview**, grant microphone permission, install `Otozane.driver` from **Overview** or **Settings → Audio → Virtual microphone**, and confirm **Otozane Microphone** records live audio in a real app.
- [ ] **Manual update check**: Install an older release in `/Applications` and confirm **Settings → Application** shows the newer version, release notes, channel instructions, and **Open release page** (with no in-app install button).
- [ ] **Manual upgrade**: Stop the audio service (**Settings → Diagnostics → Stop service**), quit Otozane, replace `/Applications/Otozane.app` from the candidate DMG, reopen Otozane, start the audio service, and verify the new version, running `otozaned`, and live **Otozane Microphone** recording.
- [ ] **Isolated `0.6.1` profile rehearsal**: Seed `/tmp/otozane-upgrade-check/otozane/config.toml` and `/tmp/otozane-upgrade-check/otozane/profiles/*.toml` (`config_dir()` appends `otozane` to `XDG_CONFIG_HOME`), then launch both binaries directly:

  ```bash
  XDG_CONFIG_HOME=/tmp/otozane-upgrade-check OTOZANE_SOCKET=/tmp/otozane-upgrade-check.sock \
    /Applications/Otozane.app/Contents/MacOS/otozaned &
  XDG_CONFIG_HOME=/tmp/otozane-upgrade-check OTOZANE_SOCKET=/tmp/otozane-upgrade-check.sock \
    /Applications/Otozane.app/Contents/MacOS/otozane
  ```

  > [!WARNING]
  > Do not click **Start service** during this rehearsal if a launchd agent is installed—`launchd` starts `otozaned` without those environment overrides and would touch live user config and socket.

  Verify existing profiles load, process, and save cleanly without touching live user settings.
- [ ] **Driver reinstall and cancel recovery**: With a driver from an older release installed, upgrade to a build with a changed driver. Confirm **Settings → Audio → Virtual microphone** reports *"Installed from another release. Reinstall it to match Otozane"*, cancel the password dialog once and verify the previous driver still works (`Cancelled` toast, no persistent error banner), then complete **Reinstall** and verify **Otozane Microphone** records cleanly.
- [ ] **App Translocation and read-only folder**: Launch `Otozane.app` from `Downloads` and from a read-only directory; confirm **Settings → Application** displays the contextual reason alongside **Open release page**.
- [ ] **Login start & stop-on-close**: Confirm **Start processing at login** launches `otozaned` from the replaced bundle. Enable **Stop processing on close** and record across closing and reopening Otozane.
- [ ] **Call/VPAU coexistence**: Join a browser or VoIP call using Voice Processing while recording or speaking through **Otozane Microphone**, and confirm capture recovers cleanly without latching low volume.

Record the package filename and SHA-256, OS version, architecture, audio hardware, recording app/version, observed signal or error, and any pending items on the relevant qualification issue.
