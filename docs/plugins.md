# Third-Party Plugins

Otozane hosts native real-time audio effects across six plugin formats on Linux (`x86_64`) and macOS (Apple Silicon `arm64`). Instruments, MIDI-only processors, CPU architecture bridges, and VST2 plugins are excluded.

## Supported formats

| Format | Platforms | Default search roots | Environment override | State saved in profiles | Latency compensation |
| --- | --- | --- | --- | --- | --- |
| **VST3** | Linux, macOS (`arm64`) | Linux: `~/.vst3`, `/usr/lib/vst3`, `/usr/local/lib/vst3`<br>macOS: `~/Library/Audio/Plug-Ins/VST3`, `/Library/Audio/Plug-Ins/VST3` | None (use `plugin_dirs`) | Component + controller state (hex) + explicit parameters | Initial latency (`getLatencySamples`, max 1 s) |
| **CLAP** | Linux, macOS (`arm64`) | Linux: `~/.clap`, `/usr/lib/clap`<br>macOS: `~/Library/Audio/Plug-Ins/CLAP`, `/Library/Audio/Plug-Ins/CLAP` | `CLAP_PATH` appends absolute directories | State extension (when supported) + explicit parameters | Initial latency (latency extension, max 1 s) |
| **Audio Units (AUv2)** | macOS (`arm64`) only | System `AudioComponent` registry (`aufx` effects; typically installed in `~/Library/Audio/Plug-Ins/Components`, `/Library/Audio/Plug-Ins/Components`) | System registry | `ClassInfo` plist (when supported) + explicit parameters | Initial latency (`kAudioUnitProperty_Latency`, max 1 s) |
| **LV2** | Linux, macOS (`arm64`) | Linux: `~/.lv2`, `/usr/local/lib/lv2`, `/usr/lib/lv2`<br>macOS: `~/Library/Audio/Plug-Ins/LV2`, `/Library/Audio/Plug-Ins/LV2`, `~/.lv2`, `/usr/local/lib/lv2`, `/usr/lib/lv2` | `LV2_PATH` replaces defaults if it contains at least one absolute path (relative entries are ignored) | Portable LV2 State extension + explicit control values | Initial latency (designated latency port, max 1 s) |
| **LADSPA 1.1** | Linux, macOS (`arm64`) | `~/.ladspa`, `/usr/local/lib/ladspa`, `/usr/lib/ladspa` | `LADSPA_PATH` replaces defaults if it contains at least one absolute path (relative entries are ignored) | Explicit control input values (no standard opaque state API) | Initial latency if plugin exposes a `latency` or `_latency` control output port (max 1 s) |
| **JSFX** *(via ysfx)* | Linux, macOS (`arm64`) | Linux: `~/.config/REAPER/Effects`<br>macOS: `~/Library/Application Support/REAPER/Effects`<br>(also scans VST3 roots and `plugin_dirs`, up to 4 levels deep) | None (use `plugin_dirs`) | Slider values + `@serialize` data | Initial latency (`pdc_delay`, max 1 s) |

### Extra plugin directories

Add custom absolute search directories in `config.toml` under `plugin_dirs`:

```toml
plugin_dirs = ["/opt/audio/plugins", "/home/alice/my-jsfx"]
```

`plugin_dirs` entries are scanned for file-based formats (VST3, CLAP, LV2, LADSPA, and JSFX). Native bundle directories (`.vst3`, `.clap`, `.lv2`, `.component`) are never walked as JSFX scripts.

## Scanning and using plugins

1. Open **Effects → Add effect → VST3 / CLAP / JSFX plugin...** to open the plugin browser.
2. Click **Rescan** after installing or updating plugins. `otozaned` caches scan results in `plugins-v5.json` inside the configuration directory and scans automatically on first launch when the cache is absent.
3. Search by plugin name, vendor, format, or category, then click an entry to append it to your chain.
4. Edit exposed parameters directly on the effect card.

### Scan isolation

Each native candidate (VST3, CLAP, AUv2, LV2, LADSPA) is probed in a separate `otozaned` helper process with a 30-second timeout and 1 MiB stdout cap. A crashing or hanging candidate is discarded and listed under scan errors without interrupting live audio or losing working plugins. JSFX scripts are parsed for metadata (`desc:` and sliders) without compiling or running script code.

## Platform notes

- **Linux LV2 bundles with external shared libraries**: LV2 binaries normally resolve inside their `.lv2` bundle. On Linux, Otozane also allows direct root-owned symlinks inside system bundles under `/usr/lib/lv2` pointing to regular root-owned, non-group/world-writable shared libraries under `/usr/lib` (supporting system packages such as Calf). Vocabulary-only LV2 bundles are skipped without errors.
- **macOS Apple Silicon**: Native plugins (VST3, CLAP, AU, LV2, LADSPA) must contain an `arm64` Mach-O slice (native Apple Silicon or universal binary). Intel-only (`x86_64`) bundles are rejected with a diagnostic message.
- **macOS Audio Units**: Only synchronous AUv2 audio effects (`aufx`) are admitted. AUv3 app extensions, asynchronously instantiated components, instruments (`aumu`), music effects (`aumf`), generators, mixers, and output units are excluded.

## Unavailable plugins and cross-platform profiles

When a profile references a plugin that is missing, incompatible with the current OS or CPU architecture, or fails to load:

- The effect remains in the chain as an **unavailable pass-through card** displaying its format badge and load error.
- All other effects in the chain continue processing audio normally.
- Saved plugin references, parameter values, opaque state blobs, and enabled/bypass flags remain intact through chain edits, saves, profile exports, and reimports (for example moving a profile from Linux to macOS and back).

## Limitations

- **In-process audio execution**: Scanning is process-isolated, but loaded native plugins run inside `otozaned`. A plugin that crashes during audio processing stops the service (on Linux PipeWire removes **Otozane Microphone** until `otozaned` restarts; on macOS the HAL driver outputs silence).
- **No VST2 support**: VST2 is excluded because Steinberg discontinued VST2 host licensing in October 2018 and never standardized native Apple Silicon VST2 hosting. See [VST2 distribution decision](vst2-decision.md).
- **No custom plugin editor windows**: All plugin parameters are controlled through Otozane's effect cards. JSFX `@gfx` graphics and MIDI input are not supported.
- **Fixed initial latency**: Plugin latency is read after activation (capped at 48,000 frames / 1 second). Dynamic runtime latency changes while processing are not yet applied (tracked in [#67](https://github.com/binido/Otozane/issues/67)).

For adapter architecture and qualification evidence, see [Native plugin host contract](plugin-host-contract.md).
