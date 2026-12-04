"""Checks active audio, digital mute, and recovery in one PCM16 recording."""

import itertools
import math
import struct
import sys
import wave


def phases(recording, mode):
    with wave.open(recording, "rb") as stream:
        channels = stream.getnchannels()
        if stream.getframerate() != 48000 or stream.getsampwidth() != 2:
            sys.exit("Expected 48 kHz PCM16 audio")
        if mode == "gain" and channels != 2:
            sys.exit("Expected stereo audio for the gain fixture")

        expected = 0.25 * 10 ** (6 / 20) / math.sqrt(2)
        while len(data := stream.readframes(4800)) == 4800 * 2 * channels:
            squares = [0] * channels
            for frame in struct.iter_unpack("<" + "h" * channels, data):
                for index, value in enumerate(frame):
                    squares[index] += value * value
            rms = [math.sqrt(total / 4800) / 32768 for total in squares]
            if not any(squares):
                yield "mute"
            elif mode == "gain" and all(abs(level - expected) < 0.05 for level in rms):
                yield "active"
            elif mode == "microphone" and max(rms) > 1e-5:
                yield "active"
            else:
                yield "transition"


recording, mode = sys.argv[1:]
if mode not in ("gain", "microphone"):
    sys.exit(f"Unknown recording check: {mode}")
runs = [(phase, sum(1 for _ in windows)) for phase, windows in itertools.groupby(phases(recording, mode))]
print(f"100 ms audio windows by phase: {runs}")
if any(phase == "transition" and windows > 2 for phase, windows in runs):
    sys.exit("Audio outside the expected phases exceeded two 100 ms transition windows")

stable = [phase for phase, windows in runs if windows >= 5 and phase != "transition"]
while stable and stable[0] == "mute":
    stable.pop(0)
while stable and stable[-1] == "mute":
    stable.pop()

if stable != ["active", "mute", "active"]:
    sys.exit(f"Expected {mode} signal, digital silence, and recovery in the same recording")
print(f"Verified {mode} signal, mute, and recovery")
