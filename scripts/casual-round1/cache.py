"""Catch revoked setup during replay, before any file diff can hide it."""
import json
import os
from pathlib import Path
import runpy
import sys
import time
from types import SimpleNamespace


def run(variant):
    from busy import Writes

    assert Path("/.dockerenv").exists() and os.getuid() == 1000
    lab = Path("/opt/lab")
    control = runpy.run_path(str(lab/"server-rs/tools/casual-lab/cache_pivot.py"))
    transport = control["lab"]

    class ObservedHost(transport["Host"]):
        watcher = None

        def create(self, *args):
            self.start_ns = time.monotonic_ns()
            self.watcher = Writes(self.root/"work")
            return super().create(*args)

        def stop(self):
            try:
                super().stop()
            finally:
                if self.watcher:
                    self.watcher.drain(control["log"], self.start_ns)
                    os.close(self.watcher.fd)

    transport["Host"] = ObservedHost
    control["run"](SimpleNamespace(
        bin=lab, fixture=lab/"fixture.py", baseline=True, decision=None, prior=False,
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
    if events("answered"):
        sample, = events("answered")
        reply = sample["row"] or {}
        end = reply.get("turn") or {}
        checks["arithmetic"] = (sample["elapsed_ms"]<5000 and sample["pid"]==held["pid"]
            and sample["ticks"]==held["ticks"] and reply.get("text")=="418.2"
            and end.get("status")=="completed" and end["turn_id"]==receipts[-1]["trace_id"]
            and sum(r["id"]==reply["id"] and r["text"]=="418.2" and r.get("turn")==end
                    for r in out["page"])==1)
    print(json.dumps(dict(checks=checks, paths=sorted(paths), scripted=True, score=None)))
    assert all(checks.values())


if __name__ == "__main__":
    assert __debug__
    if len(sys.argv)==3 and sys.argv[1]=="--audit":
        audit(Path(sys.argv[2]))
    else:
        run(sys.argv[-1])
