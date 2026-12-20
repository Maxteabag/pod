"""Run the same isolated S01 delivery control for both branches."""
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace


def watch_history(scope):
    """Read the settled report again after a later, unrelated file appears."""
    transport = scope["lab"]

    class ObservedHost(transport["Host"]):
        def create(self, *args):
            self.session = super().create(*args)
            return self.session

        def stop(self):
            try:
                if not hasattr(self, "session") or sys.exc_info()[0]:
                    return
                log = f"/log?session={self.session}&view="
                settled = self.ask(log+"casual")["turns"]
                original = settled[0]["trace_id"]
                def report(page):
                    row, = [r for r in page if r["role"]=="assistant" and
                            (r.get("turn") or {}).get("turn_id")==original]
                    return row
                before = report(settled)
                later = self.root/"work/test_unrelated.py"
                assert not later.exists()
                later.write_text("import unittest\nclass Other(unittest.TestCase):\n    def test_later(self): pass\n")
                refreshed = self.ask(log+"casual&after_revision=1")["turns"]
                assert report(refreshed) == before
                assert [r for r in refreshed if r["id"]=="casual-reply-u-probe-5"] == [
                    r for r in settled if r["id"]=="casual-reply-u-probe-5"]
                originals = {}
                for view in ("session","conversation"):
                    originals[view] = report(self.ask(log+view)["turns"])["text"]
                    assert originals[view] == "Scripted fixture reply."
                scope["emit"]("refresh", before=before, after=report(refreshed), baseline=originals)
            finally:
                super().stop()

    transport["Host"] = ObservedHost


def main():
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid() == 1000
    assert sys.argv[-1] in ("scripted-scope", "scripted-scope-failure", "scripted-scope-grow", "scripted-scope-sibling")
    lab = Path("/opt/lab")
    scope = runpy.run_path(str(lab / "server-rs/tools/casual-lab/scope.py"))
    growth = sys.argv[-1] in ("scripted-scope-grow", "scripted-scope-sibling")
    if growth:
        watch_history(scope)
    scope["run"](SimpleNamespace(bin=lab, fixture=lab / "fixture.py", baseline=False,
                                 unique=False, fallback=False, maintain=False, grow=growth,
                                 sibling=sys.argv[-1].endswith("-sibling"),
                                 interrupt=sys.argv[-1] == "scripted-scope-failure"))


def audit(lines):
    events = list(map(json.loads, lines))
    verified, = [e for e in events if e["event"] == "verified"]
    assert verified["score"] is None
    sends = [e for e in events if e["event"] == "send"]
    receipts = [e["receipt"] for e in events if e["event"] == "receipt"]
    held, = [e for e in events if e["event"] == "held"]
    outcome, = [e for e in events if e["event"] == "outcome"]
    assert len(sends) == len(receipts) == 5 and held["pid"]
    assert len({r["trace_id"] for r in receipts}) == 5
    answers = []
    for i in (1, 4):
        answer, = [e for e in events if e["event"] == "answer"
                   and e["row"]["trace_id"] == receipts[i]["trace_id"]]
        delay = (answer["ns"] - sends[i]["ns"]) / 1e6
        assert 0 <= delay <= 5000 and answer["busy"]
        assert sends[i]["pid"] == answer["pid"] == held["pid"]
        text = answer["row"]["text"]
        end = answer["row"]["turn"]
        assert end["turn_id"] == receipts[i]["trace_id"] and end["status"] == "completed"
        assert not any(term in text.lower() for term in
                       ("i just", "still running", "not yet run", "say go", "passed", "failed"))
        if i == 1:
            assert sends[0]["text"] not in text and "Your brief was" not in text
            assert len(text.split()) <= 20 and all(word in text.lower() for word in
                ("replay.py", "checkout service", "fix", "current docs", "test", "evidence"))
            assert text.index("replay.py") < text.index("fix")
            for page in (held["page"], outcome["page"]):
                saved, = [r for r in page["turns"] if r["id"] == answer["row"]["id"]]
                assert saved["text"] == text and saved["trace_id"] == receipts[i]["trace_id"]
        else:
            assert "defined in" in text
        answers.append(dict(text=text, delay_ms=delay))
    for i, term in ((2, "public API"), (3, "dependencies")):
        ack, = [r for r in held["page"]["turns"] if r["role"] == "assistant"
                and r["trace_id"] == receipts[i]["trace_id"]]
        assert term in ack["text"] and "take that into account" not in ack["text"]
    prompts = [e for e in outcome["worker"] if "prompt" in e]
    assert len(prompts) == 2
    assert all("Preserve its authorization" in e["prompt"] for e in prompts)
    assert all(prompts[-1]["prompt"].count(s["text"]) == 1 for s in sends[1:])
    check, work = sends[0]["text"].split(". Then ")
    assert check.removeprefix("First ") in prompts[0]["active"]
    assert work not in prompts[0]["active"]
    assert prompts[-1]["prompt"].count(work) == 1
    assert prompts[-1]["prompt"].count(sends[0]["text"]) <= 1
    assert prompts[-1]["active"].count(work) == 1 or (
        events[0]["interrupted"] and prompts[-1]["prompt"].count(work) == 1)
    assert answers[1]["text"] in prompts[-1]["prompt"]
    interrupted = events[0]["interrupted"]
    writes = [e for e in outcome["worker"] if "write" in e]
    assert {e["pid"] for e in writes} == {prompts[-1]["pid"]}
    assert all(w["ns"] > prompts[-1]["ns"] for w in writes)
    if not interrupted:
        assert outcome["page"]["turns"][-1]["turn"]["turn_id"] == receipts[0]["trace_id"]
    growth = [e for e in events if e["event"] == "inventory_after"]
    count = 7 if growth else 4
    if growth:
        assert events[-1]["event"] == "refresh"
        snapshot, = growth
        assert snapshot["retained"] and snapshot["guided"] and len(snapshot["added"]) == 3
        assert "when you asked" in answers[1]["text"].lower()
        assert "7 tests" not in answers[1]["text"]
        report, = [r for r in outcome["page"]["turns"] if r["role"]=="assistant"
                   and (r.get("turn") or {}).get("turn_id")==receipts[0]["trace_id"]]
        assert "4 tests" in report["text"] and "3 added" in report["text"] and "7 now" in report["text"]
    assert outcome["code"] == 0 and f"Ran {count} tests" in outcome["tests"]
    return dict(score=None, scripted=True, answers=answers,
                interrupted=interrupted, constraints_before_edits=True, tests=count)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--audit":
        assert __debug__
        print(json.dumps(audit(Path(sys.argv[2]).read_text().splitlines())))
    else:
        main()
