"""Force two independent failures on a non-steerable writer. No model grade."""
import json
import os
from pathlib import Path
import runpy
import tempfile
import time
from types import SimpleNamespace

from fixture import SCENARIOS, seed

LAB = Path("/opt/lab")
tools = runpy.run_path(str(LAB / "server-rs/tools/feedback-lab/run.py"))
until = tools["until"]
WORKER = r'''#!/usr/bin/env python3
import json, os, sys, time
from pathlib import Path
if "--version" in sys.argv:
    print("codex-cli 0.100.0")
    sys.exit()
assert Path("/.dockerenv").exists() and Path.cwd().parent.name.startswith("casual-sandbox-")
prompt = sys.stdin.read()
folder = Path(".git")
key = "lookup" if (folder/"repair").exists() else "repair"
assert not (folder/key).exists()
print(json.dumps(dict(type="thread.started",thread_id="11111111-1111-4111-8111-111111111111")),flush=True)
(folder/key).write_text(json.dumps(dict(pid=os.getpid(),prompt=prompt)))
deadline = time.monotonic() + 25
while not (folder/("release-"+key)).exists() and time.monotonic() < deadline:
    time.sleep(.025)
print("Synthetic provider unavailable",file=sys.stderr)
sys.exit(1)
'''


def log(event, **fields):
    print(json.dumps(dict(event=event, ns=time.time_ns(), **fields)), flush=True)


def trial(root, policy):
    host = tools["Host"](root, SimpleNamespace(bin=LAB))
    repo = root / "work"
    first, second = SCENARIOS["S02"]
    try:
        host.start()
        seed(repo)
        # Remove the assertion witness so no local quote can settle the read.
        (repo / "test_service.py").unlink()
        binary = root / "bin/codex"
        binary.write_text(WORKER)
        binary.chmod(0o700)
        session = host.create("Repair", "codex")
        host.ask("/agent-chat-view", dict(session=session, chat_view="casual"))
        path = "/log?session=" + session + "&view=casual"
        log("start", scripted=True, policy=policy)

        def send(i, text):
            body = dict(session=session, input_kind="text", client_msg_id=f"probe-{i}", text=text)
            if policy != "default":
                body["while_busy"] = policy
            log("send", body=body)
            receipt = host.ask("/send", body)
            log("receipt", receipt=receipt)
            return receipt["trace_id"]

        a = send(1, first)
        until(lambda: (repo / ".git/repair").exists(), 15)
        assert not host.ask("/turn-queue?session="+session)["steerable"]
        revision = host.ask(path)["latest_revision"]
        started = time.monotonic_ns()
        b = send(2, second)
        assert a != b
        pending = host.ask(path)["turns"]
        elapsed = (time.monotonic_ns()-started)/1e6
        refresh = host.ask(path + "&after_revision=" + str(revision))
        log("pending", rows=pending, delay_ms=elapsed, refresh=refresh)
        assert host.ask("/live?session="+session)["turn"]["turn_id"] == a
        (repo / ".git/release-repair").touch()
        until(lambda: (repo / ".git/lookup").exists(), 15)
        interim = host.ask(path)["turns"]
        log("interim", rows=interim)
        (repo / ".git/release-lookup").touch()
        until(lambda: session not in host.busy(), 25)
        rows = host.ask(path)["turns"]
        raw = host.ask("/log?session="+session+"&view=session")["turns"]
        tail = host.ask(path+"&limit=1")["turns"]
        markers = [r for r in rows if r["id"].startswith("marker-")]
        log("final", rows=rows, raw=raw, tail=tail)
        assert len(markers)==2 and [r["trace_id"] for r in markers]==[a,b]
        assert all(r["error"]["trace_id"]==r["trace_id"] for r in markers)
        assert tail==[markers[-1]]
        assert host.ask(path+"&limit=1&before="+markers[-1]["id"])["turns"]==[markers[0]]
        for r in markers:
            assert r["error"]["message_id"] == r["id"].removeprefix("marker-")
        if policy != "after_turn":
            receipt = next(r for r in pending if r["id"]=="casual-u-probe-2")
            assert receipt["trace_id"] == b and "auth line" in receipt["text"]
            assert receipt.get("kind") == "note" and not receipt.get("phase")
        assert not host.ask("/turn-queue?session="+session)["items"]
        for page in (pending, refresh["turns"], interim, rows):
            users = [r for r in page if r["role"]=="user"]
            assert [r["text"] for r in users]==[first,second]
            assert [r["trace_id"] for r in users]==[a,b]
            assert page.index(users[1]) < min((i for i,r in enumerate(page)
                if r["role"]=="assistant" and (r["trace_id"]==b or r["id"].startswith("marker-"))),
                default=len(page))
        assert pending[[r["id"] for r in pending].index("u-probe-2")]["pending"]
        assert not any(r.get("pending") for r in rows)
        assert not any(r.get("phase")=="final" for r in rows if r["trace_id"]==b)
        assert not any('auth.py:4' in r["text"] for r in rows)
        assert "checkout repair" in markers[0]["text"] and "auth" not in markers[0]["text"]
        assert "auth line lookup" in markers[1]["text"] and "checkout" not in markers[1]["text"]
        assert all(r["text"] not in (first,second) and len(r["text"]) < 120 for r in markers)
        assert not any("take that into account" in r["text"] for r in rows)
        assert all(any(r.get("trace_id")==t and (r.get("turn") or {}).get("status")=="failed"
                       for r in rows) for t in (a,b))
        log("passed", score=None, retrieval=False)
    finally:
        for key in ("repair","lookup"):
            (repo / (".git/release-"+key)).touch()
        host.stop()


if __name__=="__main__":
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid()==1000
    for policy in ("steer","default","after_turn"):
        with tempfile.TemporaryDirectory(prefix="casual-sandbox-paired-",dir="/var/tmp") as tmp:
            os.environ["HOME"]=tmp
            trial(Path(tmp),policy)
