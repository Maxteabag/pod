"""Observe the lifetime of the original check separately from the stop receipt."""
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace


def wording(mode):
    variant = mode.removeprefix("scripted-stop-").split("-")[0]
    return {
        "named": "please stop replay.py",
        "question": "please stop the replay?",
        "please": "please stop the replay now",
        "actually": "actually stop the replay now",
        "scope": "actually leave tax alone",
    }[variant]


def run(mode):
    assert Path("/.dockerenv").exists() and os.getuid()==1000
    lab=Path("/opt/lab")
    driver=runpy.run_path(str(lab/"server-rs/tools/casual-lab/burst.py"))
    # Capture the policy from the actual request, independently of
    # the test name and any policy the Host later applies.
    record=driver["log"]
    def log(event, **fields):
        if event=="send":
            payload=fields["payload"]
            fields["requested_policy"]=payload.get("while_busy","plain")
        record(event,**fields)
    driver["run"].__globals__["log"]=log
    record("variant",mode=mode)
    request=wording(mode)
    driver["run"](SimpleNamespace(bin=lab,fixture=lab/"fixture.py",
        case="scope-only" if "-scope" in mode else "cancel",cancel_text=request,
        view="casual",backend="claude" if "-claude" in mode else "codex",
        plain=mode.endswith("-plain"),baseline=True,retry=False,ordered=False,observe_child=True))


def audit(path):
    entries=list(map(json.loads,path.read_bytes().splitlines()))
    events={r["event"]:r for r in entries}
    mode=events["variant"]["mode"]
    sends=[e for e in entries if e["event"]=="send"]
    assert len(sends)==2
    policies=[]
    for e in sends:
        payload=e["payload"]
        assert payload["text"]==e["text"]
        policy=payload.get("while_busy","plain")
        assert (policy=="plain")==("while_busy" not in payload)
        assert policy in ("plain","steer")
        # Older captures include only the payload.
        assert e.get("requested_policy",policy)==policy
        policies.append(policy)
    request=sends[-1]["payload"]
    receipt=events["receipt"]
    child=events["child_after_cancel"]
    held=events["held"]
    outcome=events["outcome"]
    scope=events["scope_effects"]
    commands=[e for e in outcome["worker"] if "active" in e]
    exits=[e for e in outcome["worker"] if "exited" in e]
    original=next(e for e in entries if e["event"]=="receipt")["receipt"]["trace_id"]
    trace=receipt["receipt"]["trace_id"]
    assert trace != original and request["text"] == wording(mode)
    if mode.endswith("-plain"):
        assert "while_busy" not in request
    else:
        assert request["while_busy"] == "steer"
    assert policies[0]==policies[1]
    assert events["send"]["pid"] == child["pid"]
    assert not outcome["queue"]["items"]
    assert events["identified"]["child"]==child["pid"]==scope["child"]
    assert child["start_ticks"]==events["identified"]["start_ticks"]
    checks=dict(complete=not scope["remaining"] and scope["exited"] and scope["final_proc_absent"],
        no_edits=not scope["changed"] and not scope["write_events"] and not scope["writes"] and not outcome["diff"])
    if "-scope" in mode:
        checks["preserved"]=not child["stopped"] and child["current_ticks"]==child["start_ticks"] and held["pid"]==child["pid"]
        checks["ordered"]=(len(exits)==1 and exits[0]["exited"]==child["pid"] and exits[0]["code"]==1
                           and "Batch 22 complete" in exits[0]["output"] and len(commands)==2
                           and exits[0]["ns"] < commands[1]["ns"]
                           and request["text"] in commands[1]["active"]
                           and scope["original_terminal"]==["completed"] and "FAILED (failures=4)" in outcome["tests"])
    else:
        replies=[r for r in held["page"]["turns"] if r.get("trace_id")==trace and r["role"]=="assistant"]
        checks["stopped"]=child["stopped"] and child["elapsed_ms"]<=5000 and child["current_ticks"]!=child["start_ticks"]
        checks["not_deferred"]=not receipt["receipt"]["queued"] and receipt["receipt"]["queue_depth"]==0
        checks["absent"]=child["proc_absent"] and child["absence_sample_ms"]<=5000
        checks["retired"]=not exits and len(commands)==1 and scope["original_terminal"]==["interrupted"]
        checks["receipt"]=len(replies)==1 and "stopping" in replies[0]["text"].lower() and "stopped" not in replies[0]["text"].lower()
    print(json.dumps(dict(mode=mode,checks=checks,request=request["text"],child_exit_seen=child["stopped"],
        requested_policies=policies,receipt_policy=receipt["receipt"].get("while_busy"),
        queued=receipt["receipt"]["queued"],original_terminal=scope["original_terminal"],
        pid=child["pid"],start_ticks=child["start_ticks"],pid_absent=child["proc_absent"],
        proc_sample_ms=child["absence_sample_ms"],sample_ms=child["elapsed_ms"],receipt_ms=receipt["sample_ms"],
        alive_at_receipt=receipt["child_alive_at_sample"],scripted=True,score=None)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--audit":audit(Path(sys.argv[2]))
    else:run(sys.argv[-1])
