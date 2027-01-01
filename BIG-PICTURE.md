# Otozane big picture

<!-- open-steps:begin -->
_Git activity measured 2027-01-01. Stage dates show when the product status was verified._

## What this is

Otozane processes microphone audio and reduces background noise.
For calls, recordings, or streams, select **Otozane Microphone** in the app you use.
Otozane runs on Linux with PipeWire and on macOS 26 or later on Apple Silicon.
The `otozaned` background service processes the audio. [README.md](README.md)

GitHub published `v0.8.0` on 2026-12-17. [Release](https://github.com/binido/Otozane/releases/tag/v0.8.0)

## What is in it

The 2026-12-17 `v0.8.0` release adds native macOS Audio Unit effects, Linux and
macOS LV2 effects, and the macOS 44.1 kHz input converter fix, following `v0.7.0`
on 2026-12-12 (macOS VST3 and cross-platform CLAP plugins). [CHANGELOG.md](CHANGELOG.md)
Rows group files that serve the same purpose and have the same Git measurements.

The project is 50 days old. The first parts can reach six months of inactivity on 2027-05-10.

| Project area | What it does | Stage | Last worked on | Signal |
| --- | --- | --- | --- | --- |
| Audio processing and controls | Microphone capture, effects, profiles, plugins (VST3, CLAP, LV2, LADSPA, JSFX, and macOS AU; macOS VST3 and CLAP shipped in `v0.7.0`, AU and LV2 in `v0.8.0`), the background service, and the settings window. JSFX requires a build with ysfx. [crates/](crates/) | Interactive [16-band EQ](docs/effects.md#equalizer-equalizer) and live spectra tested locally with synthetic audio (31 Dec) | 2026-12-31 | `active` |
| Research and contracts | Hush measurements, the 1.0 plugin host contract, and screenshots of the interface. [docs/](docs/) | Light and dark screenshots refreshed (1 Jan) | 2027-01-01 | `active` |
| Installation | Files for Linux packages, the macOS app, and the macOS virtual microphone driver. [packaging/](packaging/) | live (25 Nov) | 2026-12-19 | `active` |
| Build and checks | Shared [Linux and macOS installer](scripts/install.sh), scripts to build packages, fixture bundles, and audio/profile checks on Linux and macOS, plus cross-platform PR CI. [scripts/](scripts/) | Universal installer tested locally (31 Dec) | 2026-12-31 | `active` |
| Build inputs | Workspace members, pinned Rust toolchain, and locked dependency versions. [Cargo.toml](Cargo.toml), [Cargo.lock](Cargo.lock), [rust-toolchain.toml](rust-toolchain.toml) | live (4 Dec) | 2026-12-31 | `active` |
| Architecture, docs, and agent guides | Explains audio flow, build/test setup, and agent skills and rules. [docs/architecture.md](docs/architecture.md), [docs/development.md](docs/development.md), [AGENTS.md](AGENTS.md), [.agents/](.agents/), [CLAUDE.md](CLAUDE.md) | live (4 Dec) | 2026-12-31 | `active` |
| Project plan | Tracks completed milestones and remaining work. [PLAN.md](PLAN.md) | not checked | 2026-12-27 | `active` |
| Third-party components | Lists third-party components and their licenses. [THIRD_PARTY.md](THIRD_PARTY.md) | not checked | 2026-12-31 | `active` |
| Audit record | Validated findings, fixes, coverage, and validation results from the 2026-11-25 audit. [audit/](audit/) | built - not shipped (25 Nov) | 2026-11-25 | `active` |

## Worth retiring

Nothing found.

## What is next

The [1.0 roadmap](PLAN.md#roadmap-to-100) lists the ordered milestones, release
criteria, and deferred work. The first milestone expands plugin support to
macOS VST3, CLAP, AU, LV2, and LADSPA. The [VST2 decision](https://github.com/binido/Otozane/issues/47)
excludes VST2 from 1.0. On 2026-11-25, the maintainer confirmed the
audio recovery checks, two weeks of daily use, a working first-run experience
and `Voice` preset, and a five-hour gaming session with Hush.

The full [audit follow-up list](audit/REMEDIATION.md) tracks remaining findings.
[Hush CPU cost (#20)](https://github.com/binido/Otozane/issues/20) remains open.

The [1.0 roadmap tracker (#70)](https://github.com/binido/Otozane/issues/70)
links the implementation and verification issues in milestone order. The
[plugin host contract](docs/plugin-host-contract.md) covers
[#35](https://github.com/binido/Otozane/issues/35) and gives the macOS VST3
implementation in [#36](https://github.com/binido/Otozane/issues/36) its test matrix.

On 2026-12-24, Otozane 0.9.0 at `a9489b6` passed controlled Linux x86_64
checks for [CLAP](https://github.com/binido/Otozane/issues/39#issuecomment-8038245753),
[LV2](https://github.com/binido/Otozane/issues/43#issuecomment-8038258826),
[LADSPA](https://github.com/binido/Otozane/issues/45#issuecomment-8038259176) and
[JSFX](https://github.com/binido/Otozane/issues/48#issuecomment-8038271266). Desktop edits, bypass,
PipeWire recording with synthetic input, failed loads and profile restoration
passed. [PR #97](https://github.com/binido/Otozane/pull/97) addresses Linux LV2
discovery and scanner shutdown. The optimized scanner found 131 LSP effects in 0.502 s and
40 Calf effects in 0.077 s. Both effects tested through PipeWire kept processing
during a rescan. The scanner exited with the service on SIGTERM, SIGKILL and
IPC shutdown. Debug and release each passed 210 tests with one ignored benchmark.

[Phase 1](https://github.com/binido/Otozane/issues/48) remains open. The
Apple Silicon CLAP, LV2 and LADSPA reports omit desktop interaction and
live Core Audio recording. [VST3](https://github.com/binido/Otozane/issues/37)
passed on both targets and [AUv2](https://github.com/binido/Otozane/issues/41)
passed on Apple Silicon. [Original 0.6.1 profiles](https://github.com/binido/Otozane/issues/49)
passed the [profile compatibility matrix](crates/otozane-service/tests/fixtures/profiles-v0.6.1/README.md#cross-platform-results)
on 2026-12-25. [#51](https://github.com/binido/Otozane/issues/51) covers
profile transfer separately from installer upgrades.

The release candidate tasks
[#58](https://github.com/binido/Otozane/issues/58),
[#59](https://github.com/binido/Otozane/issues/59), and
[#61](https://github.com/binido/Otozane/issues/61) use Linux x86_64 and
Apple Silicon where applicable.

The 2026-11-28 audio investigation reproduced the muffled equalizer response
with a 65 Hz low-pass filter and found stale filter state when re-enabling a
band. It also measured ongoing macOS virtual microphone underruns. An isolated
microphone recording is still needed to locate the clicks heard in OBS.

On 2026-12-17, a local macOS build addressed distortion in the physical
input converter. A 44.1 kHz test signal verified the fix, and the Audient iD4
passed a virtual microphone smoke test. A like-for-like Linux comparison with
the user's profile remains open.

- Optional follow-up from PR #72 review: allow artifact overwrite on failed tag-job retries and guard `scripts/e2e-macos.sh` against another running `otozaned` - 2026-12-04 session report.

_Age and wiring measured 2026-12-04. Stage comes from session reports and is only as current as the date beside it._
<!-- open-steps:end -->
