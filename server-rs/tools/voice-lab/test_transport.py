"""Challenge the paced replay verifier without a model, provider or audio device."""

import hashlib
import json
import tempfile
import unittest
from pathlib import Path

import numpy as np
from timing_check import verify, verify_input
from transport import apple_wire, returned


class CaptureEvidence(unittest.TestCase):
    def setUp(self):
        # The labelled speech ends at 60 ms. A scripted 20 ms reaction reaches
        # the second 40 ms tap. Its final 16 samples come from the drain.
        self.row = {
            "offset": 0,
            "samples": 1920,
            "start": 160,
            "end": 960,
            "seed": 17,
            "phrase": 1,
            "language": "en",
            "noise": "rain",
            "snr": 5,
        }
        self.info = {
            "offset": 0,
            "samples": 1920,
            "rate": 48000,
            "sourceFrames": 3840,
            "tapFrames": 1920,
            "packets": [944, 960],
            "drain": 16,
            "doneDelayMs": 20,
        }
        self.pcm = np.arange(1920, dtype="<i2")
        self.trial = dict(
            **self.row,
            captureRate=48000,
            dspEndMs=80,
            boundary="Done",
            wireFrames=1920,
            microphonePackets=3,
            latestTapMs=80,
            endpointMs=20.3,
            microphoneSha=hashlib.sha256(self.pcm).hexdigest(),
            clipSha=hashlib.sha256(returned(self.pcm, False)).hexdigest(),
            validEndpoint=True,
            timed=True,
            recognized="read",
            reply="No new messages.",
            intent="read",
            expected="read",
            intentMatch=True,
            replyFrames=6000,
            replyPackets=7,
            wordFrames=[2, 4887],
            burst={
                "firstMs": 44,
                "throughWordMs": 244,
                "firstBlock": 0,
                "throughBlock": 20,
            },
            paced={
                "firstMs": 244,
                "throughWordMs": 444,
                "firstBlock": 20,
                "throughBlock": 40,
            },
        )

    def test_press_bytes_and_packet_boundaries(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            index = folder / "48000-done-20.jsonl"
            audio = index.with_suffix(".pcm")
            self.pcm.tofile(audio)

            def capture(**change):
                index.write_text(json.dumps(self.info | change))
                return list(apple_wire(folder, 48000, [self.row], 20))

            [(wire, drain)] = capture()
            np.testing.assert_array_equal(wire, self.pcm)
            self.assertEqual(drain, 16)
            for bad in (
                {"offset": 1},
                {"packets": [1904]},
                {"packets": [-1, 1905]},
                {"packets": [944.5, 959.5]},
                {"drain": 15},
                {"doneDelayMs": 21},
                {"sourceFrames": 5760},
                {"tapFrames": 960},
            ):
                with self.subTest(bad=bad), self.assertRaises(ValueError):
                    capture(**bad)
            with audio.open("ab") as f:
                f.write(bytes(2))
            with self.assertRaisesRegex(ValueError, "extra wire data"):
                capture()

    def test_automatic_reply_language_and_mixed_command_limits(self):
        def check(row, reply):
            verify_input(
                row,
                None,
                reply,
                self.info,
                self.pcm,
                [(40, 1), (80, -1)],
                multilingual=True,
            )

        norwegian = dict(self.row, phrase=0, language="nb")
        reply = dict(
            self.trial,
            phrase=0,
            language="nb",
            decodedLanguage="no",
            recognized="les",
            reply="Ingen nye meldinger.",
            boundary="automatic",
        )
        check(norwegian, reply)
        with self.assertRaisesRegex(ValueError, "command score"):
            check(norwegian, dict(reply, decodedLanguage="en"))

        mixed = dict(self.row, phrase=8, language="mix")
        heard = dict(reply, phrase=8, language="mix", expected=None, intentMatch=False)
        check(mixed, heard)
        with self.assertRaisesRegex(ValueError, "command score"):
            check(mixed, dict(heard, expected="read", intentMatch=True))

    def test_measured_reply_requires_the_original_input_and_clock(self):
        def check(**change):
            verify(self.row, 20, self.trial | change, self.info, self.pcm, [(40, 1)])

        check()
        for bad in (
            {"microphoneSha": "bad"},
            {"clipSha": "bad"},
            {"phrase": 4},
            {"endpointMs": 0},
            {"endpointMs": float("inf")},
            {"dspEndMs": 60},
            {"microphonePackets": 2},
            {"wireFrames": 1904},
            {"boundary": "automatic"},
            {"validEndpoint": False},
            {"recognized": "rain"},
            {"expected": "weather"},
            {"intentMatch": False},
            {"wordFrames": [0, 6000]},
            {"replyPackets": 1},
            {"paced": self.trial["paced"] | {"throughBlock": 39}},
            {"burst": self.trial["burst"] | {"throughWordMs": float("inf")}},
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                check(**bad)


if __name__ == "__main__":
    unittest.main()
