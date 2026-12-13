"""Size boundaries for the local personal voice test peers."""

import io
import json
import unittest

from oracle_live_loopback import Socket


class Buffer(io.BytesIO):
    def settimeout(self, _seconds):
        pass

    def sendall(self, payload):
        self.write(payload)


class TranscriptFrames(unittest.TestCase):
    def test_short_and_extended_transcripts_remain_in_order(self):
        for client in (True, False):
            stream = Buffer()
            sender = Socket(stream, stream, client)
            receiver = Socket(stream, stream, not client)
            for size in (125, 126, 127, 128, 256):
                with self.subTest(client=client, size=size):
                    event = {"type": "session.input_transcript.delta", "delta": "å"}
                    event["delta"] += "a" * (size - len(json.dumps(event).encode()))
                    self.assertEqual(len(json.dumps(event).encode()), size)
                    stream.seek(0)
                    stream.truncate()
                    sender.send(event)
                    sender.send({"type": "oracle_v2.quiet"})
                    stream.seek(0)
                    self.assertEqual(receiver.read(), event)
                    self.assertEqual(receiver.read(), {"type": "oracle_v2.quiet"})
                    self.assertIsNone(receiver.read())


if __name__ == "__main__":
    unittest.main()
