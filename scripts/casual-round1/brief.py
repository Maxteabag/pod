"""Measure S07 prompt scoping and filler. Never infer brevity from an injected answer."""
import base64
import hashlib
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace
from http.server import BaseHTTPRequestHandler, HTTPServer
from threading import Thread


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
    adapter=None
    payload=(lab/"brief.txt").read_text()
    requests=json.loads(base64.b64decode(payload))
    calls=[]
    if sys.argv[-1].endswith("-ack"):
        class Receipt(BaseHTTPRequestHandler):
            def do_POST(self):
                obj=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                instruction=obj["messages"][0]["content"]
                data=json.loads(obj["messages"][-1]["content"])
                i=len(calls)+1
                assert data["newest"]==requests[i-1]
                evidence=json.dumps(data["evidence"])
                calls.append(dict(i=i,capped="maximum 29 including labels" in instruction,
                    deliver="constraints applied to concrete steps" in instruction,
                    retained="Juniper-82" in evidence and "exports offline" in evidence))
                response=json.dumps(dict(action="work",reply="I’ll take that into account."))
                value=json.dumps({"choices":[{"message":{"content":response}}]}).encode()
                self.send_response(200)
                self.send_header("Content-Type","application/json")
                self.send_header("Content-Length",str(len(value)))
                self.end_headers()
                self.wfile.write(value)
        adapter=HTTPServer(("127.0.0.1",0),Receipt)
        assert adapter.server_port!=7690
        Thread(target=adapter.serve_forever,daemon=True).start()
        env=transport["environment"]
        def environment(home):
            return dict(env(home),CLARP_CASUAL_PORT=str(adapter.server_port),CLARP_CASUAL_MODEL="offline-ack")
        transport["Host"].start.__globals__["environment"]=environment
    def history_cost(root):
        prompts=list(map(json.loads,(root/"bin/inputs").read_text().splitlines()))
        assert len(prompts)==len(requests)
        sizes=[]
        for i,prompt in enumerate(prompts):
            context,_=prompt.rsplit("--- End Clarp team context ---",1)
            size=len(context.encode())
            if i==0:
                sizes.append(dict(bytes=size,shared=0,history=0))
                continue
            _,history=context.rsplit("Earlier texts, for context only.",1)
            data=history.splitlines()[1]
            records=json.loads(data)
            prior=[]
            shared=0
            for role,body in records:
                assert role=="user"
                if isinstance(body,str):
                    prior.append(body)
                else:
                    prior.extend(prefix+body["suffix_for_each"] for prefix in body["messages"])
                    shared+=len(body["messages"])
            assert prior==requests[:i]
            sizes.append(dict(bytes=size,shared=shared,history=len(data.encode())))
        return sizes

    class ObservedHost(transport["Host"]):
        def stop(self):
            try:
                if sys.exc_info()[0] is None:
                    raw=self.ask('/log?session=text&view=casual&limit=256')
                    print(json.dumps(dict(event="snapshot",rows=raw["turns"],calls=calls,adapter=adapter is not None,
                        context=history_cost(self.root),
                        queue=self.ask('/turn-queue?session=text')["items"])),flush=True)
            finally:
                super().stop()
    transport["Host"]=ObservedHost
    try:
        driver['main'](SimpleNamespace(bin=lab,input=payload,baseline=True))
    finally:
        if adapter:
            adapter.shutdown()
            adapter.server_close()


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
    if page.get("adapter"):
        calls=page["calls"]
        checks["on_both_paths"]=len(calls)==52 and all(r["capped"]==(4<=r["i"]<=51) for r in calls)
        checks["plan_on_both_paths"]=len(calls)==52 and calls[-1]["retained"] and all(r["deliver"]==(r["i"]==52) for r in calls)
    costs=page.get("context",[])
    print(json.dumps(dict(checks=checks,context_bytes=sum(r["bytes"] for r in costs),
        history_bytes=sum(r["history"] for r in costs),max_shared=max([r["shared"] for r in costs] or [0]),notes=len(notes),guided=sum(r["capped"] for r in prompts),
        scripted=True,score=None)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--prepare": prepare(Path(sys.argv[2]))
    elif sys.argv[1]=="--audit": audit(Path(sys.argv[2]))
    else: run()
