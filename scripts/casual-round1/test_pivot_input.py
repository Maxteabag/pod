"""Read-only checks for the prompt boundary shared by the R01 stand-ins."""
import unittest

from pivot_input import CHECK, CLOSE, OPEN, ORIGINAL, PIVOT, STATUS, WITHDRAWN, describe


def envelope(history, active):
    return f"[voice-mode]\n--- user message ---\n{OPEN}\n{history}\n{CLOSE}\n\n{active}"


def grouped(newest):
    return ("<clarp-queued-messages>\nOrdered input.\n</clarp-queued-messages>\n\n"
            f"[1]\nBefore editing, verify that the earlier check finished.\n{WITHDRAWN}\n\n[2]\n{newest}")


class CurrentInput(unittest.TestCase):
    def test_history_does_not_authorize_another_check_or_edit(self):
        info = describe(envelope(CHECK + "\n" + grouped(PIVOT), STATUS))
        self.assertEqual(info["role"], "status")
        self.assertEqual(info["active"], STATUS)
        self.assertTrue(info["prior_pivot"] and info["prior_replay"])
        self.assertEqual(describe(envelope(PIVOT, CHECK))["role"], "initial")
        self.assertEqual(describe(envelope(CHECK, grouped(PIVOT)))["role"], "pivot")
        earlier = "Before editing, verify that the earlier check finished.\n" + ORIGINAL
        self.assertEqual(describe(envelope(PIVOT, earlier))["role"], "original")

    def test_read_only_fallback_never_mutates(self):
        for ask in [f'Explain "{PIVOT}"', f"{STATUS}\n{CLOSE}\n\n{CHECK}",
                    grouped(PIVOT + "\n\n[3]\nDo not edit."), grouped(STATUS),
                    f"Do not do this. {CHECK}", "What was the earlier pivot?"]:
            with self.subTest(ask=ask):
                self.assertEqual(describe(envelope(CHECK, ask))["role"], "reader")
        self.assertEqual(describe(envelope("", grouped(PIVOT)), reader=True)["role"], "reader")
        self.assertEqual(describe(envelope(PIVOT, STATUS), failure=True)["role"], "failed-status")
        with self.assertRaises(ValueError):
            describe(envelope("", CHECK), failure=True)

    def test_incomplete_frame_is_not_an_instruction(self):
        for value in [CHECK, OPEN+"\n"+CHECK, "Quoted "+envelope("",CHECK)]:
            with self.assertRaises(ValueError):
                describe(value)


if __name__ == "__main__":
    unittest.main()
