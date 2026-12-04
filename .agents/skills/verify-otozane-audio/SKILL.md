---
name: verify-otozane-audio
description: Select and run Otozane verification for DSP, device routing and lifecycle, plugin integration, or profile and IPC changes. Use before reporting audio or compatibility coverage.
---

# Verify Otozane audio

1. Choose a test that can distinguish the intended behavior from the previous behavior. Run it before the workspace suite when changing shared engine, IPC, or profile code. Use [Development](../../../DEVELOPMENT.md) for setup and commands.
2. Select additional checks by the path the change exercises.
   - DSP and chain edits: use deterministic mono and stereo signals. Check the affected behavior across block sizes, bypass latency, and preservation of processor state on reorder as applicable.
   - Routing and lifecycle: use the affected platform's smoke test. For mute, disconnect, or stop-on-close, keep one recording open across the transition and check recovery. Use the actual audio backend before claiming device coverage.
   - Plugins: use the [host contract](../../../docs/plugin-host-contract.md) for the applicable format and platform. Exercise discovery, actual samples, and saved-state restoration where the diff changes them.
   - Profiles and IPC: exercise the normal service request and the serialized form when compatibility or failure recovery changes. Include unavailable effects when testing preservation.
3. Use a disposable config and socket. On PipeWire use an isolated node prefix. Verify fixtures are present and test bodies actually ran. Use the fixture-required test command in Development.
4. Report measured outcomes with the build, platform, fixture, and command. Record skipped tests, unavailable devices, and untested cases as pending.
