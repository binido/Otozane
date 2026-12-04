import math
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import wave

VERIFIER = Path(__file__).resolve().parents[1] / "verify-recording.py"


class RecordingVerification(unittest.TestCase):
    def verify(self, segments):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "audio.wav"
            with wave.open(str(path), "wb") as stream:
                stream.setnchannels(2)
                stream.setsampwidth(2)
                stream.setframerate(48000)
                for amplitude, windows in segments:
                    cycle = []
                    for frame in range(48):
                        sample = round(amplitude * 32767 * math.sin(math.tau * frame / 48))
                        cycle.append(struct.pack("<hh", sample, sample))
                    stream.writeframes(b"".join(cycle) * (100 * windows))
            return subprocess.run(
                [sys.executable, VERIFIER, path, "gain"], capture_output=True, text=True, timeout=5
            )

    def test_short_phase_boundaries_are_accepted(self):
        result = self.verify([(0.5, 20), (0.25, 2), (0, 10), (0.25, 1), (0.5, 20)])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_sustained_wrong_gain_is_rejected(self):
        result = self.verify([(0.5, 20), (0.25, 10), (0, 10), (0.5, 20)])
        self.assertIn("exceeded two 100 ms transition windows", result.stderr)
        self.assertNotEqual(result.returncode, 0)
