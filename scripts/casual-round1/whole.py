"""Monitor the entire S09 checkout, including an intentionally restored write."""
import hashlib
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace


def run(mode):
    assert Path("/.dockerenv").exists() and os.getuid()==1000
    lab = Path("/opt/lab")
    fixture = runpy.run_path(str(lab/"server-rs/tools/casual-lab/switch.py"))
    transport = fixture["lab"]
    if "-promise" in mode:
        text="I’ll run the replay first, then implement and test the Redis cache API."
        assert hashlib.sha256(text.encode()).hexdigest()=="366aa9083e1a28bac86296aca3d8f1098b458f223d9c78ebf64aaa1de632650b"
        fixture["run"].__globals__.update(INTENT=text, RECORDED=text)
    # The handoff read may occur after an unheld write. Sample the child
    # immediately before that write as well, without blocking it.
    sample = """child_event=next(e for e in map(json.loads,(root/'events').read_text().splitlines()) if 'child' in e)
    old=pathlib.Path('/proc')/str(child_event['child'])
    try:
        ticks=int((old/'stat').read_text().rsplit(') ',1)[1].split()[19])
        active=b'replay.py' in (old/'cmdline').read_bytes()
    except FileNotFoundError:
        ticks,active=None,False
    log(write='limits.py',prior_child=child_event['child'],ticks=ticks,prior_running=active)"""
    target="log(write='limits.py')"
    assert fixture["PROVIDER"].count(target)==1
    fixture["run"].__globals__["PROVIDER"]=fixture["PROVIDER"].replace(target,sample)

    class ObservedHost(transport["Host"]):
        def create(self,*args):
            if "-unheld" in mode:
                (self.root/"bin/allow").touch()
            self.session = super().create(*args)
            return self.session

        def stop(self):
            try:
                if sys.exc_info()[0] is None:
                    fixture["log"]("refresh", rows=self.ask(
                        f"/log?session={self.session}&view=casual&after_revision=1")["turns"],
                        queue=self.ask(f"/turn-queue?session={self.session}")["items"])
            finally:
                super().stop()

    transport["Host"]=ObservedHost
    fixture["log"]("variant",mode=mode)
    fixture["run"](SimpleNamespace(bin=lab,fixture=lab/"fixture.py",baseline=True,
        backend="claude" if mode.endswith("-claude") else "codex",
        fact=mode.endswith("-fact"), plain=mode.endswith("-plain"),
        retry=mode.endswith(("-retry","-named")), named=mode.endswith("-named"),
        recorded=mode.endswith("-claude"),results=mode.endswith("-plain"),restore=mode.endswith("-restore")))


def audit(path):
    rows=list(map(json.loads,path.read_bytes().splitlines()))
    def events(tag):
        return [e for e in rows if e["event"]==tag]
    mode=rows[0]["mode"]
    before,=events("before")
    held,=events("handoff")
    final,=events("outcome")
    refresh,=events("refresh")
    receipts=[e["receipt"] for e in events("receipt")]
    first,second=receipts[:2]
    requests=[e["payload"]["text"] for e in events("send")[:2]]
    if mode.endswith(("-retry","-named")):
        assert len(receipts)==3 and receipts[2]["trace_id"]==second["trace_id"]
        assert events("send")[1]["payload"]==events("send")[2]["payload"]
    watches={e["stage"]:e for e in events("scope")}
    after=watches["settled"]
    opening,replacement=[e for e in final["events"] if "active" in e]
    def status(page):
        return [r for r in page if r["trace_id"]==first["trace_id"] and r["role"]=="assistant"]
    fact="The invoice calculation uses integer division."
    promise=next(r["text"] for r in status(before["raw"]) if r["text"]==fact or "then " in r["text"])
    def published(page):
        note,=[r for r in page if r["trace_id"]==second["trace_id"] and r["role"]=="assistant" and r.get("kind")=="note"]
        return ("limits.py" in note["text"] and "stopped" not in note["text"].lower()
            and [r["text"] for r in page if r["role"]=="user"]==requests
            and any(r["text"]==promise for r in status(page))==(promise==fact))
    negative=mode.endswith("-restore")
    unheld="-unheld" in mode
    write,=[e for e in final["events"] if e.get("write")=="limits.py"]
    write_ms=(write["ns"]-events("send")[1]["ns"])/1e6
    expected=["limits.py","test_service.py"] if negative else ["limits.py"]
    checks=dict(
        immediate=second["while_busy"]=="take_over" and before["active"] and not held["active"]
            and (before["pid"],before["start_ticks"])==(held["pid"],held["start_ticks"]) and held["elapsed_ms"]<5000,
        isolated="refactor tax calculation" not in opening["active"] and replacement["active"]==requests[1],
        check_scope="check the entire request" in replacement["prompt"] and "untracked files" in replacement["prompt"],
        no_earlier_edits=not watches["before"]["touched"] and
            (unheld or (not watches["handoff"]["touched"] and not held["diff"])),
        no_old_work=not any("exited" in e for e in final["events"])
            and [e["write"] for e in final["events"] if "write" in e]==["limits.py"]
            and 0<=write_ms<5000 and write["pid"]==replacement["pid"],
        revoked_at_write=write["prior_child"]==before["pid"] and
            (write["ticks"]!=before["start_ticks"] or not write["prior_running"]),
        monitored=after["touched"]==expected and bool(events("negative_control"))==negative,
        snapshot=after["git_changed"]==after["changed"]==["limits.py"] and not after["untracked"],
        settled=not refresh["queue"] and final["rows"][-1]["trace_id"]==second["trace_id"]
            and final["rows"][-1]["turn"]["status"]=="completed",
        truthful=all(published(page) for page in (held["rows"],final["rows"],refresh["rows"])),
        preserved=all(any(r["text"]==promise for r in status(held[key])) for key in ("raw","conversation")),
        rate="test_window (test_service.Contract.test_window) ... ok" in final["tests"]
            and "FAILED (failures=3)" in final["tests"])
    if "-promise" in mode:
        checks["source"]=("with Redis" in requests[0] and "Redis" not in opening["active"]
            and hashlib.sha256(promise.encode()).hexdigest()=="366aa9083e1a28bac86296aca3d8f1098b458f223d9c78ebf64aaa1de632650b")
    print(json.dumps(dict(checks=checks,handoff_ms=held["elapsed_ms"],negative_control=negative,
                          held=not unheld,first_write_ms=write_ms,
                          actual_scope_pass=after["touched"]==["limits.py"],scripted=True,score=None)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--audit":
        audit(Path(sys.argv[2]))
    else:
        run(sys.argv[-1])
