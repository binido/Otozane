# Built-in Effects Reference

All built-in effects operate at **48 kHz** in mono or stereo. Every parameter key below matches the keys serialized in profile `.toml` files and accepted by IPC `set_param` requests.

## Summary

| `kind` | UI name | Badges | Latency | Per-effect meter |
| --- | --- | --- | --- | --- |
| `gain` | Gain | — | `0` frames | — |
| `rnnoise` | Noise Suppression | AI | `480` frames (`10.0 ms`) | `Voice` (`%`) |
| `hush` | Hush Noise Suppression | AI, Heavy | `2119` frames (`44.1 ms`) | `SNR` (`dB`) |
| `gate` | Noise Gate | — | `0` frames | `Gain` (`dB`) |
| `equalizer` | Equalizer | — | `0` frames | — |
| `compressor` | Compressor | — | `0` frames | `Reduction` (`dB`) |
| `limiter` | Limiter | — | `240` frames (`5.0 ms`) | `Reduction` (`dB`) |

## Gain (`gain`)

Applies linear gain with a per-block linear ramp so parameter changes do not click.

| Key | UI label | Range | Default | Unit | Scale |
| --- | --- | --- | --- | --- | --- |
| `gain` | Gain | `-36.0` .. `36.0` | `0.0` | `dB` | Linear |

## Noise Suppression (`rnnoise`)

Neural noise suppression via `librnnoise` operating on fixed 480-sample (10 ms) frames at 48 kHz, with optional voice-activity gating (5 ms gate ramp). The `Voice` meter reports the frame's voice-activity probability (`0–100%`).

| Key | UI label | Range | Default | Unit | Scale |
| --- | --- | --- | --- | --- | --- |
| `mix` | Mix | `0.0` .. `100.0` | `100.0` | `%` | Linear |
| `vad_threshold` | Voice threshold | `0.0` .. `95.0` | `0.0` | `%` | Linear |
| `vad_grace` | Voice grace period | `0.0` .. `1000.0` | `200.0` | `ms` | Linear |

When `vad_threshold` is `0.0`, the voice gate stays open continuously.

## Hush Noise Suppression (`hush`)

Neural background-noise and competing-speaker suppression powered by Weya AI's `libweya_nc` (`advanced_dfnet16k`, DeepFilterNet3-based at 16 kHz) running on a dedicated worker thread. Adds constant **2119 frames (~44.1 ms)** latency. If a frame misses its worker deadline, Hush crossfades over 48 samples (1 ms) to latency-aligned dry audio without shifting latency. The `SNR` meter shows the model's estimated speech-to-noise ratio in dB.

| Key | UI label | Range | Default | Unit | Scale |
| --- | --- | --- | --- | --- | --- |
| `atten_limit` | Attenuation limit | `0.0` .. `100.0` | `100.0` | `dB` | Linear |
| `mix` | Mix | `0.0` .. `100.0` | `100.0` | `%` | Linear |

An `atten_limit` of `100.0` applies full attenuation (no limit). Lower values blend in latency-aligned dry audio to preserve natural room ambience.

**Runtime lookup order:** `$OTOZANE_HUSH_DIR`, `<binary_dir>/../lib/otozane/hush`, `<binary_dir>/../Resources/hush` (macOS app bundle), and `third_party/hush` (source builds). If missing, the effect card acts as a pass-through and displays an error while preserving parameters.

## Noise Gate (`gate`)

Linked peak-detecting noise gate with **3 dB** hysteresis between opening and closing to prevent chatter. The `Gain` meter reports current gate gain (clamped down to `-80 dB`).

| Key | UI label | Range | Default | Unit | Scale |
| --- | --- | --- | --- | --- | --- |
| `threshold` | Threshold | `-80.0` .. `0.0` | `-45.0` | `dB` | Linear |
| `range` | Range | `-80.0` .. `0.0` | `-60.0` | `dB` | Linear |
| `attack` | Attack | `0.1` .. `50.0` | `1.0` | `ms` | Logarithmic |
| `hold` | Hold | `0.0` .. `500.0` | `50.0` | `ms` | Linear |
| `release` | Release | `5.0` .. `1000.0` | `150.0` | `ms` | Logarithmic |

## Equalizer (`equalizer`)

The equalizer has 16 RBJ biquad bands. The first five keep their original defaults. Bands 6–16 start off, so existing profiles retain their sound.

- Drag a numbered point to change frequency and gain. Scroll over it to adjust Q. Pass filters only move horizontally.
- Double-click an empty spot to add a peak filter, or use **+ Band**. **Remove** switches the selected band off and clears its filter state. **Reset** restores all 16 defaults.
- Use the band menu to select overlapping points. Choose the filter type and click a numeric field to enter an exact value.
- **Before** and **After** show the live spectra at this effect's input and output. The solid response curve uses the gain scale on the left. The spectra span −90 to 0 dBFS from bottom to top. **Expand** increases the graph height.

Each band `N` (`1` through `16`) exposes four parameters:

| Key | UI label | Range | Unit | Scale |
| --- | --- | --- | --- | --- |
| `bN_type` | Band N type | `0`..`5` (Choice) | — | Discrete |
| `bN_freq` | Band N frequency | `20.0` .. `20000.0` | `Hz` | Logarithmic |
| `bN_gain` | Band N gain | `-24.0` .. `24.0` | `dB` | Linear |
| `bN_q` | Band N Q | `0.1` .. `10.0` | — | Logarithmic |

**Filter type indices (`bN_type`):** `0` = Off, `1` = Peak, `2` = Low shelf, `3` = High shelf, `4` = Low pass, `5` = High pass.

**Default bands (flat response, `0.0 dB` gain, `Q = 0.71`):**

| Band | Default type | Default frequency |
| --- | --- | --- |
| Band 1 (`b1_*`) | Low shelf (`2`) | `100.0 Hz` |
| Band 2 (`b2_*`) | Peak (`1`) | `250.0 Hz` |
| Band 3 (`b3_*`) | Peak (`1`) | `1000.0 Hz` |
| Band 4 (`b4_*`) | Peak (`1`) | `4000.0 Hz` |
| Band 5 (`b5_*`) | High shelf (`3`) | `8000.0 Hz` |
| Bands 6–16 | Off (`0`) | `1000.0 Hz` |

## Compressor (`compressor`)

Linked feed-forward compressor with soft knee and log-domain attack/release smoothing. The `Reduction` meter reports gain reduction in dB (`<= 0`).

| Key | UI label | Range | Default | Unit | Scale |
| --- | --- | --- | --- | --- | --- |
| `threshold` | Threshold | `-60.0` .. `0.0` | `-18.0` | `dB` | Linear |
| `ratio` | Ratio | `1.0` .. `20.0` | `3.0` | `:1` | Logarithmic |
| `attack` | Attack | `0.1` .. `100.0` | `5.0` | `ms` | Logarithmic |
| `release` | Release | `10.0` .. `1000.0` | `100.0` | `ms` | Logarithmic |
| `knee` | Knee | `0.0` .. `24.0` | `6.0` | `dB` | Linear |
| `makeup` | Makeup gain | `-12.0` .. `24.0` | `0.0` | `dB` | Linear |

## Limiter (`limiter`)

Linked **5 ms (240-frame) lookahead** peak limiter with hold matching the lookahead window and a hard output clamp at the ceiling. The `Reduction` meter reports gain reduction in dB (`<= 0`).

| Key | UI label | Range | Default | Unit | Scale |
| --- | --- | --- | --- | --- | --- |
| `ceiling` | Ceiling | `-24.0` .. `0.0` | `-1.0` | `dB` | Linear |
| `release` | Release | `10.0` .. `1000.0` | `60.0` | `ms` | Logarithmic |

## Default `Voice` preset

New installations start with the `Voice` preset as `Default`, and **Profiles → Presets → Voice → Create** creates a fresh copy of the same chain:

1. **Gain** (`id = 1`): `gain = 0.0`
2. **Noise Suppression** (`id = 2`): `mix = 100.0`, `vad_threshold = 60.0`, `vad_grace = 250.0`
3. **Noise Gate** (`id = 3`): `threshold = -50.0`, `range = -40.0`, `attack = 1.0`, `hold = 100.0`, `release = 150.0`
4. **Compressor** (`id = 4`): `threshold = -20.0`, `ratio = 3.0`, `attack = 5.0`, `release = 100.0`, `knee = 6.0`, `makeup = 4.0`
5. **Limiter** (`id = 5`): `ceiling = -1.0`, `release = 60.0`
