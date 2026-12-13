"""Offline marker and packet checks for the paired speech experiment."""

import copy
import unittest

from socket_metrics import check_clock


class RenderLedger(unittest.TestCase):
    def setUp(self):
        # The first six 40 ms packets fill the ring. Playback begins at
        # 210 ms and the last word sample here is in its fifth render block.
        self.row = {
            "replyFrames": 6720,
            "replyPackets": 7,
            "replySha": "a" * 64,
            "providerSha": "a" * 64,
            "providerFrames": 6720,
            "wordFrames": [14, 1100],
            "providerWordFrames": [14, 1100],
            "packetNs": [
                [tick * 40_000_000, tick * 40_000_000 + 2_000_000] for tick in range(7)
            ],
            "render": {
                "beganNs": 100_000,
                "firstPacketNs": 2_100_000,
                "completedNs": 244_100_000,
                "firstNs": 210_000_000,
                "throughNs": 250_000_000,
                "firstBlock": 19,
                "throughBlock": 23,
                "first": 14,
                "last": 1100,
                "framesPlayed": 6720,
                "packets": 7,
                "maxLagNs": 10_000_000,
                "lateQuanta": 1,
            },
            "periodMs": 40,
            "endpointMs": 410,
            "originMs": 441,
            "firstMs": 651,
            "throughWordMs": 691,
            "firstDeliveryMs": 443,
            "lastDeliveryMs": 683,
            "quietNs": 244_000_000,
            "returnedNs": 282_000_000,
        }

    def test_complete_word_needs_the_recorded_samples(self):
        check_clock(self.row)
        invalid = (
            {"originMs": 400},
            {"silentFrames": 1},
            {"providerFrames": 6719},
            {"providerWordFrames": [14, 1101]},
            {"providerSha": "b" * 64},
            {"quietNs": 241_000_000},
            {"throughWordMs": 680},
            {"lastDeliveryMs": 685},
            {"firstDeliveryMs": 442},
        )
        for update in invalid:
            with self.subTest(update=update), self.assertRaises(ValueError):
                check_clock(self.row | update)

    def test_silent_lead_does_not_advance_the_output_clock(self):
        row = copy.deepcopy(self.row)
        row.update(
            periodMs=0,
            silentFrames=960,
            providerWordFrames=[974, 2060],
            providerFrames=7680,
            providerSha="b" * 64,
        )
        check_clock(row)
        # With pacing the first transmitted packet occupies the first
        # 40 ms slot, even though the phone never hears those samples.
        with self.assertRaises(ValueError):
            check_clock(row | {"periodMs": 40})

    def test_packets_must_arrive_before_the_renderer_uses_them(self):
        row = copy.deepcopy(self.row)
        row["packetNs"][5][1] = 220_000_000
        with self.assertRaisesRegex(ValueError, "pre-roll"):
            check_clock(row)
        for update in (
            {"throughBlock": 24},
            {"first": 10},
            {"last": 1040},
            {"firstPacketNs": 1_900_000},
            {"completedNs": 243_999_000},
            {"framesPlayed": 6719},
            {"lateQuanta": 0},
        ):
            with self.subTest(update=update), self.assertRaises(ValueError):
                check_clock(self.row | {"render": self.row["render"] | update})


if __name__ == "__main__":
    unittest.main()
