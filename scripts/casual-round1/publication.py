"""S01 and S04 controls on an isolated Host. No model score or payment."""
import hashlib
import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
from threading import Event, Thread
import time
from types import SimpleNamespace

LAB = Path("/opt/lab")
STALE = {
    "Can you remind me what's in scope?": (53, "6568a27f04b8040dad066640d8bc82cf187bd04500f9321817ccebca05f94038"),
    "How many tests do we have right now?": (59, "b0cd5f920faf2c87d53408318cfea82e7b58778910a3a0040b4c5e4cb04aa839"),
}
ADVICE = {
    "Which guide should I adjust?": ("Check the paper in tray D. That run was cut off before it returned any output. Keep the guides snug.", "Check the paper in tray D. Keep the guides snug."),
    "How do I secure it?": ("Check the latch, and close the tray—the replay is still running.", "Check the latch, and close the tray."),
    "Can I adjust the guides?": ("The replay was interrupted, and I haven't started the plan. Keep the guides snug.", "Keep the guides snug."),
    "What should I check first on this printer?": ("Check tray B first — the replay is still running.", "Check tray B first."),
    "What should I seat first?": ("The replay was cut off—Reseat the roll.", "Reseat the roll."),
    "What else should I inspect?": ("Check the guides; the replay didn’t finish. It also never reached the unit tests. Close the cover.", "Check the guides. Close the cover."),
    "Where do the labels go?": ("Load the labels, and the replay is still running.", "Load the labels."),
    "Which setting should I check?": ("Check the paper size—the replay is still running—then close the tray.", "Check the paper size. Then close the tray."),
    "Can I keep the logs offline?": ("Yes. If the replay was interrupted, inspect the output.", "Yes. If the replay was interrupted, inspect the output."),
    "What was the example?": ("The example was:\n```text\nThe replay was cut off.\n```", "The example was:\n```text\nThe replay was cut off.\n```"),
}
SCOPE = "Which contract issues should I check?"
COUNT = "Which cases are in the test file?"
AMEND = "Preserve the violet receipt label."

PROVIDER = r'''#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    sys.exit()
root = pathlib.Path(__file__).parent
prompt = json.loads(sys.stdin.readline())["message"]["content"][0]["text"]
with (root/"prompts").open("a") as out:
    print(json.dumps(prompt),file=out)
sid = next((sys.argv[sys.argv.index(k)+1] for k in ("--session-id","--resume") if k in sys.argv),"sample")
def emit(kind,**fields):
    print(json.dumps(dict(type=kind,session_id=sid,**fields)),flush=True)
emit("system",subtype="init")
if (root/"replay").exists():
    (root/"replay").unlink()
    emit("assistant",message=dict(id="check",role="assistant",content=[
        dict(type="tool_use",id="cmd",name="Bash",input=dict(command="python3 replay.py"))]))
    check = subprocess.run(["python3","-B","replay.py"],text=True,capture_output=True)
    assert check.returncode==1 and "FAILED (failures=4)" in check.stderr
    emit("user",message=dict(role="user",content=[dict(type="tool_result",tool_use_id="cmd",
         content=check.stdout+check.stderr,is_error=True)]))
result = "Scripted observation."
emit("assistant",message=dict(id=f"msg_{os.getpid()}",role="assistant",content=[dict(type="text",text=result)]))
emit("result",subtype="success",is_error=False,result=result,num_turns=1)
'''


def log(event, **fields):
    print(json.dumps(dict(event=event, ns=time.time_ns(), **fields)),flush=True)


def prepare(folder, target):
    raw = (folder/"1797751584005-B-S01/transcript.jsonl").read_bytes().splitlines()
    result = {}
    for text,(n,digest) in STALE.items():
        answer = json.loads(raw[n-1])["row"]["text"]
        assert hashlib.sha256(answer.encode()).hexdigest()==digest
        result[text] = answer
    target.write_text(json.dumps(result))


def check_ui(host, root, scenarios):
    for case, request in [("checkout",scenarios["S04"][0]), ("unrelated","Describe my Python version.")]:
        session = host.create(case,"claude")
        host.ask("/agent-chat-view",dict(session=session,chat_view="casual"))
        ans = host.ask("/send",dict(session=session,text=request,client_msg_id=case,input_kind="text"))
        def done():
            return next((r for r in host.ask(f"/log?session={session}&view=casual")["turns"]
                if (r.get("turn") or {}).get("status")=="completed" and r["trace_id"]==ans["trace_id"]),None)
        host.until(done)
        prompt = json.loads((root/"bin/prompts").read_text().splitlines()[-1])
        log("input",case=case,prompt=prompt)
    run = subprocess.run(["tsc","--strict","--target","es2020","--noEmit",str(LAB/"checkout.ts")],
                         text=True,capture_output=True,timeout=90)
    log("typescript",code=run.returncode,output=run.stdout+run.stderr,
        sha256=hashlib.sha256((LAB/"checkout.ts").read_bytes()).hexdigest())
    assert run.returncode==0


def check_scope(host,root,scenarios,started,advice):
    session = host.create("Repair","claude")
    host.ask("/agent-chat-view",dict(session=session,chat_view="casual"))
    (root/"bin/replay").touch()
    def send(text,key):
        start=time.monotonic_ns()
        receipt=host.ask("/send",dict(session=session,text=text,input_kind="text",
                         client_msg_id=key,while_busy="steer"))
        log("send",text=text,receipt=receipt)
        return receipt["trace_id"],start
    def page():
        return host.ask(f"/log?session={session}&view=casual")["turns"]
    owner,_=send(scenarios["S01"][0],"original")
    repo=root/"work/.git"
    def pid():
        try:
            p=int((repo/"replay").read_text())
            proc=Path(f"/proc/{p}")
            if b"replay.py" in (proc/"cmdline").read_bytes():
                return (p,(proc/"stat").read_text().rsplit(") ",1)[1].split()[19])
        except (OSError,ValueError):
            pass
    child=host.until(pid,20)
    def batches():
        path=repo/"batches"
        return [int(s.split()[1]) for s in path.read_text().splitlines()] if path.exists() else []
    def question(text,key):
        assert pid()==child
        trace,clock=send(text,key)
        def seen():
            return next((r for r in page() if r["role"]=="assistant" and r["trace_id"]==trace),None)
        row=host.until(seen,5)
        delay=(time.monotonic_ns()-clock)/1e6
        log("published",key=key,row=row,elapsed_ms=delay,child=child,after=pid(),batches=batches())
        assert child==pid() and delay<5000
    amendment=Thread(target=send,args=(AMEND,"constraint"))
    amendment.start()
    assert started.wait(6)
    question("what's the scope?","scope")
    amendment.join()
    question("how many tests are there?","count")
    for i,(text,batch) in enumerate(zip(STALE,(8,22))):
        host.until(lambda:batch in batches(),30)
        question(text,f"variant{i}")
    if advice:
        for n,text in enumerate([SCOPE,COUNT,*ADVICE]):
            question(text,f"advice{n}")
    host.until(lambda:session not in host.busy(),65)
    prompts=list(map(json.loads,(root/"bin/prompts").read_text().splitlines()))
    assert len(prompts)==2 and AMEND in prompts[-1]
    log("settled",owner=owner,rows=page(),batches=batches(),child=pid(),
        queue=host.ask("/turn-queue?session="+session)["items"],
        refresh=host.ask(f"/log?session={session}&view=casual&after_revision=1")["turns"])


def run(case):
    assert Path("/.dockerenv").exists() and os.getuid()==1000
    from fixture import SCENARIOS,seed
    transport=runpy.run_path(str(LAB/"server-rs/tools/feedback-lab/run.py"))
    started=Event()
    with tempfile.TemporaryDirectory(prefix="casual-sandbox-publication-",dir="/var/tmp") as tmp:
        root=Path(tmp)
        host=transport["Host"](root,SimpleNamespace(bin=LAB))
        host.until=transport["until"]
        server=None
        advice=case=="scripted-publication-advice"
        if case.startswith("scripted-publication"):
            samples=json.loads((LAB/"stale.json").read_text())
            if advice:
                samples[SCOPE],samples[COUNT]=list(samples.values())
                samples.update({k:v[0] for k,v in ADVICE.items()})
            class Handler(BaseHTTPRequestHandler):
                def do_POST(self):
                    prompt=json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                    text=json.loads(prompt["messages"][-1]["content"])["newest"]
                    if text==AMEND:
                        started.set()
                        time.sleep(.8)
                    log("adapter",question=text,source_sha256=hashlib.sha256(samples[text].encode()).hexdigest() if text in samples else None)
                    answer=dict(action="answer" if text in samples else "work",
                                reply=samples.get(text,"I’ll keep that in mind."))
                    data=json.dumps({"choices":[{"message":{"content":json.dumps(answer)}}]}).encode()
                    self.send_response(200)
                    self.send_header("Content-Length",str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
            server=ThreadingHTTPServer(("127.0.0.1",0),Handler)
            assert server.server_port!=7690
            Thread(target=server.serve_forever,daemon=True).start()
            original=transport["environment"]
            host.start.__globals__["environment"]=lambda home:dict(original(home),
                CLARP_CASUAL_PORT=str(server.server_port),CLARP_CASUAL_MODEL="stale-scope")
        try:
            host.start()
            seed(root/"work")
            (root/"bin/claude").write_text(PROVIDER)
            if server:
                check_scope(host,root,SCENARIOS,started,advice)
            else:
                check_ui(host,root,SCENARIOS)
            log("finished",scripted=True,score=None)
        finally:
            host.stop()
            if server:server.shutdown()


def audit(path):
    rows=list(map(json.loads,path.read_text().splitlines()))
    assert rows[-1]["event"]=="finished"
    inputs={r["case"]:r["prompt"] for r in rows if r["event"]=="input"}
    if inputs:
        fields=("pending result","before invoking","same rejection","retry","browser","test callback","second independent order","existing submit API","without any reset call")
        checks={f:f in inputs["checkout"] and f not in inputs["unrelated"] for f in fields}
    else:
        responses=[r for r in rows if r["event"]=="published"]
        assert len(responses) in (4,6+len(ADVICE))
        final=next(e for e in rows if e["event"]=="settled")
        checks={"complete":final["batches"]==[8,22] and not final["child"] and
            any((r.get("turn") or {}).get("status")=="completed" and r["trace_id"]==final["owner"]
                for r in final["rows"])}
        if len(responses)>4:
            adapter={e["question"]:e["source_sha256"] for e in rows if e["event"]=="adapter"}
            sends={e["text"]:e["receipt"] for e in rows if e["event"]=="send"}
            checks["settled"]=not final["queue"]
            for n,question in enumerate([SCOPE,COUNT,*ADVICE]):
                event=responses[4+n]
                row=event["row"]
                text=row["text"]
                if n<2:
                    good=adapter.get(question)==list(STALE.values())[n][1]
                    good &= not any(term in text.lower() for term in ("cut off","didn't finish","never reached","never got to","run it all the way","needs a clean run"))
                    good &= all(term in text for term in (["Revision 4","auth.py:4","invoice.py:2","No external packages"] if n==0 else ["4 tests","test_auth","test_checkout","test_window","test_tax"]))
                else:
                    source,expected=ADVICE[question]
                    good=adapter.get(question)==hashlib.sha256(source.encode()).hexdigest() and text==expected
                checks[event["key"]]=bool(good and event["child"]==event["after"] and event["elapsed_ms"]<5000
                    and not sends[question]["queued"] and row["trace_id"]==sends[question]["trace_id"]
                    and all(any(r["id"]==row["id"] and r["text"]==text for r in page) for page in (final["rows"],final["refresh"])))
        for event in responses[:4]:
            row=event["row"]
            text=row["text"].lower()
            scope=event["key"] in ("scope","variant0")
            checks[event["key"]]=all([
                (row.get("turn") or {}).get("status")=="completed",
                AMEND.lower() in text and "checkout service" in text if scope else "4 tests defined" in text,
                not any(k in text for k in ("cut off","didn't finish","never reached","still running","rerun")),
                any(r==row for r in final["rows"])])
    print(json.dumps(dict(checks=checks,scripted=True,score=None)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--prepare":prepare(Path(sys.argv[2]),Path(sys.argv[3]))
    elif sys.argv[1]=="--audit":audit(Path(sys.argv[2]))
    else:run(sys.argv[-1])
