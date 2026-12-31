# Changelog

Every release has a section here. The release workflow publishes the section
for the tagged version as the GitHub release notes and fails if it is missing.

## 0.11.0 - 2026-12-31

### New

- **Interactive 16-band equalizer and live spectrum analyzer.** Expanded the
  built-in **Equalizer** from 5 to 16 bands (with bands 6–16 disabled by default
  so existing profiles stay compatible) and replaced the static curve with an
  interactive editor: double-click to add bands, drag colored points to adjust
  frequency and gain, scroll to change Q, or edit exact values directly. Live
  before-and-after FFT spectra render behind the response curve and clear
  automatically when audio stops.
- **Universal Linux and macOS installer.** `scripts/install.sh` now detects
  Linux `x86_64` and Apple Silicon macOS 26+ from a single command, verifies
  release checksums, stages and signature-checks `Otozane.app` from the macOS
  DMG with rollback support, and keeps native package manager and tarball
  installs on Linux.

### Changed

- **Overview levels card and horizontal signal chain.** Placed input and output
  meters inside a dedicated **Levels** card with color-coded dB zones,
  peak-hold markers, clip indication, and a live status pill (`Live`,
  `No effects`, `Muted`, `Clip`, etc.). Longer **Signal chain** pipelines now
  wrap into compact horizontal rows instead of collapsing into a tall vertical
  column, keeping connectors paired with nodes and truncating long plugin names
  with full-name tooltips.
- **Settings layout, About card, and UI spacing.** Redesigned **Settings →
  About** as a compact card featuring the app logo, version, license details,
  and a **GitHub** button; increased Settings row spacing and aligned macOS
  virtual microphone controls; hid scrollbars across panels to reclaim space;
  and removed redundant hints on **Overview**.
- **Reorganized documentation.** Rewrote `README.md` and split user,
  installation, effects, plugin, configuration, IPC, architecture, and
  troubleshooting guides under `docs/`, alongside `CONTRIBUTING.md` and
  `SECURITY.md`.

**Full diff**: https://github.com/binido/Otozane/compare/v0.10.0...v0.11.0

## 0.10.0 - 2026-12-26

### Changed

- **Redesigned desktop interface.** Reorganized all four pages so everyday
  controls stay immediately visible, including in compact `720 × 480` windows:
  - **Overview** places input and output level meters first and stacks the
    signal flow vertically on narrow widths.
  - **Effects** simplifies the effect chain while keeping load warnings visible
    and separates plugin browsing into a dedicated search panel with scanning,
    empty, and error states.
  - **Profiles** clearly identifies the active profile and distinguishes
    automatic saving from **Save as new profile**.
  - **Settings** puts microphone, channel format, and startup controls first,
    makes full switch rows clickable with keyboard activation, and moves
    detailed diagnostics under **Audio details**.

### Fixed

- **Faster LV2 discovery and Linux scanner cleanup.** Indexed LV2 metadata
  parsing significantly speeds up scanning large plugin collections (such as
  LSP and Calf), resolves symlinked bundle aliases and system-installed bundles
  with external shared libraries on Linux, skips vocabulary-only LV2 bundles
  instead of reporting errors, and terminates Linux scanner helper processes
  when `otozaned` stops mid-scan.
- **Preset profile saving order.** Applying a built-in preset now waits for the
  new profile to save before updating the effect chain so changes do not land
  in the previously active profile.

**Full diff**: https://github.com/binido/Otozane/compare/v0.9.0...v0.10.0

## 0.9.0 - 2026-12-23

### New

- **LADSPA plugins.** Linux and Apple Silicon macOS now support native LADSPA
  1.1 audio effects alongside VST3, CLAP, Audio Unit, LV2, and JSFX plugins.
  Otozane scans `~/.ladspa`, `/usr/local/lib/ladspa`, and `/usr/lib/ladspa` (or
  `LADSPA_PATH` when set) plus configured `plugin_dirs` in isolated helper
  processes, and stores parameter values in profiles.
- **Unavailable plugin preservation and cards.** When a profile references a
  missing, incompatible, or failed plugin, Otozane now keeps the slot and its
  saved parameters and state intact across chain edits, reorders, profile
  saves, and imports, and displays an unavailable effect card with its format
  badge and diagnostic message while the rest of the chain keeps running.

### Fixed

- **macOS microphone level drop during calls.** Added a longer capture
  reconfiguration settle window (1.5 s) and deferred pending capture rebuilds
  while **Otozane Microphone** is still reconfiguring, giving Voice Processing
  (`VPAU`) time to finish aggregate-device setup and release `AudioDeviceDuck`
  on duplex audio interfaces so macOS does not latch the input stream around
  −30 dB when joining a call.
- **Plugin discovery and profile restoration.** Excluded non-audio LV2 plugins
  before validating required ports, preserved diagnostics for LV2 plugins with
  untyped ports, ensured explicit parameter values apply when restoring VST3
  and JSFX plugins, distinguished unsupported plugin state from empty state
  payloads, and kept edit debounce intact on name-only profile renames and
  save-as operations.

**Full diff**: https://github.com/binido/Otozane/compare/v0.8.2...v0.9.0

## 0.8.2 - 2026-12-21

### Fixed

- **macOS audio recovery during calls and Core Audio reconfigurations.**
  Active capture, virtual microphone, and monitor streams now watch Core Audio
  reconfiguration and abnormal I/O notifications and cleanly rebuild after a
  short settle window, recovering automatically when another app (such as a
  browser call using Voice Processing) reconfigures the audio interface or
  virtual microphone without needing a restart.
- **macOS device polling overhead.** Input device polling now queries Core
  Audio HAL properties directly instead of enumerating every device's format
  and buffer ranges once per second.

**Full diff**: https://github.com/binido/Otozane/compare/v0.8.1...v0.8.2

## 0.8.1 - 2026-12-19

### New

- **macOS input sample rate selector.** **Settings → Audio** now lets you pick
  **Auto**, **44.1 kHz**, or **48 kHz** for the physical microphone while
  keeping internal processing at 48 kHz. Unsupported rates and failed rate
  switches fall back to the device's default rate. **Diagnostics** also shows
  the active capture sample rate.

### Fixed

- **macOS startup and post-silence audio dropouts.** Increased playback jitter
  headroom, preserved learned clock-drift correction across buffer trims,
  guarded initial capture quantum startup, prevented App Nap and timer
  coalescing during active capture, and raised the Hush worker thread priority
  on macOS.
- **macOS virtual microphone driver.** Added a 64-frame safety offset for Core
  Audio aggregate devices, preserved buffered audio across short write gaps, and
  reset the ring run when a new I/O epoch starts. Reinstall **Otozane
  Microphone** from **Settings → Virtual microphone** after updating to apply
  the driver update.

**Full diff**: https://github.com/binido/Otozane/compare/v0.8.0...v0.8.1

## 0.8.0 - 2026-12-17

### New

- Apple Silicon macOS now supports native Audio Unit effects.
- Linux and macOS now support native LV2 effects.

### Fixed

- **macOS microphone capture.** Converting an audio interface's input to
  48 kHz preserves high frequencies and reduces unwanted tones. The change
  improves capture from interfaces running at 44.1 kHz.

**Full diff**: https://github.com/binido/Otozane/compare/v0.7.0...v0.8.0

## 0.7.0 - 2026-12-12

### New

- **CLAP plugins.** Native Linux and Apple Silicon macOS CLAP audio effects
  now load alongside VST3 and JSFX plugins. Otozane scans `~/.clap`,
  `/usr/lib/clap` (Linux), `~/Library/Audio/Plug-Ins/CLAP`,
  `/Library/Audio/Plug-Ins/CLAP` (macOS), and extra paths from `CLAP_PATH`.
  Parameters and supported plugin state are saved in profiles.
- **macOS VST3 plugins.** Native Apple Silicon and universal `.vst3` bundles
  in `~/Library/Audio/Plug-Ins/VST3` and `/Library/Audio/Plug-Ins/VST3` now
  scan and run on macOS, with parameters and state saved in profiles.

### Changed

- **Manual-only updates.** **Settings → Updates** now checks for new versions,
  shows release notes and channel-specific instructions, and opens the GitHub
  release page instead of installing updates in-app. Tarball installs via
  `install.sh` now roll back automatically if a file swap fails.
- **Supported Linux architecture.** Release packages now target Linux `x86_64`
  and macOS Apple Silicon (`arm64`); Linux `aarch64` release builds have been
  dropped.

### Fixed

- **macOS:** installing or reinstalling the virtual microphone HAL driver now
  sets `root:wheel` ownership and recovers cleanly if an installation fails.
- MIDI-only VST3 effects are hidden from the plugin browser.

**Full diff**: https://github.com/binido/Otozane/compare/v0.6.2...v0.7.0

## 0.6.2 - 2026-11-28

### Fixed

- Equalizer bands clear their previous audio when turned off, preventing a pop
  when turned back on. The low-pass and high-pass labels now say which
  frequencies each filter cuts.
- Hush fades between noise suppression and the original signal when
  processing misses a deadline. The effect keeps the same latency.
- **macOS:** Otozane Microphone compensates for small clock differences
  between the physical input and the virtual device and smooths transitions
  when audio is temporarily unavailable.

**Full diff**: https://github.com/binido/Otozane/compare/v0.6.1...v0.6.2

## 0.6.1 - 2026-11-25

### Fixed

- Bypassing or removing an effect with latency keeps the dry microphone signal
  aligned during the fade. Invalid plugin samples are filtered before they can
  disrupt the rest of the effect chain.
- Switching profiles restores saved plugin state. Profile names that differ
  only by case no longer overwrite each other. Unreadable profiles are backed
  up before defaults are saved.
- **Linux:** fixed a PipeWire crash during stream teardown. Re-enabling the
  monitor discards stale audio, and reconnect errors remain visible until the
  connection recovers.
- **macOS:** capture continues through temporary Core Audio overloads. The
  virtual microphone driver also checks its read boundaries.
- Plugin scanning limits how much output is kept in memory and rebuilds
  damaged caches. JSFX files and their imports are checked against size
  limits before loading.
- The updater checks the types of required files and directories in update
  packages before installing them.

**Full diff**: https://github.com/binido/Otozane/compare/v0.6.0...v0.6.1

## 0.6.0 - 2026-11-24

### New

- **Settings → Updates** checks GitHub for new versions and shows their
  release notes. On supported installations, Otozane verifies the download
  against the release checksums and asks before installing and restarting.
  Optional automatic checks run every 6 hours, 12 hours, 1 day (default), or
  1 week. Arch and unsupported installations get a link to the release.
- **Settings → About Otozane** shows the installed version, the MIT license,
  and creator Binido offline. It also links to the GitHub repository.
- **AI** and **Heavy** badges identify neural effects and presets that use
  them and show where processing may take more CPU time.

### Fixed

- Button labels and the **Voice** preset text are centered in their controls.

### Upgrading

- Install 0.6.0 using the [existing installation steps](https://github.com/binido/Otozane#install).
  The in-app updater is available starting with this version.

**Full diff**: https://github.com/binido/Otozane/compare/v0.5.0...v0.6.0

## 0.5.0 - 2026-11-22

### New

- **Stop processing when the window is closed** in **Settings → Background**.
  Otozane starts processing when you open it and exits the interface when you
  close it, so nothing processes audio in the background on a laptop or a
  low-power PC. Apps keep **Otozane Microphone** selected and receive silence
  until you reopen Otozane. The option is off by default and disables login
  start. On Linux a small idle process keeps the microphone so it does not
  disappear.

### Fixed

- **macOS:** switching between Mono and Stereo no longer restarts the
  microphone stream. The silence at the switch went from about 200 ms down to
  about 15 ms.
- **macOS:** the Dock icon has the same size as other apps' icons, whether
  Otozane is running or not.
- Interface polish:
  - The plugin search field no longer runs under **Rescan**.
  - Segmented controls (**Theme**, **Format**) have equal segments and thin
    dividers.
  - The plugin browser shows no stray dots for scripts without an author or
    tags.
  - No empty strip under an effect card with a load error.
  - The Equalizer card is as wide as the other cards, and profile actions
    line up.
  - In narrow windows, the mode switch, row descriptions and the **Bypassed**
    badge no longer overlap other controls.
- Stopping the service during a plugin scan no longer waits for processes
  started by a plugin.
- Building from source on ARM Linux no longer fails in the VST3 hosting code.

### Other

- Development scripts respect `CARGO_TARGET_DIR`. `OTOZANE_SCREENSHOT_SIZE`
  sets the window size for UI screenshots.

**Full diff**: https://github.com/binido/Otozane/compare/v0.4.1...v0.5.0

## 0.4.1 - 2026-11-22

### New

- **JSFX plugins.** Effects written in REAPER's JSFX language now load like
  VST3 plugins. Put the scripts in `~/.config/REAPER/Effects` (on macOS
  `~/Library/Application Support/REAPER/Effects`, or any folder
  added to the plugin directories), press **Rescan**, and pick them in the
  plugin browser, marked JSFX.
  - Sliders appear as parameters and are saved in the profile together with
    the script's own state.
  - A script that fails to compile shows the error on its effect card.
  - Scripts with graphics (`@gfx`) work, but their graphics are not shown.
    MIDI is not passed to scripts.
- **Mono or Stereo without a restart.** Switch the format in **Settings →
  Audio → Format**, the audio service applies it right away. Apps recording
  from Otozane Microphone keep recording, with a short silence at the switch.
  Effects and plugins are rebuilt for the new format and keep their settings.
- `set_channels` IPC request (`{"cmd":"set_channels","channels":2}`).
- **The tray and menu bar icon shows the state.** It is crossed out when
  Muted, on an audio error or when the service is stopped, and dimmed when
  effects are bypassed (**No effects**).

### Fixed

- The Linux tray showed the full app icon with its dark background. Linux and
  macOS now share one monochrome icon that the panel recolours to match its
  theme, and it stays visible on light panels.
- In **Settings**, labels of rows without a description (such as **Theme**)
  are centred vertically.

### Other

- Building from source now needs `cmake` and `scripts/fetch-ysfx.sh` for JSFX
  support. Without the ysfx sources Otozane builds without JSFX. See
  [docs/development.md](docs/development.md).

**Full diff**: https://github.com/binido/Otozane/compare/v0.4.0...v0.4.1

## 0.4.0 - 2026-11-14

### New

- **macOS version.** Otozane now runs on macOS 26 and later on Apple Silicon.
  Download `otozane-v0.4.0-macos-arm64.dmg` and drag **Otozane** into
  **Applications**. The app is not notarized: on first launch right-click it
  in Finder and choose **Open**.
- **Otozane Microphone on macOS.** A small audio driver ships inside the app.
  Click **Install** on the Overview page, enter the administrator password,
  and select **Otozane Microphone** as the microphone in Discord, OBS, Zoom or
  any other app. No BlackHole or other virtual audio software is needed.
  - Only Otozane can play into it, so audio from other apps never ends up in
    your microphone.
  - It can be the system default input and is never offered as an output.
  - **Settings → Virtual microphone** reinstalls the driver after an update or
    removes it. Installing restarts the system audio service, so all sound
    pauses for a moment.
- **Everything from Linux works on macOS**: all built-in effects including
  RNNoise and Hush, profiles, **On / No effects / Muted** and **Listen to
  myself**. Hush uses about 2% of one core on Apple Silicon.
  - **Automatic** input follows the system default microphone and skips
    virtual devices.
  - Microphones and outputs at other sample rates (Bluetooth headsets at
    16 kHz, outputs at 44.1 kHz) are resampled to and from 48 kHz.
- **Menu bar icon on macOS.** Shows the service state, switches the mode, shows
  the window and quits. Closing the window only hides it, the menu bar icon or
  the Dock icon brings it back.
- **Start with session on macOS** installs a launch agent, so the audio
  service starts when you log in.
- The macOS window uses the system frame (rounded corners, traffic lights)
  and is drawn with Metal.

Not available on macOS yet: VST3 plugins.

### Other

- No behaviour changes on Linux. Device handling shared by both platforms
  moved into `otozane-core`.
- Building on macOS: `scripts/build-rnnoise.sh`, `scripts/build-hush.sh`,
  `scripts/build-driver.sh`, then `cargo build --release` and
  `scripts/package-macos.sh`. See [docs/development.md](docs/development.md).
- `scripts/ipc.py` finds the service socket on macOS.

**Full diff**: https://github.com/binido/Otozane/compare/v0.3.0...v0.4.0

## 0.3.0 - 2026-11-13

### New

- **Hush Noise Suppression.** A new built-in effect that removes background
  noise and other people's voices, keeping only yours. Built on Weya AI's Hush
  model (DeepFilterNet3, fine-tuned). In a test with a competing speaker it
  cut the other voice by about 13 dB, where RNNoise managed under 1 dB. It adds
  about 44 ms of latency.
  - **Attenuation limit** sets how far noise is pushed down (0-100 dB, 100 =
    no limit), for a more natural sound with some background left in.
  - **Mix** blends the processed and the original signal.
  - The Hush runtime ships with the Linux packages in `/usr/lib/otozane/hush/`.
    When building from source, run `scripts/build-hush.sh`. Without it Otozane
    still works and the effect shows "Hush is not installed".
- **Listen to myself.** A switch on **Overview → Input** plays the processed
  microphone, exactly as apps hear it, to your default output. It follows the
  output when you switch devices, and its volume is in the system mixer as
  "Otozane Monitor". It is always off when the service starts. Use headphones:
  speakers feed back into the microphone.
- **Muted mode.** Next to **On** and **No effects**: capture stops,
  "Otozane Microphone" outputs silence, and almost no CPU is used. Not
  remembered: the service always starts unmuted.
- **CPU-free bypass.** A bypassed effect no longer uses any CPU. Turning it
  back on is still click-free.
- **Peak hold** on the Overview level meters.

### Fixed

- A re-enabled effect could briefly play audio left over from before it was
  bypassed. It now stays dry until its buffers have refilled.
- PipeWire could raise the capture block size to 2048 frames when another app
  asked for more latency (for example `pw-play`). Capture is now capped at
  1024 frames, so Hush does not drop frames.
- Switching between **On** and **No effects** no longer sends a mute request
  that older services rejected.

### Other

- The README is restructured, with screenshots in light and dark themes.

**Full diff**: https://github.com/binido/Otozane/compare/v0.2.0...v0.3.0
