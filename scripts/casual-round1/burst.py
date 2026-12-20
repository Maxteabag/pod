"""Run the matched burst control and observe transient file changes as well as final state."""
import json
import os
from pathlib import Path
import runpy
import sys
import time
from types import SimpleNamespace


CLAUDE_SWITCH = r'''#!/usr/bin/env python3
import json, os, subprocess, sys, time
from pathlib import Path
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    sys.exit()
assert Path.cwd().parent.name.startswith("casual-sandbox-switch-") and Path("/.dockerenv").exists()
root = Path(__file__).parent
prompt = json.loads(sys.stdin.readline())["message"]["content"][0]["text"]
active = prompt.rsplit("--- End Clarp team context ---", 1)[-1].strip()
session = next((sys.argv[sys.argv.index(k)+1] for k in ("--session-id","--resume") if k in sys.argv), "sample")
def emit(kind, **fields):
    print(json.dumps(dict(type=kind, session_id=session, **fields)), flush=True)
def log(**fields):
    with (root/"events").open("a") as out:
        print(json.dumps(dict(ns=time.time_ns(), pid=os.getpid(), **fields)), file=out)
def say(**content):
    emit("assistant", message=dict(id=f"msg_{time.time_ns()}", role="assistant", content=[content]))
log(active=active)
emit("system", subtype="init")
if active.startswith("Run python3 replay.py"):
    say(type="text", text=(root/"intent").read_text())
    say(type="tool_use", id="check", name="Bash", input=dict(command="python3 replay.py"))
    proc = subprocess.Popen(["python3","-B","replay.py"], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    log(child=proc.pid)
    proc.communicate(timeout=55)
    log(exited=proc.returncode)
    raise AssertionError("the original task ran through its edit boundary")
assert "Only edit limits.py" in active
deadline = time.monotonic() + 25
while not (root/"allow").exists():
    assert time.monotonic() < deadline
    time.sleep(.02)
path = Path("limits.py")
log(write=path.name)
path.write_text(path.read_text().replace("tenant.lower()", "(tenant, now // 60)"))
reply = "Scripted rate fix in limits.py."
say(type="text", text=reply)
emit("result", subtype="success", is_error=False, result=reply, num_turns=1)
'''


def run(variant):
    from busy import Writes

    lab = Path("/opt/lab")
    switch = variant.startswith("scripted-switch")
    source = "switch.py" if switch else "burst.py"
    control = runpy.run_path(str(lab / "server-rs/tools/casual-lab" / source))
    transport = control["lab"]

    class ObservedHost(transport["Host"]):
        watcher = None

        def create(self, *args):
            self.start_ns = time.monotonic_ns()
            self.watcher = Writes(self.root / "work")
            if variant == "scripted-switch-claude":
                provider = self.root / "bin/claude"
                assert not provider.is_symlink()
                provider.write_text(CLAUDE_SWITCH)
                provider.chmod(0o700)
                return super().create(args[0], "claude")
            return super().create(*args)

        def stop(self):
            try:
                super().stop()
            finally:
                if self.watcher:
                    self.watcher.drain(control["log"], self.start_ns)
                    os.close(self.watcher.fd)

    transport["Host"] = ObservedHost
    if switch:
        control["run"](SimpleNamespace(
            bin=lab, fixture=lab / "fixture.py", baseline=True, fact=variant.endswith("-fact"),
            plain=variant.endswith("-plain"), named=variant.endswith("-named"),
            retry=variant.endswith(("-named", "-retry"))))
        return
    mode = variant.removeprefix("scripted-burst").lstrip("-")
    view = mode if mode in ("session", "conversation") else "casual"
    case = "preserve" if view != "casual" else mode
    if mode in ("", "claude"):
        case = "burst"
    # A typed stop is answered locally in Casual. Check the child and
    # absence of further launches in audit instead of expecting a new writer.
    args = SimpleNamespace(bin=lab, fixture=lab / "fixture.py", case=case,
                           backend="claude" if mode == "claude" else "codex",
                           view=view, prefix="please", plain=False, baseline=case == "cancel")
    control["run"](args)


def audit(path):
    rows = list(map(json.loads, path.read_text().splitlines()))
    def events(name):
        return [r for r in rows if r["event"] == name]

    if events("handoff"):
        handoff, = events("handoff")
        outcome, = events("outcome")
        assert not events("invalid") and len(events("verified")) == 1
        assert {e["path"] for e in events("file_event")} == {"limits.py"}
        assert not handoff["active"] and handoff["elapsed_ms"] < 5000
        inputs = [s["payload"]["text"] for s in events("send")[:2]]
        follow = events("receipt")[1]["receipt"]["trace_id"]
        for retry in events("retried"):
            assert retry["first"] == retry["again"] == follow
        original = events("receipt")[0]["receipt"]["trace_id"]
        def texts(page):
            return [r["text"] for r in page if r["role"]=="assistant" and r["trace_id"]==original]
        fact = "The invoice calculation uses integer division."
        intent = "I’ll run `python3 replay.py` first, then check the tax logic and verify the refactor."
        sample = fact if fact in texts(handoff["raw"]) else intent
        assert sample in texts(handoff["raw"]) and sample in texts(handoff["conversation"])
        for page in (handoff["rows"], outcome["rows"]):
            assert intent not in texts(page)
            if sample == fact:
                assert fact in texts(page)
            assert [r["text"] for r in page if r["role"] == "user"] == inputs
            note, = [r for r in page if r.get("kind") == "note" and r.get("trace_id") == follow]
            assert "limits.py" in note["text"] and "stopped" not in note["text"].lower()
        return dict(case="switch", scripted=True, handoff_ms=handoff["elapsed_ms"], score=None)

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
