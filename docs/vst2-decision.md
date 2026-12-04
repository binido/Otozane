# VST2 Distribution Decision for Otozane 1.0

**Decision:** Exclude VST2 hosting from Otozane 1.0 on both Linux (`x86_64`, `aarch64`) and macOS Apple Silicon (`arm64`).  
**Issues:** Closes #46; conditional implementation issue #47 does not proceed.

## Summary

Otozane ships MIT-licensed source and prebuilt `otozaned` binaries via GitHub Releases (`.deb`, `.rpm`, `PKGBUILD`/tarball for Linux; `.dmg` for macOS Apple Silicon). Otozane does not hold a pre-October-2018 Steinberg VST2 license agreement, and no clean-room alternative eliminates binary-redistribution or trademark risk for an MIT-licensed host. Native Apple Silicon VST2 hosting was also never standardized by Steinberg.

## Primary Sources

1. **Steinberg Developer Forum — no new VST2 host licenses**  
   <https://forums.steinberg.net/t/can-i-create-vst-2-support-for-host-application-vst-3-license/202012/4>  
   Steinberg staff confirmed after internal legal review (July–August 2020) that the VST3 license covers VST3 only and that Steinberg no longer makes the VST2 SDK available or enters into new VST2 host or plug-in license agreements (discontinued October 2018).
2. **VST 3 Developer Portal — Licensing FAQ (Specific VST 2)**  
   <https://steinbergmedia.github.io/vst3_dev_portal/pages/FAQ/Licensing.html#specific-vst-2>  
   Source trees may not redistribute Steinberg's VST2 headers (`aeffect.h`, `aeffectx.h`), and distributing VST2 binaries is permitted only for parties who signed a VST2 license agreement prior to October 2018. By contrast, VST 3 SDK 3.8.x is MIT-licensed (<https://github.com/steinbergmedia/vst3sdk/blob/master/LICENSE.txt>).
3. **VST Trademark Usage Guidelines**  
   <https://steinbergmedia.github.io/vst3_dev_portal/pages/VST%2B3%2BLicensing/Usage%2Bguidelines.html>  
   `"VST"` is a registered trademark of Steinberg Media Technologies GmbH; clean-room headers grant no trademark rights to advertise `"VST2"` or `"VST Compatible"` support.
4. **Apple Silicon (`arm64`) status**  
   VST2 licensing ended two years before Apple Silicon launched. Steinberg never released an Apple Silicon VST2 SDK and dropped native Apple Silicon VST2 hosting in Cubase/Nuendo 12+ (Rosetta 2 Intel only). Under Otozane's native-only, no-bridge 1.0 contract, Intel-only `.vst` bundles are out of scope.

## Alternative Headers and Rust Crates Evaluated

| Option | License | Provenance & Status | Binary Redistribution Fit for MIT Otozane |
| --- | --- | --- | --- |
| Official Steinberg VST2 SDK | Proprietary (closed Oct 2018) | Steinberg; discontinued | **Disqualified.** Header redistribution and new binary host distribution prohibited without a pre-2018 agreement. |
| VeSTige (`LMMS/lmms`) | GPL-2.0-or-later | Reverse-engineered for LMMS | **Incompatible.** Copyleft applies to combined `otozaned` binaries; no trademark grant. |
| FST (`git.iem.at/zmoelnig/FST`) | GPL-3.0-or-later | Clean-room reverse-engineering | **Incompatible.** Copyleft applies to combined `otozaned` binaries; README warns against `"VST"` branding. |
| `Xaymar/vst2sdk` | BSD-3-Clause | Clean-room + VST3-derived headers + binary scanning | **Unresolved legal/trademark risk.** No trademark grant or legal assurance; conflicts with Steinberg's stated binary-distribution ban without a pre-2018 license. |
| `RustAudio/vst-rs` | MIT | Archived / deprecated (2023) | **Disqualified.** README explicitly advises against using it due to VST2 discontinuation. |
| `RustAudio/vst2-sys` | MIT OR Apache-2.0 | Unmaintained since 2021 | **Disqualified.** Unaudited provenance, unmaintained, no macOS `CFBundle` host loader. |

## Fixture and Third-Party Availability (Build vs. Test Terms)

| Platform | Redistributable Native Test Fixture | Independent Third-Party Native Effect | Assessment |
| --- | --- | --- | --- |
| Linux `x86_64` & `aarch64` | **DISTRHO DPF `examples/Parameters`** (<https://github.com/DISTRHO/DPF>, commit `4238e1c`, using `distrho/src/xaymar-vst2`). **Build terms:** ISC + BSD-3-Clause (`DPF/LICENSING.md` copyright attribution; no Steinberg SDK files; no Steinberg trademark grant). **Test distribution terms:** build/test only in a disposable fixture dir; never bundled in Otozane binaries. | **DISTRHO DPF-Plugins v1.7 `3BandEQ`** (<https://github.com/DISTRHO/DPF-Plugins/releases/tag/v1.7>, LGPL-3.0 + BSD-3-Clause) and **LSP Plugins 1.2.37** (<https://github.com/lsp-plugins/lsp-plugins/releases/tag/1.2.37>, LGPL-3.0). **Build terms:** not built or linked by Otozane. **Test distribution terms:** external download into a disposable test directory only; never redistributed with Otozane. | Technically buildable/testable, but blocked by Steinberg host-licensing and trademark terms. |
| macOS Apple Silicon (`arm64`) | **DISTRHO DPF `examples/Parameters`** (<https://github.com/DISTRHO/DPF>, commit `4238e1c`, using `distrho/src/xaymar-vst2`). **Build terms:** ISC + BSD-3-Clause (`DPF/LICENSING.md` copyright attribution; no Steinberg SDK files; no Steinberg trademark grant). **Test distribution terms:** build/test only in a disposable fixture dir; never bundled in Otozane binaries. | **DISTRHO DPF-Plugins v1.7 `3BandEQ`** (`macos-universal.dmg`, <https://github.com/DISTRHO/DPF-Plugins/releases/tag/v1.7>, LGPL-3.0 + BSD-3-Clause; shares DPF framework with fixture) and **Airwindows** (<https://github.com/airwindows/airwindows>, MIT). **Build terms:** not built or linked by Otozane. **Test distribution terms:** external download into a disposable test directory only; never redistributed with Otozane. Mainstream native `arm64` `.vst` plugins are largely absent. | Weak native ecosystem on Apple Silicon plus the same Steinberg licensing/trademark blockers. |

## Consequence

VST2 is excluded from Otozane 1.0 and documented as a product limitation in [README.md](../README.md). Native 1.0 coverage proceeds through VST3, CLAP, Audio Units (macOS), LV2, LADSPA, and JSFX.
