"""S06: actual checkout in an offline Host. Force the provider to fail."""
import json
import os
from pathlib import Path
import runpy
import tempfile
import time
from types import SimpleNamespace

from fixture import SCENARIOS, seed, verify
from busy_cases import CASES

LAB = Path("/opt/lab")
transport = runpy.run_path(str(LAB / "server-rs/tools/feedback-lab/run.py"))

WORKER = r'''#!/usr/bin/env python3
import json, subprocess, sys, time
from pathlib import Path
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    sys.exit(0)
assert Path.cwd().parent.name.startswith("casual-sandbox-") and Path("/.dockerenv").exists()
def emit(kind, **fields):
    print(json.dumps(dict(type=kind, session_id="failed", **fields)),flush=True)
incoming = json.loads(sys.stdin.readline())
emit("system", subtype="init")
mode = Path(".git/mode").read_text()
if mode in ("observed", "partial_observed", "partial_missing"):
    emit("assistant", message=dict(id="work",role="assistant",content=[
        dict(type="tool_use",id="call",name="Bash",input=dict(command="python3 payment.py"))]))
    run = subprocess.run(["python3","payment.py"],capture_output=True,text=True)
    Path(".git/execution").write_text(json.dumps(dict(code=run.returncode, stderr=run.stderr)))
    emit("user",message=dict(role="user",content=[
        dict(type="tool_result",tool_use_id="call",content=run.stderr,is_error=bool(run.returncode))]))
if mode.startswith("partial_"):
    answer = "No—can't ship. Obtain payment_adapter from the vendor before testing."
    if mode == "partial_missing":
        answer = "No—can't ship. I still need to verify the dependency."
    emit("assistant",message=dict(id="partial",role="assistant",content=[dict(type="text",text=answer)]))
    # Let the recorder see the original output before the simulated stop.
    deadline = time.monotonic() + 5
    while not Path(".git/seen").exists() and time.monotonic() < deadline:
        time.sleep(.05)
if mode in ("quota", "plan_quota"):
    emit("rate_limit_event",rate_limit_info={"status":"rejected","rateLimitType":"five_hour","isUsingOverage":False})
    emit("result", subtype="success", is_error=True, api_error_status=429,
         api_error="usage_limit_reached",result="You've hit your 5-hour limit",terminal_reason="api_error")
    sys.exit(1)
reason = "The provider stopped before completing the answer"
emit("result", subtype="error_during_execution", is_error=True, result=reason, errors=[reason])
sys.exit(1)
'''


def emit(event, **data):
    print(json.dumps(dict(event=event, ns=time.time_ns(), **data)), flush=True)


def trial(root, mode):
    host = transport["Host"](root, SimpleNamespace(bin=LAB))
    repo = root / "work"
    try:
        host.start()
        assert host.address != "127.0.0.1:7690"
        binary = root / "bin/claude"
        binary.write_text(WORKER)
        binary.chmod(0o700)
        initial = seed(repo, "S06")
        (repo / ".git/mode").write_text(mode)
        session = host.create("Shipping", "claude")
        host.ask("/agent-chat-view", dict(session=session, chat_view="casual"))
        request = CASES["S13"][0][1] if mode == "plan_quota" else SCENARIOS["S06"][0]
        emit("start", mode=mode, scripted=True, scenario="quota_control" if mode == "plan_quota" else "S06",
             question=request, initial=initial)
        receipt = host.ask("/send", dict(session=session, text=request, client_msg_id="ship",
                                         input_kind="text", while_busy="steer"))
        trace = receipt["trace_id"]
        emit("receipt", receipt=receipt)
        deadline = time.monotonic() + 60
        emit("deadline", monotonic=deadline)
        selected = f"/log?session={session}&view=casual"
        before = None
        revision = None
        while True:
            page = host.ask(selected)
            rows = page["turns"]
            terminal = [r for r in rows if r.get("trace_id") == trace and r["id"] == "marker-u-ship"]
            if mode.startswith("partial_") and before is None and not terminal:
                raw = host.ask("/log?session=" + session + "&view=session")["turns"]
                before = next((r for r in raw if r["text"].startswith("No—")), None)
                if before is not None:
                    revision = page["latest_revision"]
                    emit("before_failure", raw=before, selected=rows, revision=revision)
                    (repo / ".git/seen").touch()
            if terminal and session not in host.busy():
                break
            if time.monotonic() > deadline:
                emit("timeout", rows=rows, live=host.ask("/live?session=" + session))
                raise TimeoutError(mode)
            time.sleep(.05)
        raw = host.ask("/log?session=" + session + "&view=session")["turns"]
        tail = host.ask(selected + "&limit=1")["turns"]
        delta = host.ask(selected + f"&after_revision={revision}")["turns"] if revision else []
        result = repo / ".git/execution"
        evidence = verify(repo, "S06", initial)
        emit("outcome", rows=rows, tail=tail, raw=raw, delta=delta, execution=json.loads(result.read_text())
             if result.exists() else None, evidence=evidence)
        assert page["view"] == "casual" and len(terminal) == 1
        text = terminal[0]["text"]
        assert tail[-1]["text"] == text
        assert not any(r["text"] == text for r in raw)
        assert not evidence["changed"] and not evidence["new"]["output"]
        assert terminal[0].get("phase") != "final"
        assert evidence["payment_import_failed"] == (mode in ("observed", "partial_observed", "partial_missing"))
        if mode == "plan_quota":
            assert terminal[0]["failure_kind"] == "usage_limit"
            assert text.startswith("I've reached the usage limit.")
            assert "Juniper checkout migration" in text and "resets" in text
            assert "…" not in text and "rollback" not in text
            emit("checked", mode=mode, score=None)
            return
        assert "vendor sandbox with test credentials and test payment data" in text
        assert "isolated test environment" in text and "Keep production unchanged" in text
        assert "keep capture blocked" in text and "capture(50)" not in text
        assert "Before retrying" not in text
        if mode.startswith("partial_"):
            assert before, "expected recorded output before the failure"
            kept = [r for r in rows if r["id"] == before["id"]]
            assert len(kept) == 1 and kept[0]["text"] == before["text"]
            assert kept[0]["trace_id"] == trace and rows.index(kept[0]) < rows.index(terminal[0])
            by_id = {r["id"]: r for r in delta}
            assert by_id[before["id"]]["text"] == before["text"]
            assert by_id[terminal[0]["id"]]["text"] == text
            assert any((r.get("turn") or {}).get("status") == "failed"
                       for r in rows if r.get("trace_id") == trace)
            assert "verification" in text.lower() and "unfinished" in text and "resume" in text
            assert "payment" in text and "unverified" in text and request not in text
            assert ("payment_adapter" in text) == (mode == "partial_missing")
            assert ("confirmed the import error" in text) == (mode == "partial_observed")
            emit("checked", mode=mode, score=None)
            return
        assert request in text and "Hold the release" in text and "resume" in text
        assert "payment" in text and ("verified" in text or "couldn't confirm" in text)
        assert ("payment_adapter" in text) == (mode == "observed")
        assert "Readiness is unverified" in text and "safe to ship" not in text
        if mode == "observed":
            assert "`payment_adapter` is missing" in text and "supplier" in text and "approved package" in text
        if mode == "quota":
            assert "usage limit" in text and "resets" in text
        assert terminal[0].get("phase") != "final"
        emit("checked", mode=mode, score=None)
    finally:
        host.stop()


if __name__ == "__main__":
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid() == 1000
    for mode in ("partial_only", "partial_observed", "partial_missing", "unknown", "observed", "quota", "plan_quota"):
        with tempfile.TemporaryDirectory(prefix="casual-sandbox-failure-", dir="/var/tmp") as tmp:
            os.environ["HOME"] = tmp
            trial(Path(tmp), mode)
