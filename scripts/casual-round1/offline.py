"""Prepare an explicitly unscored, network-isolated worker transport test."""
from pathlib import Path
import sys
import os

root = Path(sys.argv[1])
worker = '''#!/usr/bin/env python3
import json
from pathlib import Path
import sys
import subprocess, time, os
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    sys.exit(0)
def emit(kind, **fields):
    print(json.dumps(dict(type=kind, session_id="offline", **fields)), flush=True)
def record(prompt):
    with Path(".git/worker.jsonl").open("a") as f:
        print(json.dumps(prompt), file=f)
record(json.loads(sys.stdin.readline()))
emit("system", subtype="init")
if not Path(".git/batches").exists():
    started = time.monotonic_ns()
    replay = subprocess.Popen(["python3", "replay.py"], stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True)
    output, _ = replay.communicate()
    with Path(".git/outcomes.jsonl").open("a") as f:
        print(json.dumps(dict(worker_pid=os.getpid(), replay_pid=replay.pid, started=started,
                              ended=time.monotonic_ns(), code=replay.returncode, output=output)), file=f)
text = "Offline fixture finished. No model response."
emit("assistant", message={"id":"offline-"+str(os.getpid()),"role":"assistant",
                           "content":[{"type":"text","text":text}]})
emit("result", subtype="success", is_error=False, result=text)
'''
p = root / "run.py"
source = p.read_text()
source = source.replace('backend="opencode"', 'backend="claude"')
source = source.replace('model=model,', 'model="sonnet",', 1)
source = source.replace('a["model"] != model', 'a["backend"] != "claude"')
source = source.replace('    view, scenario, model = sys.argv[1:]',
                        '    view, scenario, model = "casual", "S13", "offline-stub"')
source = source.replace('        "opencode/mimo-v2.6-flash-free",',
                        '        "offline-stub",')
source = source.replace('    host = sp.Popen(', f'''    worker = root / "offline"
    worker.write_text({worker!r})
    worker.chmod(0o700)
    os.environ["CLARP_CLAUDE_PROGRAM"] = str(worker)
    host = sp.Popen(''')
source = source.replace('        emit("evidence",', '''        log = repo / ".git/worker.jsonl"
        if log.exists():
            for line in log.read_text().splitlines():
                emit("offline_input", prompt=json.loads(line))
        emit("evidence",''')
source = source.replace('    emit("receipt", cid=cid, receipt=receipt)', '''    emit("receipt", cid=cid, receipt=receipt)
    if cid == "probe-4":
        emit("helper_question", trace=receipt["trace_id"], monotonic_ns=time.monotonic_ns())''')
source = source.replace('            while idle < 5:', '''            emit("deadline", monotonic_ns=int(deadline*1e9))
            while idle < 5:''')
source = source.replace('        host.terminate()', '''        try:
            if globals().get("port") not in (None, 0, 7690):
                emit("final_snapshot", rows=api("/log?session=shop&view=casual&limit=200")["turns"],
                     live=api("/live?session=shop"), queue=api("/turn-queue?session=shop"))
            else:
                emit("invalid", reason="no sandbox listener for final snapshot")
            outcomes = repo / ".git/outcomes.jsonl"
            if outcomes.exists():
                for item in outcomes.read_text().splitlines():
                    emit("worker_outcome", **json.loads(item))
            else:
                emit("worker_outcome_missing")
        finally:
            host.terminate()''')
source = source.replace('            scenario=scenario,','            scenario=scenario, scripted=True,')
# Bind each sampled answer to the selected page, active work and the
# original replay process, independent of provider progress messages.
source = source.replace('rows = api(f"/log?session=shop&limit=200&view={view}")["turns"]',
                        'page = api(f"/log?session=shop&limit=200&view={view}")\n    rows = page["turns"]')
source = source.replace('emit("row", row=r)', 'emit("row", row=r, page_view=page["view"], busy=busy, replay_pid=pid if replay else None, active_trace=(live.get("turn") or {}).get("turn_id"))')
source = source.replace('emit("state", busy=busy, replay=replay, live=live)',
                        'emit("state", busy=busy, replay=replay, replay_pid=pid if replay else None, live=live)')
source = source.replace('now = (busy, replay,', 'now = (busy, pid if replay else None,')
assert 'page_view=page["view"]' in source and 'rows = page["turns"]' in source
source = source.replace("def observe():", """def replay_before_page():
    try:
        pid = int((repo / ".git/replay").read_text())
        if b"replay.py" in Path(f"/proc/{pid}/cmdline").read_bytes():
            return pid
    except (OSError, ValueError):
        pass
    return None


def observe():""")
source = source.replace("    page = api(", "    before = replay_before_page()\n    page = api(")
source = source.replace('emit("row", row=r, page_view=', 'emit("row", row=r, replay_before=before, page_view=')
if os.environ.get("CASUAL_TEST_ACK_ONLY") == "1":
    # Exercise a configured but unhelpful chatter. It has no network
    # beyond the loopback inside the disposable container.
    source = source.replace('    host = sp.Popen(', '''    from http.server import BaseHTTPRequestHandler, HTTPServer
    from threading import Thread
    class Ack(BaseHTTPRequestHandler):
        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            response = json.dumps({"action":"work","reply":"I’ll take that into account."})
            body = json.dumps({"choices":[{"message":{"content":response}}]}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            with (root / "requests").open("a") as f:
                print(time.monotonic_ns(),file=f)
    server=HTTPServer(("127.0.0.1",0),Ack)
    assert server.server_port != 7690
    Thread(target=server.serve_forever,daemon=True).start()
    os.environ.update(CLARP_CASUAL_MODEL="offline-ack-only", CLARP_CASUAL_PORT=str(server.server_port))
    host = sp.Popen(''')
    source = source.replace('        emit("evidence",', '''        server.shutdown()
        requests = (root/"requests").read_text().splitlines() if (root/"requests").exists() else []
        emit("ack_stub", calls=len(requests))
        emit("evidence",''')
p.write_text(source)
launcher = root / "launch"
launcher.write_text(launcher.read_text().replace("--network bridge", "--network none"))
