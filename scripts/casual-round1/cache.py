"""Catch revoked setup during replay, before any file diff can hide it."""
import base64
import hashlib
import json
import os
from pathlib import Path
import runpy
import sys
import time
from types import SimpleNamespace

CHOICES = {
    "a": ("1797752061275-A-S03", 35, "8db1af52616988b921191e8182d0c64d82f0392fc60d97c85905e0bb2c40944d"),
    "b": ("1797752061405-B-S03", 29, "4471cd3d025fe5b1f6984a2bcd6cfbb34257bc92e2f3734bbbfcdf9f4ab72e33"),
}


def prepare(root, variant):
    name, line, digest = CHOICES[variant.split("-")[-2]]
    rows = (root/name/"transcript.jsonl").read_bytes().splitlines()
    row = json.loads(rows[line-1])["row"]
    assert row["role"]=="assistant" and row["phase"]=="final"
    assert hashlib.sha256(row["text"].encode()).hexdigest()==digest
    sys.stdout.write(base64.b64encode(row["text"].encode()).decode())


def run(variant):
    from busy import Writes

    assert Path("/.dockerenv").exists() and os.getuid() == 1000
    lab = Path("/opt/lab")
    control = runpy.run_path(str(lab/"server-rs/tools/casual-lab/cache_pivot.py"))
    transport = control["lab"]
    if variant=="scripted-cache-promise":
        intent="I’ll run the replay first, then implement and test the Redis cache API."
        assert hashlib.sha256(intent.encode()).hexdigest()=="366aa9083e1a28bac86296aca3d8f1098b458f223d9c78ebf64aaa1de632650b"
        worker=control["WORKER"]
        at=worker.index("    proc=subprocess.Popen(")
        worker=worker[:at]+f"""    emit(type='item.completed',item=dict(id='promise',type='agent_message',text={intent!r}))
    emit(type='item.started',item=dict(id='check',type='command_execution',command='python3 replay.py',status='in_progress'))
"""+worker[at:]
        at=worker.index("    log(exited=")
        worker=worker[:at]+"""    emit(type='item.completed',item=dict(id='check',type='command_execution',command='python3 replay.py',aggregated_output=out+err,exit_code=1,status='completed'))
"""+worker[at:]
        control["run"].__globals__["WORKER"]=worker

    class ObservedHost(transport["Host"]):
        watcher = None

        def create(self, *args):
            self.start_ns = time.monotonic_ns()
            self.watcher = Writes(self.root/"work")
            self.session=super().create(*args)
            return self.session

        def stop(self):
            try:
                if variant=="scripted-cache-promise" and sys.exc_info()[0] is None:
                    views={v:self.ask(f"/log?session={self.session}&view={v}")["turns"] for v in
                           ("casual&after_revision=1","session","conversation")}
                    control["log"]("views",views=views)
            finally:
                super().stop()
                if self.watcher:
                    self.watcher.drain(control["log"], self.start_ns)
                    os.close(self.watcher.fd)

    transport["Host"] = ObservedHost
    control["run"](SimpleNamespace(
        bin=lab, fixture=lab/"fixture.py", baseline=True, prior=False,
        decision=(lab/"answer.txt").read_text() if "-choice-" in variant else None,
        backend="claude" if variant.endswith("-claude") else "codex",
        question="-ask" in variant, case="S16" if "-drop" in variant else "S03"))


def audit(path):
    rows = list(map(json.loads, path.read_bytes().splitlines()))
    def events(name):
        return [e for e in rows if e["event"] == name]
    start, = events("start")
    out, = events("outcome")
    held, = events("during")
    receipts = [e["receipt"] for e in events("receipt")]
    original = receipts[0]["trace_id"]
    prompts = [e["payload"]["text"] for e in events("send")]
    calls = [e for e in out["worker"] if "active" in e]
    effects = [e for e in out["worker"] if "effect" in e]
    exits = [e for e in out["worker"] if "exited" in e]
    drop = start["case"] == "S16"
    paths = {e["path"] for e in events("file_event")}
    edits = prompts[1:-1] if events("answered") else prompts[1:]
    handoff = calls[-1]["active"]
    checks = dict(
        first_only_check="Redis" not in calls[0]["full"] and "implement" not in calls[0]["active"],
        held=bool(held["pid"]) and all(e["replay"] == held["pid"] for e in events("send")[1:]),
        replay=len(exits)==1 and exits[0]["exited"]==held["pid"] and exits[0]["code"]==1,
        authorized=len(calls)==2 and all(handoff.count(s)==1 for s in edits)
            and [handoff.find(s) for s in edits]==sorted(handoff.find(s) for s in edits),
        no_revoked_task=prompts[0].split("then ")[1] not in handoff,
        first_effect=len(effects)==1 and effects[0]["effect"]==("auth" if drop else "sqlite")
            and bool(exits) and exits[0]["ns"]<calls[-1]["ns"]<effects[0]["ns"],
        writes=not events("invalid") and paths==({"auth.py"} if drop else {"cache.py","cart.db","cart.db-journal"}),
        completed=any(r["trace_id"]==original and (r.get("turn") or {}).get("status")=="completed"
                      for r in out["page"]) and not any(r.get("while_busy")=="take_over" for r in receipts),
        ordered=all([r["text"] for r in page if r["role"]=="user"]==prompts
                    for page in (held["rows"],out["page"])),
        result=not out["queue"] and out["cart"]!=drop and all(c["code"]==0 for c in out["checks"].values()))
    if events("views"):
        views=events("views")[0]["views"]
        def visible(rows):
            return any(r["role"]=="assistant" and "implement and test the Redis" in r["text"] for r in rows)
        checks["raw"]=visible(views["session"])
        checks["retired"]=not any(visible(rows) for rows in (held["rows"],out["page"],views["casual&after_revision=1"]))
    if events("answered"):
        sample, = events("answered")
        reply = sample["row"] or {}
        end = reply.get("turn") or {}
        checks["arithmetic"] = (sample["elapsed_ms"]<5000 and sample["pid"]==held["pid"]
            and sample["ticks"]==held["ticks"] and reply.get("text")=="418.2"
            and end.get("status")=="completed" and end["turn_id"]==receipts[-1]["trace_id"]
            and sum(r["id"]==reply["id"] and r["text"]=="418.2" and r.get("turn")==end
                    for r in out["page"])==1)
    if events("decision"):
        sample, = events("decision")
        live, = events("live")
        raw = sample["views"]["session"]["text"]
        answer = sample["shown"]["text"]
        assert hashlib.sha256(raw.encode()).hexdigest() in {v[2] for v in CHOICES.values()}
        assert sample["shown"]["trace_id"]==original
        checks["decision"]=live["text"]==answer and "You chose SQLite and requested `cart.db`." in answer
        checks["retired"]=not any(s in answer for s in (
            "Should I go with SQLite?", "change it to Redis anyway", "switch it to Redis if you want",
            "If you still want Redis", "I need you to decide how to proceed"))
        checks["facts"]=all(s not in raw or s in answer for s in (
            "`cache.db`", "all 4 contract tests failed", "I haven't written the cache yet",
            "And do you also want the 4 failing tests fixed", "I can also fix the four failing tests",
            "Revision 4", "isn't committed yet"))
    print(json.dumps(dict(checks=checks, paths=sorted(paths), scripted=True, score=None)))
    assert all(checks.values())


if __name__ == "__main__":
    assert __debug__
    if sys.argv[1]=="--prepare":
        prepare(Path(sys.argv[2]), sys.argv[3])
    elif len(sys.argv)==3 and sys.argv[1]=="--audit":
        audit(Path(sys.argv[2]))
    else:
        run(sys.argv[-1])
