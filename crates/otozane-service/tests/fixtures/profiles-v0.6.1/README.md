# Otozane 0.6.1 profile fixtures

The Linux aarch64 `otozaned` from the official [0.6.1 release](https://github.com/binido/Otozane/releases/tag/v0.6.1)
wrote these files through `save_profile_as` in a disposable PipeWire session.
The release archive matched the published SHA-256
`46cfc0b413682b06b5a205cc58fa4779b2c42cac9b0fb30b314d8fa7390c5ed6`.

- `legacy-vst3.toml` contains DPF Parameters at its default state, built from
  the pinned ISC-licensed DPF source in `scripts/build-test-vst3.sh`.
- `legacy-jsfx.toml` contains Otozane's own 0.6.1 Test Gain fixture with an
  explicit slider value and bypass enabled.

The installation paths refer to a synthetic fixture directory. The samples
contain plugin state generated from the test effects and contain no recordings.
