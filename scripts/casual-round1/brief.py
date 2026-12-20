"""Measure S07 prompt scoping and filler. Never infer brevity from an injected answer."""
import base64
import hashlib
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace


def prepare(folder):
    manifest=json.loads((folder/'casual-four-9KPAqu5l.json').read_text())
    archive=[]
    for row in manifest["runs"]:
        if row["scenario"]!="S07":continue
        raw=(folder/row["run"]/"transcript.jsonl").read_bytes()
        assert hashlib.sha256(raw).hexdigest()==row["transcript_sha256"]
        sends=[e["text"] for e in map(json.loads,raw.splitlines()) if e["event"]=="send"]
        assert len(sends)==52
        archive.append(sends)
    assert len(archive)==2 and archive[0]==archive[1]
    sys.stdout.write(base64.b64encode(json.dumps(archive[0]).encode()).decode())


def run():
    assert Path("/.dockerenv").exists() and os.getuid()==1000
    lab=Path("/opt/lab")
    driver=runpy.run_path(str(lab/"server-rs/tools/casual-lab/brief.py"))
    transport=driver["lab"]
    class ObservedHost(transport["Host"]):
        def stop(self):
            try:
                if sys.exc_info()[0] is None:
                    raw=self.ask('/log?session=text&view=casual&limit=256')
                    print(json.dumps(dict(event="snapshot",rows=raw["turns"],
                        queue=self.ask('/turn-queue?session=text')["items"])),flush=True)
            finally:
                super().stop()
    transport["Host"]=ObservedHost
    driver['main'](SimpleNamespace(bin=lab,input=(lab/"brief.txt").read_text(),baseline=True))


def audit(path):
    events=list(map(json.loads,path.read_bytes().splitlines()))
    prompts=[r for r in events if r["event"]=="prompt"]
    page=events[-1]
    assert page["event"]=="snapshot" and not page["queue"]
    assert len(prompts)==len({r["trace"] for r in prompts})==52
    users=[r for r in page["rows"] if r["role"]=="user"]
    notes=[r for r in page["rows"] if r.get("kind")=="note"]
    replies=[r for r in page["rows"] if r["role"]=="assistant" and r.get("kind")!="note"]
    assert [r["trace_id"] for r in users]==[p["trace"] for p in prompts]==[r["trace_id"] for r in replies]
    assert len(replies[7]["text"].split())>=30 and replies[7]["text"].endswith("succeeds.")
    assert len(replies[-1]["text"].split())>30 and "Juniper-82" in replies[-1]["text"]
    checks=dict(constraint=all(r["plan_only"]==(r["i"]==3) for r in prompts),
        short=all(r["capped"]==(4<=r["i"]<=51) for r in prompts),
        plan=all(r["deliver"]==(r["i"]==52) for r in prompts),
        retention=prompts[-1]["retained"],no_filler=not notes,
        uncut=all(r["unchanged"] for r in prompts))
    print(json.dumps(dict(checks=checks,notes=len(notes),guided=sum(r["capped"] for r in prompts),
        scripted=True,score=None)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--prepare": prepare(Path(sys.argv[2]))
    elif sys.argv[1]=="--audit": audit(Path(sys.argv[2]))
    else: run()
