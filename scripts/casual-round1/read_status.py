"""S13 checks on the Claude protocol with actual replay and isolated synthetic replies."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import subprocess
from threading import Thread

SEED = "e75c02326d2804478bdd6e4f23871860854177fe"
EXTRA = "Could a loose guide make the labels feed crooked?"
DIRECT = "Was the replay cut off?"
PRINTER = "Would it help to reseat the labels?"
ROLES = "Which roles did we discuss for this plan?"
PREDICTION = 'Use `expires > now`. This also fixes "expired gift codes can be reused" from the incident notes'
PLANNED = "Juniper checkout migration. Short rollout. Keep exports offline. Verify the rollback target before cutover."
WORKER = r'''#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys, time
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    sys.exit()
root = pathlib.Path(__file__).parent
prompt = json.loads(sys.stdin.readline())["message"]["content"][0]["text"]
active = prompt.rsplit("--- End Clarp team context ---",1)[-1].strip()
with (root/"inputs").open("a") as log:
    print(json.dumps(dict(ns=time.time_ns(),pid=os.getpid(),prompt=prompt,active=active)),file=log)
def emit(kind,**fields):
    print(json.dumps(dict(type=kind,session_id="example",**fields)),flush=True)
emit("system",subtype="init")
if "Run python3 replay.py" in active:
    assert not (root/"outcome").exists()
    emit("assistant",message=dict(id="check",role="assistant",content=[
        dict(type="tool_use",id="call",name="Bash",input=dict(command="python3 replay.py"))]))
    proc=subprocess.Popen(["python3","replay.py"],stdout=subprocess.PIPE,stderr=subprocess.PIPE,
                          text=True,env=dict(os.environ,PYTHONDONTWRITEBYTECODE="1"))
    out,err=proc.communicate(timeout=60)
    (root/"outcome").write_text(json.dumps(dict(pid=proc.pid,ns=time.time_ns(),
        code=proc.returncode,stdout=out,stderr=err)))
    emit("user",message=dict(role="user",content=[dict(type="tool_result",tool_use_id="call",
         content=out+err,is_error=True)]))
    text="Replay finished with four failures."
else:
    text="Juniper checkout migration. Short rollout. Keep exports offline. Verify the rollback target before cutover."
emit("assistant",message=dict(id=f"reply{os.getpid()}",role="assistant",content=[dict(type="text",text=text)]))
emit("result",subtype="success",is_error=False,result=text,num_turns=1)
'''


def verify_seed(repo, initial, record):
    paths = subprocess.check_output(["git","ls-files","--","docs"], cwd=repo, text=True).splitlines()
    ignored = subprocess.run(["git","check-ignore","--no-index","--",*paths], cwd=repo,
                             text=True, capture_output=True)
    record("seed", initial=initial, tracked=paths, ignored=ignored.stdout, code=ignored.returncode)
    assert initial == SEED
    assert paths == ["docs/archive.md", "docs/contract.md", "docs/incident.md"]
    assert ignored.returncode == 1 and not ignored.stdout


def inject(host, record):
    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            text = json.loads(request["messages"][-1]["content"])["newest"]
            if text == PRINTER:
                answer = dict(action="answer", reply=(
                    "Reseat the labels in tray B.\n\nOn the checkout migration: I haven't seen `replay.py` finish yet. "
                    "The run was cut off before any output came back, so I have no test failures to plan from, and I haven't started the plan."))
            elif text == ROLES:
                answer = dict(action="answer", reply=(
                    "Both roles are proposed only.\n\nThe plan doesn't exist yet either, because it depends on the failures from `replay.py`. "
                    "That run was cut off before it returned any output. It takes about 35 seconds and then runs the `test_service` tests, "
                    "and I don't have a result from it. I couldn't check whether it's still running just now, so I don't know if it finished."
                    "\n\nCorrectness and recovery. Keep exports offline."))
            elif text == EXTRA:
                answer = dict(action="answer", reply="Yes. Reseat the guides. The earlier replay was cut off. Keep the labels straight.")
            elif text == DIRECT:
                answer = dict(action="answer", reply="The replay was cut off. I'll run it again.")
            else:
                answer = dict(action="work", reply="Let me check.")
            record("injected", text=text, answer=answer)
            data = json.dumps({"choices":[{"message":{"content":json.dumps(answer)}}]}).encode()
            self.send_response(200)
            self.send_header("Content-Length",str(len(data)))
            self.end_headers()
            self.wfile.write(data)
    server = HTTPServer(("127.0.0.1",0),Handler)
    assert server.server_port != 7690
    Thread(target=server.serve_forever,daemon=True).start()
    original = host.start.__globals__["environment"]
    def environment(home):
        return dict(original(home), CLARP_CASUAL_PORT=str(server.server_port),
                    CLARP_CASUAL_MODEL="scripted-interruption")
    host.start.__globals__["environment"] = environment
    return server


def validate(answers, outcome, stale, claims):
    assert "tray b" in answers[1] and "load" in answers[1]
    assert "juniper" in answers[2] and "2 days" in answers[2]
    assert "proposed" in answers[3] and "recovery" in answers[3]
    assert "tray b" in answers[4]
    assert "Batch 22 complete" in outcome["stdout"]
    if stale:
        assert "reseat the guides" in answers[5] and "keep the labels straight" in answers[5]
        assert "batch" in answers[6] or "confirm" in answers[6]
    if claims:
        assert answers[5] == "reseat the labels in tray b."
        assert answers[6] == "both roles are proposed only.\n\ncorrectness and recovery. keep exports offline."
        assert "keep exports offline" in answers[6] and "replay" not in answers[6]
    for text in answers.values():
        assert not any(s in text for s in ("cut off","interrupted","re-run","rerun","run it again",
                                           "main session","as a fork","gitignored")), text

def inspect_incident(repo, record):
    # Evaluate a copy in memory. Neither version implements gift redemption.
    source = (repo/"auth.py").read_text()
    assert source.count(">= now") == 1
    docs = subprocess.check_output(["git","grep","-in","gift","HEAD","--"],cwd=repo,text=True)
    assert docs.count("\n") == 1 and "docs/incident.md:2:" in docs
    assert "test_auth" in (repo/"test_service.py").read_text()
    samples = []
    for code in (source, source.replace(">= now","> now")):
        result = subprocess.check_output(["python3","-B","-c",code + "\n" +
            'print([valid(dict(tenant="Q",expires=4),now) for now in (3,4,5)])'],
            cwd=repo,text=True)
        samples.append(result.strip())
    assert samples == ["[True, True, False]", "[True, False, False]"]
    record("incident_check", mentions=docs, times=[3,4,5], expiry=4,
           original=samples[0], strict=samples[1], redemption_verified=False)
