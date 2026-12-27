# Otozane Documentation

Documentation is organized by audience so end users can install and configure Otozane without wading through build internals, while contributors have direct access to architecture, development setup, and specifications.

## Using Otozane

- [Installation and updates](installation.md) — Linux packages, macOS Gatekeeper and HAL driver setup, login autostart, stop-on-close, and manual upgrades.
- [User guide](user-guide.md) — Overview, Effects, Profiles, Settings, modes, monitoring, system tray/menu bar, and EasyEffects coexistence.
- [Plugins](plugins.md) — Hosting VST3, CLAP, Audio Units (AUv2), LV2, LADSPA 1.1, and JSFX plugins, search roots, and limitations.
- [Troubleshooting](troubleshooting.md) — Common PipeWire, Core Audio, HAL driver, plugin, and diagnostics issues with verified fixes.

## Reference

- [Built-in effects](effects.md) — Exact parameter keys, ranges, defaults, meters, latency, and the default Voice preset.
- [Configuration and CLI](configuration.md) — `config.toml`, profile `.toml` format, `ui.toml`, CLI flags, and environment variables.
- [IPC protocol](ipc.md) — Newline-delimited JSON requests, responses, status payloads, and `scripts/ipc.py` examples.

## Developing and maintaining

- [Architecture](architecture.md) — Crate boundaries, Linux PipeWire and macOS Core Audio paths, real-time engine model, and plugin hosting internals.
- [Development guide](development.md) — Building from source, native dependency setup, tests, scripts, adding effects, and CI.
- [Release checklist](release-checklist.md) — Release procedure, automated publisher verification, and clean-host Linux/macOS qualification checklists.
- [Contributing](../CONTRIBUTING.md) — Reporting issues, commit conventions, pre-commit hooks, and PR requirements.

## Specifications, decisions, and research

- [Native plugin host contract](plugin-host-contract.md) — Format integration rules, `0.6.1` compatibility guarantees, test fixtures, and acceptance matrix.
- [Update trust matrix](update-trust-matrix.md) — Per-channel 1.0 manual update policy and security criteria for post-1.0 in-app updates.
- [VST2 distribution decision](vst2-decision.md) — Decision record excluding VST2 hosting from Otozane 1.0.
- [Research notes: Hush on GPU/NPU](research/hush-accelerators.md) — Measured CPU vs. Metal benchmarks and NPU evaluation for Hush inference.
- [Research notes: Rust and agent practices](research/rust-and-agent-practices.md) — CI, contract, and workflow review notes from 2026-12-04.
