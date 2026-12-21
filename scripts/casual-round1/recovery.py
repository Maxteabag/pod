"""Examine the actual prompt after a provider exits following an S13 checkout replay."""
import json
import os
from pathlib import Path
import re
import runpy
import sys
from types import SimpleNamespace


def run(mode):
    assert os.getuid() == 1000 and Path("/.dockerenv").exists()
    root = Path("/opt/lab")
    control = runpy.run_path(str(root / "server-rs/tools/casual-lab/interleaved.py"))
    transport = control["lab"]

    class ObservedHost(transport["Host"]):
        def create(self, *args):
            self.session = super().create(*args)
            return self.session

        def stop(self):
            try:
                if not hasattr(self, "session") or sys.exc_info()[0]:
                    return
                path = "/log?session=" + self.session + "&view="
                selected = self.ask(path+"casual")["turns"]
                marker, = [r for r in selected if r["id"]=="marker-u-probe-1"]
                following = selected[selected.index(marker)+1:]
                page = path + "casual&limit=1"
                if following:
                    page += "&before="+following[0]["id"]
                single, = self.ask(page)["turns"]
                def get(query):
                    row, = [r for r in self.ask(path+query)["turns"] if r["id"]==marker["id"]]
                    return row
                control["record"]("visibility", marker=marker, single=single,
                                  refreshed=get("casual&after_revision=1"),
                                  raw=get("session"), conversation=get("conversation"))
            finally:
                super().stop()

    transport["Host"] = ObservedHost
    # Keep the same recorder for the before and after trials. Audit both
    # saved prompts independently of the worker's scripted response.
    control["run"](SimpleNamespace(bin=root, fixture=root/"fixture.py", recovery=mode,
                                   alternate=False, feed=False, slow=False, baseline=True))


def audit(path):
    events = list(map(json.loads, path.read_text().splitlines()))

    def one(name):
        item, = [e for e in events if e["event"] == name]
        return item

    mode = one("start")["recovery"]
    outcome, = one("outcome")["rows"]
    check, continuation = one("inputs")["rows"]
    assert check["ns"] < outcome["ns"] < continuation["ns"]
    assert not check["reader"] and not continuation["reader"]
    sends = [e for e in events if e["event"] == "send"]
    assert len(sends) == 5 and all(e["replay_pid"] == outcome["pid"] for e in sends[1:])
    assert outcome["code"] == 1 and "FAILED (failures=4)" in outcome["stderr"]
    assert one("checkout")["dirty"] == "" and one("checkout")["initial"] == one("checkout")["head"]
    handoff = one("handoff")
    prompt = continuation["prompt"]
    assert prompt.count(sends[2]["text"]) == 1 and "Juniper" in prompt
    assert "Traceback" not in prompt and "AssertionError" not in prompt
    names = ["test_auth", "test_tax", "test_window", "test_checkout"]
    if mode == "reported":
        assert handoff["reported"] and not handoff["unknown"]
        assert "reuse this result" in prompt
        assert all(name in prompt and name in outcome["stderr"] for name in names)
    else:
        assert handoff["unknown"] and not handoff["reported"]
        assert not any(name in prompt for name in names)
        assert "existing output" in prompt
    views = one("visibility")
    receipt = next(e["receipt"] for e in events if e["event"]=="receipt" and e["index"]==1)
    visible = [r for e in events if e["event"] in ("sample","complete")
               for r in e["page"]["turns"] if r["id"]=="marker-u-probe-1"]
    assert visible
    marker = views["marker"]
    text = marker["text"]
    assert all(r["id"]==marker["id"] and r["trace_id"]==receipt["trace_id"]
               and r["turn"]["status"]=="failed" and r["text"]==text
               for r in visible+[marker,views["single"],views["refreshed"]])
    for row in (views["raw"], views["conversation"]):
        assert row["trace_id"] == receipt["trace_id"]
        assert row["text"] == "Turn failed.\n\nScripted provider stopped after the check"
    assert "replay.py" in text and "2 days" in text
    assert "didn't finish the Juniper checkout migration plan" in text.replace("’", "'")
    assert "…" not in text and "Traceback" not in text and "Run python3" not in text
    if mode == "reported":
        assert "finished" in text and "0 passed" in text and "4 failed" in text
        assert all(name in text for name in names) and "without rerunning" in text
    else:
        assert all(name not in text for name in names)
        assert "finished with" not in text and not re.search(r"\b\d+ (passed|failed)\b", text)
        assert "unverified" in text and "existing" in text
    return dict(scripted=True, mode=mode, replay_pid=outcome["pid"], visible=text,
                verified_result=handoff["reported"], score=None)


if __name__ == "__main__":
    assert __debug__
    if len(sys.argv) == 3 and sys.argv[1] == "--audit":
        print(json.dumps(audit(Path(sys.argv[-1]))))
    else:
        run(sys.argv[-1].removeprefix("scripted-recovery-"))
