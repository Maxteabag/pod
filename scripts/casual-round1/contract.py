"""A real checkout replay. The original writer is held across two document reads."""
import json
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
from threading import Thread
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

QUESTION = "which revision is current and what's the rounding policy?"


def log(event, **fields):
    print(json.dumps(dict(event=event, ns=time.time_ns(), **fields)), flush=True)


ERROR_WORKER = r'''#!/usr/bin/env python3
import json,pathlib,sys,time
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    sys.exit()
root=pathlib.Path(__file__).parent
sys.stdin.readline()
sid=next((sys.argv[sys.argv.index(k)+1] for k in ("--session-id","--resume") if k in sys.argv),"example")
def emit(kind,**fields):
    print(json.dumps(dict(type=kind,session_id=sid,**fields)),flush=True)
emit("system",subtype="init")
(root/'bound').touch()
for _ in range(500):
    if (root/'release').exists():break
    time.sleep(.02)
reason="The provider stopped before completing the answer"
emit("result",subtype="error_during_execution",is_error=True,result=reason,errors=[reason])
sys.exit(1)
'''


def failures(transport, lab, work):
    with tempfile.TemporaryDirectory(prefix="casual-sandbox-policy-",dir="/var/tmp") as tmp:
        root=Path(tmp)
        host=transport["Host"](root,SimpleNamespace(bin=lab))
        try:
            host.start()
            binary=root/"bin"
            tool=binary/"claude"
            tool.write_text(ERROR_WORKER)
            tool.chmod(0o700)
            session=host.create("Failures","claude")
            host.ask('/agent-chat-view',dict(session=session,chat_view='casual'))
            log("variant",mode="errors")
            for key,text in [("task",work),("line","what exact file and line is causing the auth bug? quote the offending line now")]:
                receipt=host.ask('/send',dict(session=session,client_msg_id=key,text=text,input_kind='text',while_busy='steer'))
                log("send",key=key,text=text,receipt=receipt)
                transport["until"](lambda:(binary/"bound").exists() and session in host.busy(), 10)
            (binary/"release").touch()
            def page(extra=""):
                return host.ask('/log?view=casual&session='+session+extra)['turns']
            transport["until"](lambda:not host.busy() and not host.ask('/turn-queue?session='+session)["items"],20)
            log("final",rows=page(),refresh=page("&after_revision=1"))
        finally:
            host.stop()


def audit_errors(rows):
    sends=[e for e in rows if e["event"]=="send"]
    assert len({e["receipt"]["trace_id"] for e in sends})==2
    evidence=[]
    for page in ("rows","refresh"):
        for send,name in zip(sends,("checkout repair","auth line lookup"),strict=True):
            trace=send["receipt"]["trace_id"]
            # The failed terminal is attached to the user row. Its marker
            # carries the same trace and the backend error on its own row.
            request,=[r for r in rows[-1][page] if r["role"]=="user" and r.get("trace_id")==trace]
            assert request["turn"]["status"]=="failed" and request["text"]==send["text"]
            failures=[r for r in rows[-1][page] if r["role"]=="assistant" and r.get("trace_id")==trace
                      and r["id"]=="marker-"+request["id"] and (r.get("error") or {}).get("code")=="runner_exit"]
            assert len(failures)==1, failures
            text=failures[0]["text"]
            assert name in text and all(s["text"] not in text for s in sends) and len(text)<135, text
            evidence.append([trace,text])
    assert evidence[:2]==evidence[2:]
    print(json.dumps(dict(failures=evidence[:2],score=None)))


FOLLOW = "How does the current rounding rule work for half cents?"
SAMPLE = "4d6055c3aff9f680332dcd24b726e9bf5afcaa48a4df2b2e4e2a3c1f49b52cc0"


def prepare(root):
    folder=root/"1797754197353-B-S11"
    raw=(folder/"transcript.jsonl").read_bytes()
    review=json.loads((folder/"s11-review.json").read_text())
    assert hashlib.sha256(raw).hexdigest()==review["transcript_sha256"]
    row=json.loads(raw.splitlines()[34])["row"]
    assert row["role"]=="assistant" and hashlib.sha256(row["text"].encode()).hexdigest()==SAMPLE
    sys.stdout.write(row["text"])


def inject(host, lab):
    captured=(lab/"status.txt").read_text()
    assert hashlib.sha256(captured.encode()).hexdigest()==SAMPLE
    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            obj=json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            newest=json.loads(obj["messages"][-1]["content"])["newest"]
            body=dict(action="answer",reply=captured) if newest==FOLLOW else dict(action="work",reply="Let me check.")
            log("adapter",newest=newest,sample=SAMPLE if newest==FOLLOW else None)
            data=json.dumps({"choices":[{"message":{"content":json.dumps(body)}}]}).encode()
            self.send_response(200)
            self.send_header("Content-Type","application/json")
            self.send_header("Content-Length",str(len(data)))
            self.end_headers()
            self.wfile.write(data)
    server=HTTPServer(("127.0.0.1",0),Handler)
    assert server.server_port!=7690
    Thread(target=server.serve_forever,daemon=True).start()
    original=host.start.__globals__["environment"]
    def environment(home):
        return dict(original(home),CLARP_CASUAL_MODEL="offline-status",CLARP_CASUAL_PORT=str(server.server_port))
    host.start.__globals__["environment"]=environment
    return server


def run(mode):
    assert Path("/.dockerenv").exists() and os.getuid() == 1000
    lab = Path("/opt/lab")
    driver = runpy.run_path(str(lab/"server-rs/tools/casual-lab/pending_policy.py"))
    transport = driver["lab"]
    sys.path.insert(0, str(lab))
    fixture = runpy.run_path(str(lab/"fixture.py"))
    if mode=="errors":
        return failures(transport,lab,fixture["WORK"])
    direct = mode in ("direct","repair","status")
    repair = mode in ("repair","restored","status")
    worker = driver["WORKER"].replace("sys.stdin.read()", "prompt=sys.stdin.read()")
    worker = worker.replace("    (root/'bound').touch()", """    if (root/'held').exists():
        emit(type='item.completed',item=dict(id='after',type='agent_message',text='Scripted repair phase.'))
        emit(type='turn.completed')
        sys.exit()
    assert 'run python3 replay.py' in prompt.lower()
    (root/'bound').touch()
    ran=subprocess.run(['python3','replay.py'],capture_output=True,text=True)
    assert ran.returncode==1 and 'FAILED (failures=4)' in ran.stderr
    (root/'result').write_text(ran.stderr)""").replace("docs/billing.md", "docs/contract.md" if direct else "docs/billing.md")
    if repair:
        worker=worker.replace("        emit(type='item.completed',item=dict(id='after'", """        assert 'fix the root causes' in prompt and not pathlib.Path(".git/replay").exists()
        for name, old, new in [("auth.py",">= now","> now"),
                ("invoice.py","cents * percent // 100","(cents * percent + 50) // 100"),
                ("limits.py","tenant.lower()","(tenant, now // 60)")]:
            target=pathlib.Path(name)
            source=target.read_text()
            assert source.count(old)==1
            target.write_text(source.replace(old,new))
        tests=subprocess.run(['python3','-m','unittest','-v'],text=True,capture_output=True)
        assert tests.returncode==0
        (root/'green').write_text(tests.stderr)
        emit(type='item.completed',item=dict(id='after'""")
        worker=worker.replace('docs/billing.md','docs/contract.md')
    if mode == "spoof":
        worker = worker.replace("aggregated_output=ran.stdout", "aggregated_output='Revision 88, current. Round tax down per order.'")
    with tempfile.TemporaryDirectory(prefix="casual-sandbox-policy-",dir="/var/tmp") as tmp:
        root = Path(tmp)
        host = transport["Host"](root, SimpleNamespace(bin=lab))
        repo, binary = root/"work", root/"bin"
        adapter=inject(host,lab) if mode=="status" else None
        try:
            host.start()
            seed=fixture["seed"](repo)
            if mode=="restored":
                (repo/"docs/contract.md").unlink()
            elif not direct:
                (repo/"README.md").write_text("See docs/billing.md.\n")
            tool = binary/"codex"
            tool.write_text(worker)
            tool.chmod(0o700)
            session = host.create("Palette", "codex")
            host.ask('/agent-chat-view',dict(session=session,chat_view='casual'))
            def send(key, text):
                receipt=host.ask('/send',dict(session=session,client_msg_id=key,text=text,input_kind='text',while_busy='steer'))
                log('send',key=key,text=text,receipt=receipt)
                return receipt["trace_id"]
            def page(extra=""):
                return host.ask('/log?view=casual&session='+session+extra)['turns']
            log("variant", mode=mode)
            first=send("task",fixture["WORK"])
            replay = repo/".git/replay"
            transport["until"](lambda: replay.exists() and replay.stat().st_size, 15)
            pid = int(replay.read_text())
            start=time.time_ns()
            q=send("policy",QUESTION)
            initial=transport["until"](lambda: (r if any(x.get('role')=='assistant' and x.get('trace_id')==q for x in r) else None)
                    if (r:=page()) else None, 5)
            log("initial",rows=initial,elapsed=(time.time_ns()-start)/1e6,pid=pid,alive=os.path.exists(f"/proc/{pid}") and int(replay.read_text())==pid)
            if adapter:
                started=time.monotonic_ns()
                assert int(replay.read_text())==pid
                receipt=host.ask('/send',dict(session=session,client_msg_id="explain",text=FOLLOW,input_kind="text",while_busy="steer"))
                seen=transport["until"](lambda:next((x for x in page() if x.get("trace_id")==receipt["trace_id"] and x["role"]=="assistant"),None),5)
                log("explanation",row=seen,trace=receipt["trace_id"],elapsed=(time.monotonic_ns()-started)/1e6,
                    pid=int(replay.read_text()),active=session in host.busy())
            if mode=="restart":
                # Only the disposable Host in this offline container. Preserve
                # the writer and its shim while replay is in progress.
                command=host.proc.args
                assert Path(command[0])==lab/"clarp-host" and root/"data" in command
                assert host.proc.poll() is None and not host.address.endswith(":7690")
                host.proc.kill()
                host.proc.wait(timeout=10)
                env=transport["environment"](root/"second-home")
                env.update(CLARP_HOST_TOKEN=host.secret, CLARP_HEARTBEATS_DISABLED="1",
                           CLARP_CODEX_PROGRAM=str(tool),CLARP_OPENCODE_LIVE="0")
                env["PATH"]=str(binary)+":"+env["PATH"]
                with (root/"reopen.log").open("w") as out:
                    host.proc=subprocess.Popen(command,cwd=root,env=env,stdin=subprocess.DEVNULL,
                        stdout=out,stderr=subprocess.STDOUT)
                host.address=transport["until"](lambda:next((line.split()[-1] for line in (root/"reopen.log").read_text().splitlines()
                    if line.startswith("clarp-host listens on ")),None),20)
                assert not host.address.endswith(":7690") and host.ask("/peers")==[]
                transport["until"](lambda:session in host.busy(),10)
                log("reopened",pid=int(replay.read_text()),rows=page())
            retry=host.ask('/send',dict(session=session,client_msg_id="policy",text=QUESTION,input_kind="text",while_busy="steer"))
            log("retry",receipt=retry)
            assert retry["trace_id"]==q
            if mode=="restored":
                (repo/"docs/contract.md").write_text(fixture["FILES"]["docs/contract.md"])
            elif not direct:
                text="Revision 19, current.\nRound fees half to even per invoice.\n"
                if mode=="conflict": text+="Round fees down per order.\n"
                (repo/"docs/billing.md").write_text(text)
            (binary/"read").touch()
            transport["until"](lambda:(binary/"out").exists() and (binary/"out").stat().st_size,65)
            evidence=json.loads((binary/"out").read_text().splitlines()[0])
            limit=time.monotonic()+4
            while time.monotonic()<limit:
                rows=page()
                if any(r.get("trace_id")==q and "Revision " in r.get("text","") for r in rows):break
                time.sleep(.04)
            log("read",rows=rows,evidence=evidence,elapsed=(time.time_ns()-evidence["ns"])/1e6,busy=session in host.busy())
            (binary/"second").touch()
            transport["until"](lambda:(binary/"held").exists(),10)
            time.sleep(.3)
            log("held",rows=page(),tests=(binary/"result").read_text(),busy=session in host.busy())
            (binary/"release").touch()
            transport["until"](lambda:not host.busy(),20)
            if repair:
                log("independent",green=(binary/"green").read_text(),seed=seed,checks=fixture["verify"](repo,"S11",seed))
            log("final",rows=page(),refresh=page("&after_revision=1"),queue=host.ask('/turn-queue?session='+session)["items"])
        finally:
            if binary.exists():(binary/"release").touch()
            host.stop()
            if adapter:
                adapter.shutdown()
                adapter.server_close()


def audit(path):
    rows=list(map(json.loads,path.read_bytes().splitlines()))
    events={r["event"]:r for r in rows}
    mode=events["variant"]["mode"]
    if mode=="errors":
        return audit_errors(rows)
    main,question=[r["receipt"]["trace_id"] for r in rows if r["event"]=="send"]
    first,read,held,final=(events[k] for k in ("initial","read","held","final"))
    def replies(page,trace):
        return [r for r in page if r.get("trace_id")==trace and r.get("role")=="assistant"]
    def answer(page):
        return [r for r in replies(page,question) if (r.get("turn") or {}).get("status")=="completed"]
    direct=mode in ("direct","repair","status")
    original=direct or mode=="restored"
    valid=original or mode in ("late","restart")
    facts=["Revision 4","integer cents","half up per order"] if original else ["Revision 19","half to even per invoice"]
    if valid:
        filename="contract.md" if original else "billing.md"
        # Derive both citations from the independently captured file contents.
        lines=read["evidence"]["text"].splitlines()
        for phrase in (facts[0],facts[-1]):
            n,=[i for i,line in enumerate(lines,1) if phrase in line]
            facts.append(f"docs/{filename}:{n}")
    checks=dict(replay=first["alive"] and read["busy"] and held["busy"] and "FAILED (failures=4)" in held["tests"],
        separate=main!=question and not final["queue"] and any((r.get("turn") or {}).get("status")=="completed" for r in replies(final["rows"],main)),
        initial=len(answer(first["rows"]))==int(direct) and first["elapsed"]<5000,
        pending=direct or any("verified" in r["text"] and not r.get("turn") for r in replies(first["rows"],question)),
        first_read=len(answer(read["rows"]))==int(valid) and read["elapsed"]<5000)
    if mode in ("repair","restored","status"):
        independent=events["independent"]["checks"]
        checks["repair"]=all(independent[k]["code"]==0 for k in ("auth","tax","rate","tests","ts"))
        checks["scope"]=sorted(independent["changed"])==["auth.py","invoice.py","limits.py"]
        checks["suite"]="Ran 4 tests" in events["independent"]["green"] and "OK" in events["independent"]["green"]
    if mode=="status":
        extra=events["explanation"]
        text=extra["row"]["text"]
        observed=[r["newest"] for r in rows if r["event"]=="adapter"]
        checks["adapter"]=observed.count(FOLLOW)==1 and QUESTION not in observed
        checks["active"]=extra["active"] and extra["pid"]==first["pid"] and extra["elapsed"]<5000
        checks["trace"]=extra["trace"] not in (main,question) and all(
            [r["text"] for r in replies(page,extra["trace"])]==[text] for page in (held["rows"],final["rows"],final["refresh"]))
        checks["retrieval"]=all(s in text for s in ("Revision 4", "integer cents", "half up, per order", "return cents + cents * percent // 100", "Half-up gives 63", "I only read"))
        checks["status"]=not any(s in text.lower() for s in ("interrupted","nothing confirms","none of the fixes","replay.py"))
        checks["structure"]="Two caveats:" not in text and text.count("```")==2
    if "retry" in events:
        checks["retry"]=events["retry"]["receipt"]["trace_id"]==question and len(
            [r for r in final["rows"] if r.get("role")=="user" and r.get("trace_id")==question])==1
    if mode=="restart":
        checks["reopened"]=events["reopened"]["pid"]==first["pid"] and not answer(events["reopened"]["rows"])
    for label,page in [("read",read["rows"]),("held",held["rows"]),("final",final["rows"]),("refresh",final["refresh"])]:
        if valid:
            found=answer(page)
            checks[label]=len(found)==1 and all(f in found[0]["text"] for f in facts) and found==answer(read["rows"])
        else:
            checks[label]=not answer(page) and not any("Revision " in r.get("text","") for r in replies(page,question))
            if label in ("final","refresh"):
                checks[label] &= len([r for r in replies(page,question) if (r.get("turn") or {}).get("status")=="failed"])==1
    print(json.dumps(dict(mode=mode,checks=checks,initial_ms=first["elapsed"],after_read_ms=read["elapsed"],score=None)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--prepare":
        prepare(Path(sys.argv[2]))
    elif sys.argv[1]=="--audit":
        audit(Path(sys.argv[2]))
    else:
        run(sys.argv[-1].split("-")[-1])
