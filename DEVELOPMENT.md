# Development

## Setup

Arch/CachyOS packages: `rust`, `clang`, `cmake`, `pkgconf`, `pipewire`, `rnnoise`.
Optional for scripts: `python`, `python-pillow` (screenshots), `python-fonttools` (icons).

```sh
scripts/build-hush.sh    # once: Hush runtime into third_party/hush (Hush tests skip without it)
scripts/fetch-ysfx.sh    # once: ysfx sources into third_party/ysfx, built by build.rs (needs cmake; without it JSFX is disabled)
cargo build
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

macOS: Rust, Xcode command line tools, `cmake`, the Otozane Microphone driver
installed (`scripts/build-driver.sh`, then Install in the app) and, for
`scripts/e2e-macos.sh`, `ffmpeg`. RNNoise is not in Homebrew, build it once:

```sh
scripts/build-rnnoise.sh   # static librnnoise.a into third_party/rnnoise, picked up by build.rs
cargo build
cargo test --workspace
```

### Git pre-commit checks

Install [pre-commit](https://pre-commit.com/#install) and enable it once per clone
after setting up the Rust build dependencies above.

```bash
pre-commit install --allow-missing-config
pre-commit run --all-files
```

The hook checks formatting and runs workspace Clippy with warnings denied when
you stage Rust sources or Cargo configuration. It checks the Hush build
script's Bash syntax when you stage changes to the script. GitHub Actions
runs the full Hush build and test suites.

## Running against a separate configuration

Use a throwaway config directory so development never touches your real profiles:

```sh
XDG_CONFIG_HOME=/tmp/otozane-dev ./target/debug/otozaned
XDG_CONFIG_HOME=/tmp/otozane-dev ./target/debug/otozane
```

Only one service can run per user (the socket is `$XDG_RUNTIME_DIR/otozane.sock`).
To run a second, test service next to a real one, set `OTOZANE_SOCKET` (socket
path, also used by the UI and `scripts/ipc.py`) and `OTOZANE_NODE_PREFIX`
(prefix for its PipeWire node names). `scripts/e2e.sh` does both.

For a stop-on-close check on Linux, use a private PipeWire and WirePlumber
session and an isolated service socket. Send `{"cmd":"set_stop_on_close","enabled":true}`,
then `{"cmd":"shutdown"}` and `{"cmd":"start"}` with `scripts/ipc.py`.
Compare the microphone's `object.serial` in `pw-dump` before shutdown, while
stopped, and after start. The capture and output streams disappear while
stopped. A single `pw-record` should continue to record silence until processing
resumes. On macOS use one `ffmpeg -f avfoundation -i ":Otozane Microphone"`
recording through an IPC shutdown and a new service launch.

## macOS packaging, driver recovery, and updates

In Otozane 1.0, in-app installation is disabled on all channels
([`docs/update-trust-matrix.md`](docs/update-trust-matrix.md)).
`crates/otozane-ui/src/update_macos.rs` keeps bundle and driver detection while
failing closed on `stage()` and `Staged::restart()`:

- `detect()` checks whether Otozane is running from a writable `Otozane.app`
  outside `/AppTranslocation/`, returning a contextual reason for **Settings →
  Application** otherwise.
- `asset_name(version)` returns `otozane-vX.Y.Z-macos-arm64.dmg` and reports an
  unsupported-architecture message on Intel Macs.
- `driver_state()` compares the `Contents/MacOS/Otozane` executable bytes of the
  virtual microphone driver in the bundle with `/Library/Audio/Plug-Ins/HAL/Otozane.driver`.
  `needs_reinstall` tells **Settings → Audio → Virtual microphone** to offer a reinstall
  after a manual upgrade.
- `stage()` and `Staged::restart()` fail closed with an error directing the
  user to download the latest DMG from the GitHub release page and replace
  `Otozane.app` manually.

### Ad-hoc signing and driver writer identity scope

- **Bundle signing:** `scripts/build-driver.sh` builds `Otozane.driver` from
  `packaging/macos/driver` (with pinned libASPL `v3.1.2`) and signs it ad-hoc
  (`codesign --force --sign -`). `scripts/package-macos.sh` copies
  `Otozane.driver` into `Otozane.app/Contents/Resources/`, checks it with
  `codesign --verify --deep --strict`, then ad-hoc signs nested code in order:
  `Contents/Resources/hush/libweya_nc.dylib`, `Contents/MacOS/otozaned` (with
  `--identifier io.github.binido.otozane.service`), and `Otozane.app`, followed
  by `codesign --verify --strict` on the app bundle.
- **Trust boundary:** Ad-hoc `codesign --verify` checks internal bundle seal
  consistency only, not developer identity. Apple Developer ID signing and
  notarization are deferred past 1.0, and release `SHA256SUMS` verifies download
  transfer integrity only, not cryptographic authenticity.
- **HAL driver writer identity check:** `packaging/macos/driver/Driver.cpp`
  publishes device UID `OtozaneMicrophone_UID` with `EnableMixing = false` and
  accepts writes in `Loopback::OnWriteClientOutput` only when
  `client->GetBundleID() == "io.github.binido.otozane.service"` (and
  `channelCount == 2`). `crates/otozane-service/build.rs` embeds
  `packaging/macos/otozaned-Info.plist` into `otozaned`'s `__TEXT,__info_plist`
  section so both bundle ID and `NSMicrophoneUsageDescription` are present even
  when `launchd` starts `otozaned` directly. This check is a Core Audio client
  bundle-ID string check designed to prevent accidental audio leakage from other
  apps (paired with refusing default-output status), not cryptographic client
  authentication; it does not verify a Developer ID Team ID or code-signing
  requirement.

### HAL driver staging and reinstall recovery

`crates/otozane-ui/src/driver.rs` protects `/Library/Audio/Plug-Ins/HAL/Otozane.driver`
during install and reinstall:

1. **Pre-flight validation (before elevation):** `validate_driver_bundle()`
   verifies that the bundled driver is a directory with regular
   `Contents/Info.plist` (`CFBundleIdentifier == io.github.binido.otozane.driver`,
   `CFBundleExecutable == Otozane`, `CFBundlePackageType == BNDL`, non-empty
   `CFBundleVersion`), an executable `arm64` slice at `Contents/MacOS/Otozane`
   (`lipo -archs`), and a passing `codesign --verify --deep --strict`. Failures
   abort before prompting for administrator credentials and leave any installed
   driver untouched.
2. **Staging outside `HAL/`:** The privileged shell script (run via
   `/usr/bin/osascript` with administrator privileges) stages into a temporary
   directory under `/Library/Audio/Plug-Ins/.otozane-driver-stage.XXXXXX` using
   `/usr/bin/ditto --norsrc`, enforces `/usr/sbin/chown -Rh root:wheel` and
   `/bin/chmod -R u-s,g-s,go-w`, and re-verifies `Info.plist`, executable
   permissions, and `codesign --verify --deep --strict` before touching `HAL/`.
3. **Swap and rollback:** On reinstall, the existing driver is moved to
   `$stage/backup.driver`, the staged copy is moved into
   `/Library/Audio/Plug-Ins/HAL/Otozane.driver`, and `/usr/bin/killall coreaudiod`
   restarts Core Audio. If the swap or `coreaudiod` restart fails, the script
   restores `$stage/backup.driver`; if restoration itself fails, it preserves the
   staging directory and reports the `$backup` path in stderr. On fresh install,
   a failed swap or restart removes the partial install.
4. **UI reporting:** While running, `crates/otozane-ui/src/app.rs` disables the
   **Install** / **Reinstall** / **Remove** buttons and shows
   `Updating Otozane Microphone...`. Non-cancel failures appear both as a toast
   (`Virtual microphone: <error>`) and inline in the **Settings → Audio → Virtual
   microphone** section until the next attempt or success; cancelling the password
   dialog (`-128`) reports `Cancelled` as a toast only.

### Clean Mac checklist

Automatic tests cover bundle/driver detection, driver staging/rollback logic,
fail-closed update gating, and release checks. These require a clean Apple
Silicon macOS 26+ host before a release can be called ready:

- **First launch and permissions:** Download the release DMG, drag `Otozane.app`
  into `/Applications`, attempt to open it once and approve it via
  **System Settings → Privacy & Security → Open Anyway**, click **Start service**
  on **Overview**, grant microphone permission when prompted, install the HAL
  driver from **Overview** or **Settings → Audio → Virtual microphone**, and confirm
  **Otozane Microphone** records live audio.
- **Manual update check:** Install an older release in `/Applications`, confirm
  **Settings → Application** shows the newer version, release notes, and **Open
  release page** (with no in-app install button).
- **Manual upgrade and 0.6.1 profile rehearsal:** Stop the audio service, quit
  Otozane, replace `/Applications/Otozane.app` from the new DMG, reopen
  Otozane, and start the audio service. Verify the new version, running
  `otozaned`, and **Otozane Microphone** recording. For an isolated 0.6.1
  profile rehearsal, seed `/tmp/otozane-upgrade-check/otozane/config.toml` and
  `/tmp/otozane-upgrade-check/otozane/profiles/*.toml` (`config_dir()` appends
  `otozane` to `XDG_CONFIG_HOME`), then launch both binaries directly with
  `XDG_CONFIG_HOME=/tmp/otozane-upgrade-check OTOZANE_SOCKET=/tmp/otozane-upgrade-check.sock /Applications/Otozane.app/Contents/MacOS/otozaned`
  and `XDG_CONFIG_HOME=/tmp/otozane-upgrade-check OTOZANE_SOCKET=/tmp/otozane-upgrade-check.sock /Applications/Otozane.app/Contents/MacOS/otozane`.
  Do not click **Start service** during this rehearsal if a launchd agent is
  installed, because `launchd` starts `otozaned` without those environment
  overrides and would touch live user config and socket. Verify existing
  profiles load and save cleanly without touching live user settings.
- **Driver reinstall and failure visibility:** With a driver from an older
  release installed, upgrade manually to a release with a changed driver, check
  that **Settings → Audio → Virtual microphone** shows
  `Installed from another release. Reinstall it to match Otozane`, verify
  cancelling the password prompt leaves the previous driver working, then
  complete **Reinstall** and verify **Otozane Microphone** works afterward.
- **App Translocation and read-only folder:** Open Otozane from `Downloads`
  (App Translocation) and from a read-only folder; confirm **Settings →
  Application** shows the contextual reason and **Open release page**.
- **Login start:** With **Start processing at login** on, check that the launchd agent
  starts the service from the replaced bundle. With it off, the new app still
  opens and **Start service** works.

## Scripts

| Script | Purpose |
|--------|---------|
| `scripts/e2e.sh [input.wav] [chain-json]` | End-to-end audio check. Creates a temporary test source with `pw-loopback`, starts `otozaned` with an isolated config, sets the chain, plays a file into the test source and records **Otozane Microphone** with `pw-record`, then prints peak/RMS per 100 ms. Does not touch real devices. |
| `scripts/e2e.sh --headless` | Starts a disposable PipeWire and WirePlumber session with D-Bus. Checks gain, digital mute, and recovery in one continuous synthetic recording and round-trips 0.6.1 profiles with unavailable effects. Use `--verify` to run in the current PipeWire session. Requires Python 3.11 or newer. |
| `scripts/e2e-macos.sh` | macOS end-to-end check. Records **Otozane Microphone** continuously with effects off, across mute and recovery. Uses the real microphone, `INPUT=<device UID>` picks one. |
| `scripts/build-driver.sh [OUT_DIR]` | Builds the Otozane Microphone driver with the active macOS SDK and the pinned libASPL release, applies its build compatibility patch, and treats C++ compiler warnings as errors (default `third_party/driver`). |
| `scripts/build-rnnoise.sh [OUT_DIR]` | Applies the C prototype patch and builds the RNNoise 0.2 static library (default `third_party/rnnoise`). |
| `scripts/package-macos.sh VERSION OUT_DIR` | Builds `Otozane.app` from `target/release` (`TARGET_DIR` overrides), signs it ad-hoc and packs `otozane-vVERSION-macos-arm64.dmg`. |
| `scripts/tone.py OUT.wav SECONDS AMP [noise]` | Writes a 1 kHz sine or white noise test file. |
| `scripts/analyze.py FILE.wav` | Peak and RMS per 100 ms block. |
| `scripts/ipc.py JSON...` | Sends raw requests to the running service. |
| `scripts/screenshot.sh OUT.png [page] [dark\|light]` | Renders the UI and saves a screenshot (uses `OTOZANE_SCREENSHOT`, `OTOZANE_PAGE`, `OTOZANE_THEME`; `OTOZANE_SCREENSHOT_SIZE=720x480` sets the window size). |
| `scripts/icons.py` | Regenerates the Lucide font subset and `src/icons.rs`. |
| `scripts/fetch-ysfx.sh [OUT_DIR]` | Fetches the pinned ysfx commit with its submodules (default `third_party/ysfx`) and applies the tracked patches. `otozane-plugins/build.rs` applies the same patches idempotently and builds with CMake. Without the sources, JSFX plugins fail to load with "built without JSFX support". |
| `scripts/build-test-vst3.sh` | Builds the pinned ISC-licensed DPF Parameters, Latency, and MidiThrough examples as native VST3, CLAP, and LADSPA fixtures under `third_party/dpf-test/bin`. |
| `scripts/build-hush.sh [OUT_DIR]` | Applies the tracked Rust lint patch to the pinned Hush source, builds the runtime with lint warnings denied, and copies it with the model and licences (default `third_party/hush`). `OTOZANE_HUSH_DIR` points the service at another directory. |
| `scripts/publish-release.py` | Prepares `PKGBUILD` and `SHA256SUMS` (`prepare`), then stages assets in a GitHub draft release, reconciles missing or mismatched draft assets idempotently, verifies every remote asset and checksum, and promotes the draft (`publish`, with `--dry-run` support). |

Example checks used during development:

```sh
# +6 dB gain: a 0.25 sine should arrive at ~0.5.
scripts/e2e.sh "" '[{"id":1,"kind":"gain","params":{"gain":6}}]'

# RNNoise on white noise: output should fall to silence after ~0.5 s.
python3 scripts/tone.py /tmp/noise.wav 4 0.1 noise
scripts/e2e.sh /tmp/noise.wav '[{"id":1,"kind":"rnnoise"}]'

# Hush: CPU use and worst 10 ms block on this machine.
cargo test --release -p otozane-core hush::tests::bench -- --ignored --nocapture
scripts/e2e.sh /tmp/noise.wav '[{"id":1,"kind":"hush"}]'

# Service requests
python3 scripts/ipc.py '{"cmd":"status"}'
python3 scripts/ipc.py '{"cmd":"set_param","id":2,"key":"gain","value":3}'
```

Note: when EasyEffects processes all inputs/outputs, test streams must opt out
of being moved (`node.dont-move = true`), which the scripts do.

## PR checks and hardware qualification

Use the [pinned CI toolchain](rust-toolchain.toml) with the Rustup shims first on
`PATH`. Provision RNNoise, Hush, ysfx, and the native VST3 fixtures before
running `OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --release --locked --workspace`.
The flag makes missing Hush, ysfx, or DPF fixtures fail the corresponding
checks. The separate Linux LSP test needs `lsp-plugins.vst3` at
`/usr/lib/vst3/lsp-plugins.vst3`.

The [CI workflow](.github/workflows/ci.yml) runs on PRs to `main` and on manual
dispatch. Linux x86_64 owns the required `PR checks` status. Both platforms run
debug Clippy and workspace tests independently. A queued or failed macOS arm64
job leaves the Linux result unchanged. Review macOS failures in Actions even
when merging is allowed. A new commit cancels older runs for the same PR.

CI caches Cargo downloads, compiled dependencies and native inputs per platform
and build environment. A manual run on `main` can warm the cache for new PRs.
The [release workflow](.github/workflows/release.yml) builds from scratch on
version tags. Publication requires both platforms to pass release lint, build,
packaging and tests with native fixtures, plus the Linux headless PipeWire
smoke check.

For macOS routing work, exercise the installed HAL driver, input permissions,
and a real recording. Check device reconnect and record across stop-on-close when the
change affects those transitions. Record the build or package checksum, OS,
device, app, observed signal or error, and any pending checks on the relevant
qualification issue. See the [1.0 release matrix](PLAN.md#roadmap-to-100).

## Plugins

Build the pinned native CLAP and LADSPA fixtures with `scripts/build-test-vst3.sh`. Run
`OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --locked -p otozane-plugins --test clap_fixture`
or `--test ladspa_fixture` to check discovery, parameter state, mono/stereo
mapping, and latency. Set `OTOZANE_TEST_CLAP_DIR` or `OTOZANE_TEST_LADSPA_DIR`
to test an alternate directory with the same fixtures.


```sh
# List the effects in a bundle (loads it in this process)
cargo run -p otozane-plugins --example scan -- /usr/lib/vst3/lsp-plugins.vst3
# Load one, print its parameters, process a sine, round-trip its state
cargo run -p otozane-plugins --example probe -- /usr/lib/vst3/lsp-plugins.vst3 "Limiter Mono" 5=0.3
# End to end with a plugin in the chain (output gain about -38 dB -> ~0.003)
scripts/e2e.sh "" '[{"id":1,"kind":"plugin","params":{"409613204":0.3},"plugin":{"format":"vst3","path":"/usr/lib/vst3/lsp-plugins.vst3","uid":"6473702062316D20202020206A7A357A","name":"Limiter Mono"}}]'
```

The same `scan` and `probe` examples work on macOS against native Apple Silicon
or universal `.vst3` bundles (standard roots `~/Library/Audio/Plug-Ins/VST3`
and `/Library/Audio/Plug-Ins/VST3`).

`tests/lsp.rs` runs against LSP plugins when `lsp-plugins-vst3` is installed
and skips otherwise. On Apple Silicon, `tests/vst3_macos.rs` and `otozane-service`'s
`tests/vst3_scan.rs` compile self-contained Mach-O test bundles with `clang`
and `lipo` to verify `bundleEntry`/`bundleExit` ordering, architecture
validation, and `otozaned --scan` crash isolation.

## Adding an effect

1. Implement `Processor` in `crates/otozane-core/src/effects/`.
2. Declare its `ParamSpec`s and add a variant to `EffectKind` (name, params,
   meter, create, `ALL`).
3. The robustness test in `effects/mod.rs` covers it automatically; add a
   behavioral test next to the implementation.

The UI picks up parameters from the specs.

## Commit style

[Conventional Commits](https://www.conventionalcommits.org/): `type(scope): description`.

## Releasing

1. Add a `## X.Y.Z - YYYY-MM-DD` section to `CHANGELOG.md`: what is new, what
   was fixed, written for users. The release workflow publishes it as the
   GitHub release notes and fails without it (`scripts/release-notes.sh X.Y.Z`
   prints it locally).
2. Set `version` in `Cargo.toml`, build to refresh `Cargo.lock`, commit
   `chore: release X.Y.Z`.
3. Tag `vX.Y.Z` and push the branch and the tag.

The `publish` job in `.github/workflows/release.yml` runs
`scripts/publish-release.py prepare` to validate the four built platform
packages (Linux `x86_64` `.tar.gz`/`.deb`/`.rpm`, plus macOS `arm64` `.dmg`)
and generate `PKGBUILD` and `SHA256SUMS`, then runs
`scripts/publish-release.py publish` to stage all six assets in a draft
release, skip already-verified assets on rerun, replace missing or mismatched
draft assets, verify every remote asset against `SHA256SUMS`, and promote the
draft. `SHA256SUMS` verifies transfer integrity only, not cryptographic
authenticity. Rerunning against an already-published tag verifies the published assets
without modifying or clobbering them.

To validate the release publisher locally without touching GitHub, run the
disposable mocked-`gh` test suite:

```sh
python3 -B -m unittest discover -s scripts/tests -v
```

This covers fresh draft staging and promotion, missing local/remote assets,
mismatched local/remote checksums, interrupted uploads with resume, stray or
corrupt draft assets, non-destructive reruns on already-published releases, and
`--dry-run` mode.
