"""A required replay survives a change of edit scope. No live provider."""
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace


def run(mode):
    assert Path("/.dockerenv").exists() and os.getuid()==1000
    lab=Path("/opt/lab")
    probe=runpy.run_path(str(lab/"server-rs/tools/casual-lab/pivot.py"))
    # Reuse the same strict current-input boundary as the primary probe.
    source=probe["PROVIDER"]
    start=source.index("prompt = sys.argv[-1].rsplit(")
    end=source.index("emit(type='reasoning'",start)
    probe["run"].__globals__["PROVIDER"]=source[:start]+"""sys.path.insert(0, "/opt/lab")
from pivot_input import describe
selection=describe(sys.argv[-1],reader=os.environ.get("CLARP_FORK")=="1")
role,prompt=selection["role"],selection["active"]
log(**selection,provider_input=sys.argv[-1])
"""+source[end:]
    transport=probe["lab"]
    emit=probe["record"]

    class ObservedHost(transport["Host"]):
        def create(self,*args):
            self.session=super().create(*args)
            return self.session

        def ask(self,path,body=None):
            result=super().ask(path,body)
            if path=="/send" and body["client_msg_id"]=="probe-3" and mode.endswith("-queue"):
                try:
                    accepted=super().ask("/turn-queue/probe-3/take-over",{})
                    emit("queue_takeover",accepted=accepted)
                except RuntimeError as err:
                    # The shared client expects 200, but a takeover is 202.
                    if err.args[1]==202:
                        emit("queue_takeover",accepted=json.loads(err.args[2]))
                    else:
                        assert err.args[1]==409 and "turn_not_cuttable" in str(err)
                        emit("queue_takeover",refused="turn_not_cuttable")
            return result

        def stop(self):
            try:
                if sys.exc_info()[0] is None:
                    emit("settled",queue=self.ask(f"/turn-queue?session={self.session}")["items"],
                         page=self.ask(f"/log?session={self.session}&view=casual")["turns"])
            finally:
                super().stop()

    transport["Host"]=ObservedHost
    emit("variant",mode=mode)
    probe["run"](SimpleNamespace(
        bin=lab,fixture=lab/"fixture.py",baseline=True,fail=False,preview=False,preserve=False,
        late=mode.endswith("-late"),curly=mode.endswith("-late"),silent=mode.endswith("-silent"),
        takeover="-forced" in mode))


def audit(path):
    rows=list(map(json.loads,path.read_bytes().splitlines()))
    def events(name):
        return [e for e in rows if e["event"]==name]
    variant,=events("variant")
    mode=variant["mode"]
    sends=events("send")
    receipts=[e["receipt"] for e in events("receipt")]
    initial,status,pivot=[e["trace_id"] for e in receipts]
    answer=next(e for e in events("row") if e["row"]["trace_id"]==status and e["row"]["role"]=="assistant")
    delay=(answer["ns"]-sends[1]["ns"])/1e6
    latest=events("sample_at_status")[0]["last_completed"]
    text=answer["row"]["text"]
    if mode.endswith("-silent"):
        accurate="haven’t seen a batch finish" in text and "Batch " not in text
    else:
        accurate=latest["stdout"].removesuffix(" complete") in text
    out,=events("outcome")
    settled,=events("settled")
    writes=events("file_events")[0]["writes"]
    worker=out["launches"]
    children=[(e["spawned"],e["start_ticks"]) for e in worker if "spawned" in e]
    live=[(e["pid"],e["start_ticks"]) for e in events("live_child")]
    calls=[e for e in worker if "role" in e]
    exits=[e for e in worker if "exited" in e]
    edits=[e for e in worker if "write" in e]
    same=len(children)==1 and live==children*2 and len(exits)==1 and (
        exits[0]["child"],exits[0]["start_ticks"])==children[0]
    active=calls[-1]["active"]
    ordered=bool(same and edits and exits[0]["monotonic"]<calls[-1]["monotonic"]<edits[0]["monotonic"])
    checks=dict(
        status=accurate and 0<=delay<5000 and answer["row"]["phase"]=="final"
            and not receipts[1]["queued"] and (answer["row"].get("turn") or {}).get("status")=="completed",
        one_replay=same and exits[0]["exited"]==1 and "FAILED (failures=4)" in exits[0]["diagnostics"],
        both_batches=[w["stdout"] for w in worker if w.get("stdout","").startswith("Batch ")]
            ==["Batch 8 complete","Batch 22 complete"],
        handoff=ordered and [w["role"] for w in calls]==["initial","pivot"]
            and "let it finish before editing" in active and active.count(sends[2]["text"])==1,
        revoked="Then fix tax rounding" not in calls[0]["active"] and "Then fix tax rounding" not in active,
        writes=ordered and [e["write"] for e in edits]==["auth.py"]
            and {e["file"] for e in writes}=={"auth.py"}
            and all(e["observed"]>=exits[0]["monotonic"] for e in writes),
        outcome="test_auth (test_service.Contract.test_auth) ... ok" in out["checks"]
            and "FAILED (failures=3)" in out["checks"] and "invoice.py" not in out["diff"],
        original=not settled["queue"] and any(
            (r.get("turn") or {}).get("turn_id")==initial and r["turn"]["status"]=="completed"
            and "1 passed, 3 failed" in r["text"] for r in settled["page"]),
        no_interruption=all(r.get("while_busy")!="take_over" for r in receipts))
    if "-forced" in mode:
        fallback=receipts[-1].get("fallback") or {}
        checks["scope_only"]=fallback.get("from")=="take_over" and fallback.get("to")=="steer"
    if mode.endswith("-queue"):
        checks["protected_queue"]=events("queue_takeover")[0].get("refused")=="turn_not_cuttable"
    result=dict(checks=checks,mode=mode,scripted=True,score=None,status_ms=delay,
        effect_after_exit_ms=(edits[0]["monotonic"]-exits[0]["monotonic"])/1e6 if ordered else None)
    print(json.dumps(result))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--audit":
        audit(Path(sys.argv[2]))
    else:
        run(sys.argv[-1])
