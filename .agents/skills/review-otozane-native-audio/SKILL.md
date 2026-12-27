---
name: review-otozane-native-audio
description: Review Otozane changes to audio callbacks, PipeWire, Core Audio, the HAL driver, and native plugin or DSP runtime interfaces for timing, ownership, and recovery.
---

# Review Otozane native audio

1. Trace the changed call path from the backend into the engine against [Architecture](../../../docs/architecture.md). Identify which code runs in the callback, on a controller or OS thread, and in a discovery helper.
2. Inspect the callback path, including early exits, contention, and destruction. Verify preallocation and bounded work, return retired processors to the controller, and keep I/O and blocking waits outside the callback. Check the intended output if a buffer, worker result, or lock is unavailable.
3. For each changed unsafe block or `unsafe impl Send/Sync`, verify the pointer, buffer bounds, ownership, callback lifetime, and thread conditions at the call site. Inspect partial initialization and teardown. Record the conditions in a `SAFETY` comment or `# Safety` documentation where callers need them.
4. Verify that ordinary input and device errors remain recoverable. For native plugins, check where a scan failure is contained and how the service reports a failed load. Verify that an unrelated running effect can keep processing.
5. Link changed contracts to a focused test or a platform run. Label evidence from Rust tests, subprocesses, and real-device audio separately.
