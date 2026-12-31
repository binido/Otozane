# Development Guide

This guide covers setting up a local build environment, running tests and audio verification scripts, adding effects, and understanding CI workflows. For release publication and clean-host QA checklists, see [Release checklist](release-checklist.md).

## Setup

### Rust toolchain

CI uses the toolchain pinned in [`rust-toolchain.toml`](../rust-toolchain.toml) (`1.99.1` with `clippy` and `rustfmt`), while [`Cargo.toml`](../Cargo.toml) sets the minimum supported Rust version (`1.95`, edition `2024`). Make sure Rustup shims come first on `PATH` so Cargo picks up `rust-toolchain.toml` automatically. Local Cargo checks treat compiler and Clippy warnings as errors via [`.cargo/config.toml`](../.cargo/config.toml).

### System dependencies

- **Debian 12+ / Ubuntu 24.04+** (matches CI container `debian:bookworm`):

  ```bash
  sudo apt-get install -y build-essential clang cmake pkgconf curl git \
    libpipewire-0.3-dev pipewire pipewire-bin wireplumber dbus python3 zstd
  ```

  Debian/Ubuntu do not package RNNoise; build the static library with `scripts/build-rnnoise.sh` below.

- **Arch / CachyOS / Manjaro**:

  ```bash
  sudo pacman -S rust clang cmake pkgconf pipewire rnnoise git python
  ```

  Optional for helper scripts: `python-pillow` (`scripts/screenshot.sh`), `python-fonttools` (`scripts/icons.py`).

- **Fedora**:

  ```bash
  sudo dnf install gcc gcc-c++ clang cmake pkgconf-pkg-config pipewire-devel \
    pipewire wireplumber dbus-daemon git python3
  ```

  Build RNNoise statically with `scripts/build-rnnoise.sh` if no system `rnnoise` library is installed.

- **macOS (Apple Silicon, macOS 26+)**:

  Install Xcode Command Line Tools (`xcode-select --install`), Git, and `cmake` (for example `brew install cmake`). For `scripts/e2e-macos.sh`, also install `ffmpeg`. RNNoise is not in Homebrew; build it with `scripts/build-rnnoise.sh`.

### Native dependencies and test fixtures

All native build scripts place their outputs under `third_party/` (gitignored):

```bash
# Linux (skip RNNoise if system librnnoise is installed; pass --enable-x86-rtcd on x86_64 release builds)
scripts/build-rnnoise.sh           # static librnnoise.a -> third_party/rnnoise
scripts/build-hush.sh              # Hush runtime + model -> third_party/hush (~2 min)
scripts/fetch-ysfx.sh              # pinned ysfx sources + tracked patches -> third_party/ysfx
scripts/build-test-vst3.sh         # optional: DPF Parameters & Latency VST3/CLAP/LADSPA test fixtures
```

On **macOS**, also build the Core Audio HAL virtual microphone driver:

```bash
scripts/build-rnnoise.sh
scripts/build-hush.sh
scripts/fetch-ysfx.sh
scripts/build-driver.sh            # Otozane.driver -> third_party/driver
scripts/build-test-vst3.sh         # optional: DPF test fixtures
```

Notes:

- Without `third_party/hush`, Otozane builds normally, Hush tests skip (unless `OTOZANE_REQUIRE_TEST_FIXTURES=1`), and the Hush effect displays *"Hush is not installed"*.
- Without `third_party/ysfx`, Otozane builds without JSFX support (`JSFX` plugins fail to load with *"built without JSFX support"*). Keep local edits out of `third_party/ysfx`; tracked patches live under [`crates/otozane-plugins/patches/`](../crates/otozane-plugins/patches/README.md).
- To build a local `.dmg` on macOS after `cargo build --release --locked`:

  ```bash
  scripts/package-macos.sh <version> dist
  ```

### Pre-commit hooks

Install [pre-commit](https://pre-commit.com/#install) and enable it once per clone:

```bash
pre-commit install --allow-missing-config
pre-commit run --all-files
```

The hooks run `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, and `bash -n scripts/build-hush.sh` on matching staged files.

## Build, lint, and test

Run from the repository root:

```bash
cargo build --locked
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Require every native fixture (RNNoise, Hush, ysfx, DPF VST3/CLAP/LADSPA) so missing dependencies fail instead of skipping:

```bash
OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --locked --workspace
```

### Targeted tests and plugin checks

```bash
# Focused DSP unit test
cargo test --locked -p otozane-core applies_gain_and_ramps

# Plugin adapter suites (after scripts/build-test-vst3.sh and scripts/fetch-ysfx.sh)
OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --locked -p otozane-plugins --test vst3_fixture
OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --locked -p otozane-plugins --test clap_fixture
OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --locked -p otozane-plugins --test lv2_fixture
OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --locked -p otozane-plugins --test ladspa_fixture
OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --locked -p otozane-plugins --test jsfx

# macOS-only plugin tests (AUv2 and Mach-O VST3 lifecycle/crash isolation)
cargo test --locked -p otozane-plugins --test au_native
cargo test --locked -p otozane-plugins --test vst3_macos
cargo test --locked -p otozane-service --test vst3_scan

# Linux LSP VST3 integration test (runs when /usr/lib/vst3/lsp-plugins.vst3 is installed)
cargo test --locked -p otozane-plugins --test lsp

# 0.6.1 profile compatibility fixtures
OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --locked -p otozane-service packaged_061_profiles

# Helper script tests (release publisher, recording verifier, tarball rollback)
python3 -B -m unittest discover -s scripts/tests -v
bash scripts/tests/test_install_rollback.sh

# Hush CPU benchmark (ignored by default)
cargo test --release --locked -p otozane-core hush::tests::bench -- --ignored --nocapture
```

Set `OTOZANE_TEST_CLAP_DIR` or `OTOZANE_TEST_LADSPA_DIR` to point `clap_fixture` or `ladspa_fixture` at an alternate fixture directory.

Inspecting a real plugin bundle directly from the CLI:

```bash
# List classes in a VST3 bundle (loads in-process)
cargo run -p otozane-plugins --example scan -- /usr/lib/vst3/lsp-plugins.vst3

# Load one class, list parameters, process a test sine, and round-trip state
cargo run -p otozane-plugins --example probe -- /usr/lib/vst3/lsp-plugins.vst3 "Limiter Mono" 5=0.3
```

## Isolated local sessions

Never run development builds against your live profiles or active service socket. Share a disposable `XDG_CONFIG_HOME` and `OTOZANE_SOCKET` across `otozaned`, `otozane`, and `scripts/ipc.py`; on Linux also set `OTOZANE_NODE_PREFIX` so PipeWire node names do not collide with a live instance:

```bash
export XDG_CONFIG_HOME=/tmp/otozane-dev
export OTOZANE_SOCKET=/tmp/otozane-dev.sock
export OTOZANE_NODE_PREFIX=dev_    # Linux only

./target/debug/otozaned &
./target/debug/otozane
```

### Testing stop-on-close continuity

- **Linux**: In a private PipeWire/WirePlumber session with an isolated socket, send `{"cmd":"set_stop_on_close","enabled":true}`, `{"cmd":"shutdown"}`, and `{"cmd":"start"}` via `scripts/ipc.py`. Verify the virtual microphone keeps the same `object.serial` in `pw-dump` throughout, capture/output streams disappear while stopped, and one continuous `pw-record` captures silence until processing resumes.
- **macOS**: Record continuously with `ffmpeg -f avfoundation -i ":Otozane Microphone"` across an IPC `shutdown` and a fresh `otozaned` launch.

## Scripts

| Script | Purpose |
| --- | --- |
| `scripts/e2e.sh [input.wav] [chain-json]` | Linux audio smoke test using a temporary `pw-loopback` source, isolated config/socket/prefix, and `pw-record`. Prints peak/RMS per 100 ms. Does not touch real devices. |
| `scripts/e2e.sh --headless` | Launches a disposable PipeWire + WirePlumber + D-Bus session; checks gain, digital mute, and recovery in one continuous recording (`verify-recording.py`) and runs 0.6.1 missing-plugin profile round-trips (`verify-profile-roundtrip.py`). Use `--verify` to run inside the current PipeWire session. Requires Python 3.11+. |
| `scripts/e2e-macos.sh` | macOS end-to-end check recording **Otozane Microphone** with `ffmpeg` across passthrough, mute, and recovery (`INPUT=<device UID>` selects a microphone; `BIN` and `OUT` override paths). |
| `scripts/build-rnnoise.sh [OUT_DIR [ARGS...]]` | Fetches RNNoise `0.2` (SHA-256 verified), applies `rnnoise-c-prototypes.patch`, and builds static `librnnoise.a` (default `third_party/rnnoise`). |
| `scripts/build-hush.sh [OUT_DIR]` | Fetches pinned Hush (`9f6414e`), verifies model SHA-256, applies `hush-rust-lints.patch`, builds `libweya_nc` with warnings denied, and copies runtime, model, and licenses (default `third_party/hush`). |
| `scripts/fetch-ysfx.sh [OUT_DIR]` | Fetches pinned ysfx (`8077347`) with submodules and applies tracked patches under `crates/otozane-plugins/patches/` (default `third_party/ysfx`). |
| `scripts/build-driver.sh [OUT_DIR]` | Builds macOS `Otozane.driver` with pinned libASPL `v3.1.2`, applies `libaspl-build-warnings.patch`, treats C++ warnings as errors, and ad-hoc signs the bundle (default `third_party/driver`). |
| `scripts/build-test-vst3.sh` | Builds pinned ISC-licensed DISTRHO DPF `Parameters` and `Latency` examples as native VST3, CLAP, and LADSPA fixtures in `third_party/dpf-test/bin`. |
| `scripts/package-linux.sh VERSION ARCH OUT_DIR` | Packages `target/release` binaries and Hush/licenses into `.tar.gz`, `.deb`, and `.rpm` (`ARCH`: `x86_64`). |
| `scripts/package-macos.sh VERSION OUT_DIR` | Builds `Otozane.app`, signs nested binaries and app bundle ad-hoc, and packs `otozane-vVERSION-macos-arm64.dmg`. |
| `scripts/install.sh` | Linux and macOS installer with rollback for tarballs and app bundles. Also bundled in Linux tarballs for installation and removal. |
| `scripts/publish-release.py` | Validates release artifacts, generates `PKGBUILD` and `SHA256SUMS` (`prepare`), and stages/verifies/promotes GitHub draft releases idempotently (`publish`, supports `--dry-run`). |
| `scripts/release-notes.sh VERSION` | Extracts the matching `## VERSION` section from `CHANGELOG.md` and fails if missing. |
| `scripts/ipc.py [--expect-ok] JSON...` | Sends raw JSON requests to `otozaned`. |
| `scripts/tone.py OUT.wav SECONDS AMP [noise]` | Generates a 48 kHz 16-bit WAV test tone (1 kHz sine or white noise). |
| `scripts/analyze.py FILE.wav` | Prints peak and RMS per 100 ms block of a 16-bit WAV file. |
| `scripts/verify-recording.py` | Verifies active/mute/recovery audio phases inside a single PCM16 recording. |
| `scripts/verify-profile-roundtrip.py` | Verifies 0.6.1 unavailable-plugin profile preservation over IPC against a running service. |
| `scripts/screenshot.sh OUT.png [page] [dark\|light]` | Captures a debug UI screenshot (`OTOZANE_SCREENSHOT_SIZE=720x480` overrides window size). |
| `scripts/icons.py` | Regenerates the bundled Lucide icon subset font and `crates/otozane-ui/src/icons.rs`. |
| `scripts/pre-commit-cargo.sh` | Ensures Rustup shims are on `PATH` for pre-commit Cargo hooks. |

Example end-to-end checks on Linux:

```bash
# +6 dB gain: 0.25 amplitude sine should arrive at ~0.5
scripts/e2e.sh "" '[{"id":1,"kind":"gain","params":{"gain":6}}]'

# RNNoise on white noise: output drops to silence after ~0.5 s
python3 scripts/tone.py /tmp/noise.wav 4 0.1 noise
scripts/e2e.sh /tmp/noise.wav '[{"id":1,"kind":"rnnoise"}]'

# Hush on white noise
scripts/e2e.sh /tmp/noise.wav '[{"id":1,"kind":"hush"}]'
```

Note: When EasyEffects processes all inputs/outputs, test streams must set `node.dont-move = true` (which `scripts/e2e.sh` already sets).

## Adding a built-in effect

Use [`crates/otozane-core/src/effects/gain.rs`](../crates/otozane-core/src/effects/gain.rs) as a reference:

1. Create the implementation in `crates/otozane-core/src/effects/` implementing `Processor` (`process`, optional `latency`, optional `meter`) and declare static `ParamSpec`s. Keep `process` allocation-free and lock-free.
2. Register the variant in `EffectKind` and `EffectKind::ALL` inside [`crates/otozane-core/src/effects/mod.rs`](../crates/otozane-core/src/effects/mod.rs) (`name`, `params`, `meter`, `create`, and `is_ai` / `is_heavy` if applicable) and map its icon in [`crates/otozane-ui/src/effects.rs`](../crates/otozane-ui/src/effects.rs).
3. Add a focused behavior test next to the implementation. `effects/mod.rs` automatically tests mono and stereo processing across varied block sizes and extreme parameter values.
4. Update [Built-in effects](effects.md) with the new parameter table.

## CI and pull requests

- **[`.github/workflows/ci.yml`](../.github/workflows/ci.yml)** runs on PRs to `main` and manual dispatch (`workflow_dispatch`):
  - **`PR checks` (Linux `x86_64`, `debian:bookworm`)**: required status check for merging. Runs `cargo fmt --all -- --check`, `scripts/tests`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, and `cargo test --locked --workspace`.
  - **`macOS arm64` (`macos-26`)**: runs Clippy and workspace tests independently so macOS runner queues do not block Linux feedback. Review macOS failures before merging.
  - Both jobs share [`.github/actions/setup/action.yml`](../.github/actions/setup/action.yml) and cache Cargo dependencies and native `third_party/` inputs per build environment. New commits cancel in-progress runs for the same PR.
- **[`.github/workflows/release.yml`](../.github/workflows/release.yml)** triggers on `vX.Y.Z` tags, builds from scratch with `--release --locked` on Linux `x86_64` and macOS `arm64`, verifies static RNNoise linkage, packages artifacts, runs `OTOZANE_REQUIRE_TEST_FIXTURES=1` release tests and `scripts/e2e.sh --headless`, and publishes via `scripts/publish-release.py`.

## Commit style

Use [Conventional Commits](https://www.conventionalcommits.org/): `type(scope): description` (for example `fix(macos): preserve preferred input sample rate`). See [CONTRIBUTING.md](../CONTRIBUTING.md) for the full PR checklist.
