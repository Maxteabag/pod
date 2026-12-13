"""Small direct-wire checks with no source downloads or speech models."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import numpy as np
from wire_sweep import WIRE_RATE, carrier, cases, verify_reference, voice


class ToneSource:
    rate = 22050

    def native_pcm(self, *_):
        time = np.arange(self.rate // 2) / self.rate
        return np.sin(2 * np.pi * 9000 * time)


class DirectWire(unittest.TestCase):
    def test_a_tone_above_8_khz_survives_until_the_wire(self):
        data = voice(ToneSource(), [("nb", "tone")], 167, 50)
        self.assertEqual(len(data) % 3, 0)
        peak = np.argmax(np.abs(np.fft.rfft(data)))
        self.assertAlmostEqual(peak * WIRE_RATE / len(data), 9000, delta=3)

    def test_levels_are_calibrated_before_reduction(self):
        group = cases({}, ToneSource())
        clean, _, _ = next(group)
        self.assertIsNone(clean["wireSnr"])
        meta, packets, reduced = next(group)
        self.assertEqual(meta["noise"], "gust")
        self.assertEqual(meta["snr"], 20)
        self.assertAlmostEqual(meta["wireSnr"], 20, delta=0.01)
        self.assertNotAlmostEqual(meta["detectorSnr"], 20, delta=0.1)
        self.assertEqual(list(map(len, reduced)), [meta["samples"]] * 2)
        start, end = meta["start"] * 3 // 2, meta["end"] * 3 // 2
        np.testing.assert_array_equal(packets[0][:start], packets[1][:start])
        np.testing.assert_array_equal(packets[0][end:], packets[1][end:])

    def test_offline_and_corrupt_inputs_do_not_fall_back_to_a_download(self):
        ref = {
            "license": "CC0",
            "source": "https://invalid.example",
            "sha256": "f" * 64,
        }
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch("recordings.subprocess.run") as run,
        ):
            root = Path(tmp)
            with self.assertRaises(FileNotFoundError):
                carrier(root, "wind", ref, False)
            (root / "wind.mp3").write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "SHA256"):
                carrier(root, "wind", ref, True)
            run.assert_not_called()

    def test_changed_labels_fail_even_if_the_generation_receipt_claims_a_match(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            reference = Path(__file__).with_name("wire_sweep.json")
            (root / "audit.json").write_text(reference.read_text())
            (root / "cases.jsonl").write_text(json.dumps({"start": 320, "end": 960}))
            with self.assertRaisesRegex(ValueError, "cases.jsonl has SHA256"):
                verify_reference(root)
