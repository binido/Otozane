# Security Policy

## Supported versions

Security fixes apply to the latest released version on `main`. Older releases do not receive backported security patches.

| Version | Supported |
| --- | --- |
| Latest release (`0.11.x`) | Yes |
| Earlier releases (`< 0.11.0`) | No |

## Reporting a vulnerability

Report suspected security vulnerabilities privately through [GitHub Private Vulnerability Reporting (Security Advisories)](https://github.com/binido/Otozane/security/advisories/new) on `binido/Otozane`.

Do not open public GitHub issues or pull requests for unpatched vulnerabilities.

Include as much of the following as you can:

- Affected component (for example `otozaned`, `otozane`, plugin scanner, macOS HAL driver installer, packaging scripts).
- Otozane version, operating system, and CPU architecture.
- Clear reproduction steps or a minimal proof of concept.
- Potential impact and any suggested remediation.

## Security and trust boundaries

The following design choices are documented and known rather than accidental bugs, though flaws that break their stated guarantees are in scope for reports:

- **Local IPC socket**: `otozaned` binds its Unix domain socket with mode `0600` (owner-only) and enforces a 1 MiB per-request line limit. The service never reads or writes arbitrary filesystem paths chosen by an IPC client; profile export/import file I/O happens in the UI process.
- **Native plugin execution**: Plugin discovery runs each native candidate (VST3, CLAP, AU, LV2, LADSPA) in an isolated scanner helper subprocess with a 30-second timeout and 1 MiB stdout cap. Once added to an active chain, however, plugins execute in-process inside `otozaned` without sandboxing or crash isolation. Only load trusted plugins.
- **JSFX source loading**: JSFX scripts are parsed in-process with a 1 MiB per-file limit, an 8 MiB per-load import budget, and regular-file descriptor checks (see [`crates/otozane-plugins/patches/README.md`](crates/otozane-plugins/patches/README.md)).
- **Manual-only updates in 1.0**: In-app update installation is disabled on all release channels because Linux packages and the macOS DMG are not signed with an independent maintainer or Apple Developer ID signing key. Published `SHA256SUMS` files verify download transfer integrity only, not cryptographic authenticity. See [docs/update-trust-matrix.md](docs/update-trust-matrix.md).
- **macOS signing and HAL driver writer check**: Release macOS bundles are ad-hoc signed and not notarized. The Core Audio HAL driver (`Otozane.driver`) restricts writes to clients reporting bundle identifier `io.github.binido.otozane.service` to prevent accidental audio leakage from other apps; this is a client bundle-ID string check, not cryptographic client authentication. Installing or removing the HAL driver elevates via `osascript` administrator approval after validating bundle metadata, architecture, and ad-hoc seal. See [docs/architecture.md](docs/architecture.md#macos-audio-path-core-audio).
