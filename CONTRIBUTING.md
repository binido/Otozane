# Contributing to Otozane

Contributions are welcome across DSP, PipeWire/Core Audio backends, plugin hosting, UI, packaging, and documentation. Write all repository content—code comments, docs, UI text, tests, and release notes—in English.

## Reporting bugs and proposing changes

Before opening an issue, check [Troubleshooting](docs/troubleshooting.md) and existing issues on [GitHub](https://github.com/binido/Otozane/issues).

When reporting a bug, include:

- Otozane version (`otozaned --version` or **Settings → Application**).
- Operating system, version, and CPU architecture (for example, Fedora 42 `x86_64` or macOS 26 `arm64`).
- Audio setup (PipeWire/WirePlumber version on Linux, physical microphone/interface, recording app).
- Active effect chain or exported profile (with any sensitive file paths scrubbed), plus relevant **Settings → Diagnostics → Audio details** values or `otozaned` logs.
- Minimal reproduction steps and expected vs. observed behavior.

For security vulnerabilities, do not open a public issue—follow [SECURITY.md](SECURITY.md).

## Development workflow

1. Set up the pinned Rust toolchain ([`rust-toolchain.toml`](rust-toolchain.toml)) and native build dependencies following [docs/development.md](docs/development.md#setup).
2. Read [docs/architecture.md](docs/architecture.md) before modifying audio callbacks, backends, IPC, or plugin hosting. In particular, keep allocation, deallocation, blocking locks, I/O, and logging out of real-time audio callbacks.
3. Enable local pre-commit checks once per clone:

   ```bash
   pre-commit install --allow-missing-config
   ```

   The hook runs `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, and Bash syntax validation for `scripts/build-hush.sh`.
4. Always test against a disposable `XDG_CONFIG_HOME` and `OTOZANE_SOCKET` (plus `OTOZANE_NODE_PREFIX` on Linux) so live profiles and recordings stay untouched.

## Required local checks

Run these from the repository root before opening a pull request:

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

When native fixtures (RNNoise, Hush, ysfx, and DPF plugins) are provisioned, run:

```bash
OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --locked --workspace
```

When changing Python or shell helper scripts, also run:

```bash
python3 -B -m unittest discover -s scripts/tests -v
bash scripts/tests/test_install_rollback.sh
```

For changes affecting DSP, routing, stop-on-close, or plugins, run the platform audio smoke tests documented in [docs/development.md](docs/development.md#scripts).

## Commit and pull request conventions

- **Commit messages**: Use [Conventional Commits](https://www.conventionalcommits.org/), for example `fix(macos): preserve preferred input sample rate` or `docs: document LADSPA search roots`.
- **Pull request scope**: Target `main` with focused PRs. Keep mechanical refactors separate from behavior changes where practical.
- **PR description**: Fill out [`.github/pull_request_template.md`](.github/pull_request_template.md):
  - **User impact**: one-sentence visible result, plus `Fixes #N` (complete) or `Part of #N` (partial).
  - **Cause and change**: root cause or requirement, what changed, and any profile/IPC compatibility impact.
  - **Verification**: exact commands, platforms, and fixtures run, plus any unverified platforms or hardware scenarios listed explicitly as pending.
  - **Rollback and impact**: affected platforms, persisted files, or release/driver implications.
- **CI checks**: [`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs `PR checks` (Linux `x86_64`, required to merge) and an independent `macOS arm64` job. Review failures on both platforms before merging.

## License

By contributing to Otozane, you agree that your contributions will be licensed under the [MIT License](LICENSE).
