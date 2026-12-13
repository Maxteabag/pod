"""Small counterexamples for the offline gain and reply measurements."""

import functools
import unittest

import numpy as np
from check_reply_pcm import digest, reconstruct
from gain import gain_db, same_trial, transform


class LevelHistory(unittest.TestCase):
    def test_changed_time_labels_cannot_be_scored_as_the_same_signal(self):
        item = dict(
            offset=0,
            sourceOffset=0,
            seed=7,
            phrase=2,
            language="nb",
            noise="road",
            snr=10,
            speech=True,
            samples=32000,
            start=16000,
            end=24000,
        )
        same_trial(item, item)
        for k in ("start", "end"):
            with self.subTest(k=k), self.assertRaisesRegex(ValueError, "speech window"):
                same_trial(item | {k: item[k] + 320}, item)

    def test_a_louder_packet_cannot_change_its_own_gain(self):
        signal = np.zeros(4 * 320, dtype="<f4")
        earlier = gain_db(signal, "independent")
        signal[640:] = 1
        later = gain_db(signal, "independent")
        np.testing.assert_array_equal(later[:3], earlier[:3])
        self.assertLess(later[3], earlier[3])
        self.assertEqual(later[0], 0)

    def test_ramp_endpoints_and_hard_clipping(self):
        signal = np.full(60 * 320, 0.75, dtype="<f4")
        gain = gain_db(signal, "rise1000")
        np.testing.assert_array_equal(gain[[50, 53, 56]], [-18, -9, 0])
        actual, clipped = transform(signal, gain_db(signal, "plus6"))
        self.assertEqual(clipped, len(signal))
        np.testing.assert_array_equal(actual, np.ones_like(signal))
        np.testing.assert_array_equal(signal, np.full_like(signal, 0.75))


class Voice:
    rate = 24000

    @functools.lru_cache(maxsize=1)
    def speak(self, language, text, speed, pitch):
        self.words = [0, 60]
        # The first packet is silent. The second word has the highest peak.
        samples = np.zeros(2100, dtype="<i2")
        samples[970:990] = 500
        samples[1000] = 200
        samples[1500] = -32768
        self.parts = [samples]


class ReplySamples(unittest.TestCase):
    def setUp(self):
        self.voice = Voice()
        self.voice.speak("en", "first second", 165, 48)
        wave = self.voice.parts[0]
        self.row = dict(
            reply="first second",
            providerSha=digest(wave),
            replySha=digest(wave[960:]),
            replyFrames=len(wave) - 960,
            providerFrames=len(wave),
            providerWordFrames=[970, 989],
            silentFrames=960,
            wordMarkersMs=[0, 60],
            wordFrames=[10, 29],
        )

    def test_word_bounds_exclude_the_silent_packet_and_low_energy(self):
        heard, threshold = reconstruct(self.voice, self.row)
        self.assertEqual(len(heard), 1140)
        self.assertEqual(threshold, 393)
        self.assertEqual(heard[10], 500)

    def test_rejects_a_moved_word_or_a_different_waveform(self):
        for key, bad in (
            ("silentFrames", 0),
            ("providerSha", self.row["replySha"]),
            ("replySha", self.row["providerSha"]),
            ("replyFrames", self.row["providerFrames"]),
            ("wordFrames", [10, 40]),
            ("wordMarkersMs", [0, 61]),
        ):
            with self.subTest(key=key), self.assertRaises(ValueError):
                reconstruct(self.voice, {**self.row, key: bad})
