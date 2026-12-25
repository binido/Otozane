# Otozane 0.6.1 profile fixtures

## Run from the repository root

After [development setup](../../../../../DEVELOPMENT.md#setup), run
`cargo test --locked -p otozane-service packaged_061_profiles` to parse the
three two-slot profiles, check order, bypass, parameters and state lengths,
and compare the UI's pretty TOML serialization with the captured text.
This needs no running service, installed plugins or user profiles.

For native restoration, build the trusted fixtures and run the same test
with fixture checks enabled.

```sh
scripts/fetch-ysfx.sh
scripts/build-test-vst3.sh
OTOZANE_REQUIRE_TEST_FIXTURES=1 cargo test --locked -p otozane-service packaged_061_profiles
```

Expect one passing test. It substitutes local paths in memory and loads
each blob into a fresh instance without parameter overrides, including the
bypassed slots. No system plugin installation is needed. On Linux,
`scripts/e2e.sh --headless` also runs `scripts/verify-profile-roundtrip.py`
against an isolated service. It redirects every plugin to a missing path
and verifies that import, load, save, export and reimport preserve all five
profiles, including an added unknown parameter.

## Expected restoration

Each row lists the enabled slot first and the bypassed slot second.
IDs are chain IDs. Values are normalized.

| File | Enabled | Bypassed | Expected result |
| --- | --- | --- | --- |
| `linux-jsfx.toml` | 41, `slider1=0.5` | 42, `slider1=0.75` | −24 dB then bypassed −6 dB, about 0.0631× input |
| `macos-jsfx.toml` | 51, `slider1=0.625` | 52, `slider1=0.25` | −15 dB then bypassed −42 dB, about 0.1778× input |
| `linux-vst3.toml` | 71, `1=1.0` | 72, `4=1.0` | Top-left on in 71, middle-left on in 72, other switches off, unchanged audio |

- **Test Gain** (MIT) is the unversioned [v0.6.1 script](https://github.com/binido/Otozane/blob/v0.6.1/crates/otozane-plugins/tests/gain.jsfx),
  SHA-256 `3ffff1bb9758fa2038ed0c1f89757fc48b1fed003bb910014cb2f193f91b9c8e`.
  Both JSFX profiles use `gain.jsfx` and an empty UID. Each hex state decodes
  to 16 bytes, a little-endian u32 count of one, u32 index zero and f64 dB value.
- **DISTRHO Parameters 1.0.0** (ISC) comes from [DPF 4238e1c](https://github.com/DISTRHO/DPF/tree/4238e1c7f0351bbe488d79f0899c540543ac7583/examples/Parameters),
  built with `make -C examples/Parameters HAVE_OPENGL=false vst3`.
  The VST3 sample is Linux-only in 0.6.1. Its `d_parameters.vst3` UID is
  `2046504473616C636D72506472747344`. Each 198-byte state contains a
  little-endian u32 length of 194, the component data and no controller tail.
  Current hosts can substitute a native bundle with the same UID.

## Capture provenance

The [v0.6.1 release](https://github.com/binido/Otozane/releases/tag/v0.6.1)
at `1c54ade` supplied both packages. SHA-256 matched the published assets.

| Package | SHA-256 |
| --- | --- |
| `otozane-v0.6.1-linux-aarch64.tar.gz` | `46cfc0b413682b06b5a205cc58fa4779b2c42cac9b0fb30b314d8fa7390c5ed6` |
| `otozane-v0.6.1-macos-arm64.dmg` | `b425c2fe1502d1a93a80f2942286e581bb5df3d8b75b50ceb79a19672f03e7b5` |

The packaged services used disposable `XDG_CONFIG_HOME` and `OTOZANE_SOCKET`.
Linux ran in Debian 12 arm64 with a private PipeWire session, node prefix
and null source. macOS ran directly from the read-only DMG. For each
profile, scan the fixture directory, use `set_chain` with two enabled
instances, apply the table via `set_param`, let both process blocks, then
use `set_effect_enabled` to bypass the second and `save_profile_as` to save.
Processing before bypass matters because 0.6.1 applies JSFX edits in the
audio callback. No recordings or live configuration files are included.

The Linux files came from `otozane/profiles`. The macOS file came from
**Profiles → Export to a file** and matched the disk copy byte for byte.
Both platforms use the same [disk](https://github.com/binido/Otozane/blob/v0.6.1/crates/otozane-service/src/store.rs#L149)
and [UI](https://github.com/binido/Otozane/blob/v0.6.1/crates/otozane-ui/src/client.rs#L185)
envelope, a bare TOML profile with `[[chain]]` entries. Only the directory
prefix changed from `/tmp/oto49/plugins/` to `/opt/otozane-fixtures/`.
No Linux UI export was captured separately.

The earlier Linux aarch64 disk samples from the same release archive remain
for unavailable-plugin tests. `legacy-vst3.toml` has default DPF Parameters
state and `legacy-jsfx.toml` has bypassed Test Gain with an explicit slider.
