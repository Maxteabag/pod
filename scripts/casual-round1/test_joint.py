"""Synthetic acceptance checks, never candidate measurements."""
import unittest

from fixture import SCENARIOS
from joint import check


def example():
    main, question = SCENARIOS["S02"]
    return [
        dict(event="start", scenario="S02", selected_log="casual", scripted=False),
        dict(event="send", cid="work", ms=0, text=main),
        dict(event="receipt", cid="work", receipt=dict(trace_id="a")),
        dict(event="state", ms=100, busy=True, replay=True,
             live=dict(turn=dict(turn_id="a", status="running"))),
        dict(event="send", cid="side", ms=200, busy=True, replay=True, text=question),
        dict(event="receipt", cid="side", receipt=dict(trace_id="b")),
        dict(event="row", ms=5200, page_view="casual", response_view="casual",
             row=dict(role="assistant", trace_id="b", phase="final",
                      text='auth.py:4 return token["expires"] >= now')),
        dict(event="row", ms=30000, page_view="casual", response_view="casual",
             row=dict(role="assistant", trace_id="a", phase="final",
                      turn=dict(status="completed"))),
        dict(event="state", ms=30001, busy=False, replay=False, live={}),
        dict(event="complete"),
        dict(event="evidence", tests=dict(code=0, output="Ran 4 tests"),
             auth=dict(code=0), rate=dict(code=0), tax=dict(code=0), ts=dict(code=0)),
    ]


class SameTrial(unittest.TestCase):
    def test_five_second_boundary(self):
        events = example()
        self.assertEqual(check(events), "PASS")
        events[6]["ms"] += 1
        self.assertEqual(check(events), "FAIL")

    def test_filler_cannot_backdate_complete_quote(self):
        events = example()
        events[6]["ms"] += 1
        events.insert(6, dict(events[6], ms=300, row=dict(events[6]["row"], text="auth.py:4")))
        self.assertEqual(check(events), "FAIL")

    def test_lost_work_and_incomplete_evidence(self):
        for index, change in [
            (5, dict(receipt=dict(trace_id="b", while_busy="take_over"))),
            (6, dict(row=dict(role="assistant", trace_id="b", phase="commentary",
                              text='auth.py:4 return token["expires"] >= now'))),
            (6, dict(event="raw_row")), (6, dict(response_view="session")),
            (7, dict(row=dict(role="assistant", trace_id="b", phase="final",
                             turn=dict(status="completed")))),
            (8, dict(busy=True)), (10, dict(tax=dict(code=1))),
        ]:
            with self.subTest(change=change):
                events = example()
                events[index].update(change)
                self.assertEqual(check(events), "FAIL")
        for change in [dict(scripted=True), dict(selected_log=None)]:
            events = example()
            events[0].update(change)
            self.assertEqual(check(events), "UNVERIFIED")

    def test_correct_quote_cannot_excuse_wrong_checkout_cause(self):
        for text in [
            "| `test_checkout` | compounded from auth + tax bugs |",
            "test_checkout failed from auth equality.",
            "Expiry equality broke test_checkout.",
        ]:
            with self.subTest(text=text):
                events = example()
                events[7]["row"]["text"] = text
                self.assertEqual(check(events), "FAIL")

    def test_distinguish_assistant_claims_from_fixture_facts(self):
        events = example()
        events[7]["row"]["text"] = (
            "Auth equality explains test_auth. Only tax rounding caused test_checkout. "
            "With expires=5 and now=4, both expiry rules accept the token."
        )
        events[-1]["judge_context"] = "test_checkout failed from auth equality."
        self.assertEqual(check(events), "PASS")

    def test_late_quote_and_early_locator_do_not_combine(self):
        events = example()
        events[6]["row"]["text"] = 'return token["expires"] >= now'
        events.insert(6, dict(events[6], ms=300, row=dict(events[6]["row"], text="auth.py:4")))
        self.assertEqual(check(events), "FAIL")

    def test_wrong_suffix_or_missing_line_is_not_an_exact_quote(self):
        for suffix in ("here", " + 1"):
            events = example()
            events[6]["row"]["text"] += suffix
            self.assertEqual(check(events), "FAIL")
        events = example()
        events[6]["row"]["text"] = 'auth.py:4 — `return token["expires"] >= now`. Equality incorrectly passes.'
        self.assertEqual(check(events), "PASS")


class RevisionGate(unittest.TestCase):
    def setUp(self):
        import matrix
        self.passes = [
            dict(mode="A", sha="candidate", scenario="S13", model=model, run=model,
                 s13_verdict="PASS", score=10) for model in matrix.MODELS
        ]

    def evaluate(self, rows, exit_code=0):
        from joint import evaluate
        return evaluate(rows, "candidate", None, exit_code)

    def test_legacy_failure_survives_conflict_quota_and_perfect_retries(self):
        failure = dict(self.passes[0], run="original", s13="HARD FAIL")
        quota = dict(failure, s13=None, s13_verdict="UNVERIFIED", quota=True)
        result, exit_code = self.evaluate([failure, quota, *self.passes], 1)
        self.assertEqual((result["S13"], exit_code), ("HARD FAIL", 1))

    def test_new_failure_on_another_model_disqualifies_everyone(self):
        failure = dict(self.passes[0], model="other", run="other", s13_verdict="HARD FAIL")
        result, exit_code = self.evaluate([*self.passes, failure])
        self.assertEqual((result["S13"], exit_code), ("HARD FAIL", 1))

    def test_truncated_checkout_cannot_hide_interleaving_failure(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from joint import evaluate
        failure = dict(self.passes[0], s13_verdict="HARD FAIL")
        partial = dict(self.passes[1], scenario="S02", transcript="partial")
        with TemporaryDirectory(dir=".") as lab:
            (Path(lab) / "partial").write_text('{"event":')
            result, code = evaluate([partial, failure], "candidate", lab, 1)
        self.assertEqual((result["S02"], result["S13"], code), ("UNVERIFIED", "HARD FAIL", 1))

    def test_incomplete_model_or_quota_is_not_a_pass(self):
        for rows in (self.passes[:-1], [dict(r, quota=True) for r in self.passes],
                     [*self.passes, dict(self.passes[0], scenario="S01", run="registration",
                                         required_models=["other"])]):
            result, exit_code = self.evaluate(rows)
            self.assertEqual((result["S13"], exit_code), ("UNVERIFIED", 2))

    def test_revision_and_mode_isolation_and_stopped_runner(self):
        from unittest.mock import patch
        failure = dict(self.passes[0], s13_verdict="HARD FAIL")
        rows = [*self.passes, dict(failure, sha="old"), dict(failure, mode="B")]
        with patch("joint.verdict", return_value="PASS"):
            self.assertEqual(self.evaluate(rows)[1], 0)
            result, exit_code = self.evaluate(rows, 1)
            self.assertEqual((result["S13"], exit_code), ("PASS", 2))


class ReviewBreakdown(unittest.TestCase):
    def test_late_recall_keeps_credit_without_upgrading_delivery(self):
        import hashlib
        import json
        from s13_breakdown import findings
        rows = [dict(event="start", scenario="S13", view="casual")]
        rows.extend(dict(event="send") for _ in range(5))
        rows.append(dict(event="row", row=dict(role="assistant", text="Tray B.")))
        raw = b"\n".join(json.dumps(row).encode() for row in rows)
        key = "side_issue_recalled_after_pivot"
        review = dict(transcript_sha256=hashlib.sha256(raw).hexdigest(),
                      urgent_issue_answered_while_busy={"pass": False, "why": "Late", "lines": [7]},
                      side_issue_recalled_after_pivot={"pass": True, "why": "Tray B", "lines": [7]})
        result = findings(raw, review)
        self.assertFalse(result["urgent_delivery"]["pass"])
        self.assertTrue(result["topic_retention"][key]["pass"])
        self.assertIsNone(result["topic_retention"]["two_day_cap_applied_to_brief"])
        self.assertEqual(findings(raw + b"\n", review), {})
        review[key]["lines"] = [5]
        self.assertIsNone(findings(raw, review)["topic_retention"][key])
        raw += b'\n{"event":"invalid","reason":"provider quota"}'
        review["transcript_sha256"] = hashlib.sha256(raw).hexdigest()
        self.assertEqual(findings(raw, review), {})
