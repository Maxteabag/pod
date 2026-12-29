"""Deterministic deadline regressions, plus a short interruptible I/O check."""
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import compare as c


class Clock:
    def __init__(self):
        self.now = 100.0

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds


class Handoff(unittest.TestCase):
    def test_wait_then_late_receipt_preserves_previous_draft_and_revision(self):
        clock = Clock()
        broker = SimpleNamespace(abort=Mock())
        calls = iter(["one", "two", "WAIT", '{"calls":[["read","a"],["read","b"]]}'])

        def ask(_):
            return [(clock.now, next(calls))], {}

        def read(_, arg):
            clock.sleep(0.2 if arg == "a" else 1.1)
            return arg

        with patch.object(c, "time", clock), patch.object(c, "read", read):
            log, eos, brief = c.prepare(broker, ask, "case", list("abcde"), 5)
        self.assertEqual(brief["draft"], "two")
        self.assertEqual(brief["revision"], 2)
        self.assertEqual([r["result"] for r in brief["receipts"]], ["a"])
        self.assertEqual(sum(x["event"] == "tool_finish" for x in log), 2)
        self.assertEqual(eos, 105)

    def test_interrupted_pass_is_reaped_before_dispatch(self):
        broker = SimpleNamespace(abort=Mock())
        replies = iter(["saved", None])

        def ask(_):
            text = next(replies)
            if text is None:
                c.time.sleep(2)
                self.fail("overrunning request did not stop")
            return [(c.time.monotonic(), text)], {}

        log, _, brief = c.prepare(broker, ask, "case", list("abc"), 0.24)
        self.assertEqual((brief["draft"], brief["revision"]), ("saved", 1))
        broker.abort.assert_called_once()
        self.assertIn("pass_interrupted", [e["event"] for e in log])

    def test_gate_and_explicit_handoff(self):
        brief = dict(draft="obsolete", revision=4, receipts=[{"result": "proof"}])
        for arm, latency, expected in (
            ("direct", 0.1, 1.6), ("opus_direct", 2.5, 2.5),
            ("neon_direct", 1.1, 1.6), ("opus_notes", 0.1, 1.7),
        ):
            with self.subTest(arm=arm):
                clock = Clock()
                seen = []

                def ask(prompt):
                    seen.append((clock.now, prompt))
                    clock.sleep(latency)
                    return [(clock.now, "corrected")], {}

                with patch.object(c, "time", clock):
                    t = c.answer(None, ask, arm, "final words", brief, ([], clock.now))
                direct = arm != "opus_notes"
                self.assertEqual(seen[0][0], 100 if direct else 101.6)
                self.assertIn(c.json.dumps(brief), seen[0][1])
                self.assertIn("final words", seen[0][1])
                self.assertEqual(t["validation_s"], latency if direct else None)
                self.assertEqual(t["text_s"], expected)
                self.assertAlmostEqual(clock.now, 100 + expected)
                self.assertEqual(t["answer"], "corrected")
                self.assertFalse(t["draft_kept"])

    def test_no_usable_draft(self):
        with patch.object(c, "time", Clock()):
            _, _, brief = c.prepare(SimpleNamespace(abort=Mock()), lambda _: ([(101, "WAIT")], {}),
                                    "case", ["hello", "world"], 2)
        self.assertEqual(brief, dict(draft="", revision=None, receipts=[]))


if __name__ == "__main__":
    unittest.main()
