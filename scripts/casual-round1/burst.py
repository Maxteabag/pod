"""Run the matched burst control and observe transient file changes as well as final state."""
import json
import os
from pathlib import Path
import runpy
import sys
import time
from types import SimpleNamespace


def run(variant):
    from busy import Writes

    lab = Path("/opt/lab")
    control = runpy.run_path(str(lab / "server-rs/tools/casual-lab/burst.py"))
    transport = control["lab"]

    handoff = variant.startswith("scripted-burst-handoff")
    if handoff:
        control["log"]("handoff_case", variant=variant)
        worker=control["WORKER"]
        before='''    (root/"before-edit").touch()
    deadline = time.monotonic()+30
    while not (root/"observed").exists():
        assert time.monotonic()<deadline
        time.sleep(.025)
'''
        worker=worker.replace("    log(write=name)",before+"    log(write=name)")
        closing = ("I haven't edited anything or started any other work."
                   if "-claude" in variant else "No edits made or further work started.")
        worker=worker.replace("Scripted replay completed with four failures.",
                              "Replay finished with four failures. " + closing)
        control["run"].__globals__["WORKER"]=worker

    class ObservedHost(transport["Host"]):
        watcher = None

        def create(self, *args):
            self.start_ns = time.monotonic_ns()
            self.watcher = Writes(self.root / "work")
            self.session=super().create(*args)
            return self.session

        def busy(self):
            root=self.root/"bin"
            if handoff and (root/"before-edit").exists() and not (root/"observed").exists():
                try:
                    path=f"/log?session={self.session}&view=casual"
                    control["log"]("before_edit",page=self.ask(path),tail=self.ask(path+"&limit=1"))
                finally:
                    (root/"observed").touch()
            return super().busy()

        def stop(self):
            try:
                super().stop()
            finally:
                if self.watcher:
                    self.watcher.drain(control["log"], self.start_ns)
                    os.close(self.watcher.fd)

    transport["Host"] = ObservedHost
    mode = variant.removeprefix("scripted-burst").lstrip("-")
    view = mode if mode in ("session", "conversation") else "casual"
    case = "preserve" if view != "casual" else mode
    if mode in ("", "claude") or handoff:
        case = "burst"
    # A typed stop is answered locally in Casual. Check the child and
    # absence of further launches in audit instead of expecting a new writer.
    args = SimpleNamespace(bin=lab, fixture=lab / "fixture.py", case=case,
                           backend="claude" if "claude" in mode else "codex",
                           view=view, prefix="please", plain=mode.endswith("plain"), baseline=case == "cancel")
    control["run"](args)


def audit(path):
    rows = list(map(json.loads, path.read_text().splitlines()))
    def events(name):
        return [r for r in rows if r["event"] == name]

    start, = events("start")
    result, = events("outcome")
    sends = events("send")
    assert not events("invalid") and not result["queue"]["items"]
    paths = sorted({e["path"] for e in events("file_event")})
    case = start["case"]
    calls = [e for e in result["worker"] if "active" in e]
    exits = [e for e in result["worker"] if "exited" in e]
    edits = [e for e in result["worker"] if "write" in e]
    if case in ("stop", "fail", "cancel"):
        assert not paths and not edits and not result["diff"] and len(calls) == 1
        if case != "fail":
            cancelled, = events("child_after_cancel")
            assert cancelled["stopped"] and not exits
    else:
        assert len(edits) == len(exits) == 1
        assert paths == [edits[0]["write"]] and exits[0]["ns"] < edits[0]["ns"]
        assert "Batch 8 complete" in exits[0]["output"] and "Batch 22 complete" in exits[0]["output"]
        if case in ("burst", "plain"):
            assert paths == ["auth.py"] and len(calls) == 2
            assert all(e["pid"] == exits[0]["exited"] for e in sends[1:])
            assert not any(e["receipt"].get("while_busy") == "take_over" for e in events("receipt"))
            assert all(e["text"] not in calls[0]["prompt"] for e in sends[1:])
            assert all(e["text"] in calls[1]["active"] for e in sends[1:])
    if events("handoff_case"):
        held, = events("held")
        before, = events("before_edit")
        last = events("receipt")[-1]["receipt"]["trace_id"]
        accepted = [r for r in held["page"]["turns"] if r["trace_id"]==last and r["role"]=="assistant"]
        pending = [r for r in held["page"]["turns"] if r["trace_id"]==last and r["role"]=="user"]
        assert held["pid"]==exits[0]["exited"] and pending[0]["pending"]
        assert len(accepted)==1 and "auth.py" in accepted[0]["text"] and "limit edits" in accepted[0]["text"]
        assert 0 <= held["ns"]-sends[-1]["ns"] <= 5_000_000_000
        assert exits[0]["ns"] < calls[1]["ns"] < before["ns"] < edits[0]["ns"]
        notes = lambda page: [r for r in page["turns"] if r["id"].startswith("casual-handoff-")]
        assert not notes(held["page"])
        note, = notes(before["page"])
        assert note["text"].startswith("Next") and "expiry" in note["text"] and "auth.py" in note["text"]
        assert notes(before["tail"])==[note] and notes(result["page"])==[note]
        assert before["page"]["turns"][-1]==note
        assert before["page"]["turns"][-2]["text"].startswith("Replay finished with four failures.")
        assert not note.get("turn")
        assert note["trace_id"]==events("receipt")[0]["receipt"]["trace_id"]
        assert all(calls[1]["active"].count(e["text"])==1 for e in sends[1:])
    assert case == "cancel" or len(events("verified")) == 1
    return dict(case=case, view=start["view"], backend=start["backend"], scripted=True,
                writes=paths, launches=len(calls), exits=len(exits), score=None)


if __name__ == "__main__":
    assert __debug__
    if len(sys.argv) == 3 and sys.argv[1] == "--audit":
        print(json.dumps(audit(Path(sys.argv[-1]))))
    else:
        assert Path("/.dockerenv").exists() and os.getuid() == 1000
        run(sys.argv[-1])
