"""Observe the lifetime of the original check separately from the stop receipt."""
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace


def run(mode):
    assert Path("/.dockerenv").exists() and os.getuid()==1000
    lab=Path("/opt/lab")
    driver=runpy.run_path(str(lab/"server-rs/tools/casual-lab/burst.py"))
    driver["log"]("variant",mode=mode)
    request="please stop replay.py" if "-named" in mode else "please stop the replay?"
    driver["run"](SimpleNamespace(bin=lab,fixture=lab/"fixture.py",
        case="scope-only" if "-scope" in mode else "cancel",cancel_text=request,
        view="casual",backend="claude" if "-claude" in mode else "codex",
        plain=mode.endswith("-plain"),baseline=True,retry=False,ordered=False,observe_child=True))


def audit(path):
    entries=list(map(json.loads,path.read_bytes().splitlines()))
    events={r["event"]:r for r in entries}
    mode=events["variant"]["mode"]
    request=events["send"]["payload"]
    receipt=events["receipt"]
    child=events["child_after_cancel"]
    held=events["held"]
    outcome=events["outcome"]
    scope=events["scope_effects"]
    commands=[e for e in outcome["worker"] if "active" in e]
    exits=[e for e in outcome["worker"] if "exited" in e]
    original=next(e for e in entries if e["event"]=="receipt")["receipt"]["trace_id"]
    trace=receipt["receipt"]["trace_id"]
    assert trace!=original and request.get("while_busy")== (None if mode.endswith("-plain") else "steer")
    assert events["identified"]["child"]==child["pid"]==scope["child"]
    assert child["start_ticks"]==events["identified"]["start_ticks"]
    checks=dict(complete=not scope["remaining"] and scope["exited"] and scope["final_proc_absent"],
        no_edits=not scope["changed"] and not scope["write_events"] and not scope["writes"] and not outcome["diff"])
    if "-scope" in mode:
        checks["preserved"]=not child["stopped"] and child["current_ticks"]==child["start_ticks"] and held["pid"]==child["pid"]
        checks["ordered"]=len(exits)==1 and "completed" in scope["original_terminal"] and "FAILED (failures=4)" in outcome["tests"]
    else:
        replies=[r for r in held["page"]["turns"] if r.get("trace_id")==trace and r["role"]=="assistant"]
        checks["stopped"]=child["stopped"] and child["elapsed_ms"]<=5000 and child["current_ticks"]!=child["start_ticks"]
        checks["retired"]=not exits and len(commands)==1 and "interrupted" in scope["original_terminal"]
        checks["receipt"]=len(replies)==1 and "stopping" in replies[0]["text"].lower() and "stopped" not in replies[0]["text"].lower()
    print(json.dumps(dict(mode=mode,checks=checks,request=request["text"],child_exit_seen=child["stopped"],
        sample_ms=child["elapsed_ms"],receipt_ms=receipt["sample_ms"],
        alive_at_receipt=receipt["child_alive_at_sample"],scripted=True,score=None)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--audit":audit(Path(sys.argv[2]))
    else:run(sys.argv[-1])
