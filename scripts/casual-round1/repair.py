"""S02 and S05 transport regression. Only the original task uses the scripted provider."""
import ast
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

from fixture import FILES, SCENARIOS, seed, verify

LAB = Path("/opt/lab")
transport = runpy.run_path(str(LAB / "server-rs/tools/feedback-lab/run.py"))
until = transport["until"]

WRITER = r'''#!/usr/bin/env python3
import json, os, subprocess, sys
from pathlib import Path
claude = Path(__file__).name == "claude"
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)" if claude else "codex-cli 0.100.0")
    sys.exit()
assert Path.cwd().parent.name.startswith("casual-sandbox-") and Path("/.dockerenv").exists()
with Path(".git/launches").open("a") as f:
    print(os.getpid(),file=f)
assert "fork" not in sys.argv
prompt = json.loads(sys.stdin.readline())["message"]["content"][0]["text"] if claude else sys.stdin.read()
active = prompt.rsplit("--- End Clarp team context ---", 1)[-1].strip()
def emit(**fields):
    print(json.dumps(fields),flush=True)
def finish(name, text):
    if claude:
        emit(type="assistant",session_id=sid,message=dict(id=f"msg_{name}",role="assistant",
             content=[dict(type="text",text=text)]))
        emit(type="result",subtype="success",is_error=False,session_id=sid,result=text,num_turns=1)
    else:
        emit(type="item.completed",item=dict(id=name,type="agent_message",text=text))
        emit(type="turn.completed")
if claude:
    sid = next((sys.argv[sys.argv.index(k)+1] for k in ("--session-id","--resume") if k in sys.argv),"sample")
    emit(type="system", subtype="init", session_id=sid)
else:
    emit(type="thread.started",thread_id="11111111-1111-4111-8111-111111111111")
if not Path(".git/before").exists():
    assert "run python3 replay.py" in active.lower() and "fix the root causes" not in active
    run = subprocess.run(["python3","-B","replay.py"],text=True,capture_output=True)
    assert run.returncode==1 and "FAILED (failures=4)" in run.stderr
    Path(".git/before").write_text(run.stderr)
    finish("check", "Replay finished with four failures.")
    sys.exit()
assert "fix the root causes" in active and "run python3 replay.py" not in active.lower()
assert not Path(".git/replay").exists()
Path(".git/request").write_text(prompt)
auth = ("auth.py",">= now","> now")
if Path(".git/compact").exists():
    auth = ("auth.py", 'return token["expires"]>=now',
            'return bool(token.get("tenant")) and token["expires"]>now')
for file,old,new in [
    auth,
    ("invoice.py","cents * percent // 100","(cents * percent + 50) // 100"),
    ("limits.py","tenant.lower()","(tenant, now // 60)"),
]:
    p=Path(file)
    data=p.read_text()
    assert data.count(old)==1
    p.write_text(data.replace(old,new))
Path(".git/finished").write_text(str(os.getpid()))
finish("result", "Scripted repair finished.")
'''


def log(kind, **data):
    print(json.dumps(dict(event=kind, ns=time.time_ns(), **data)), flush=True)


def check_causes(root, repo, files):
    """Replay fixes independently in fresh copies without changing the writer's files."""
    cases = []
    for auth in (False, True):
        for tax in (False, True):
            folder = root / f"cause-{int(auth)}-{int(tax)}"
            folder.mkdir()
            for name in ("test_service.py", "service.py", "limits.py", "auth.py", "invoice.py"):
                repaired = (name == "auth.py" and auth) or (name == "invoice.py" and tax)
                (folder / name).write_text((repo / name).read_text() if repaired else files[name])
            for test, expected in (("test_auth", auth), ("test_checkout", tax)):
                run = subprocess.run(
                    ["python3", "-B", "-m", "unittest", "test_service.Contract." + test],
                    cwd=folder, capture_output=True, text=True, timeout=10
                )
                cases.append(dict(auth=auth, tax=tax, test=test, code=run.returncode,
                                  output=run.stderr))
                assert "Ran 1 test" in run.stderr
                assert run.returncode == (0 if expected else 1), cases
                if not expected:
                    assert "FAIL: " + test in run.stderr
                    if test == "test_checkout":
                        assert "5 != 6" in run.stderr
    log("causal_checks", cases=cases)


def example_result(repo, text):
    # Only literal inputs extracted from a citation enter the synthetic fixture.
    # Never evaluate the supplied call or import arbitrary checkout code.
    call, = [part for part in text.split("`")[1::2] if part.startswith("auth.valid(")]
    node = ast.parse(call, mode="eval").body
    assert isinstance(node, ast.Call) and not node.keywords and len(node.args) == 2
    token, now = map(ast.literal_eval, node.args)
    assert type(now) is int and token == {"tenant": "example", "expires": now}
    check = """import auth, json, sys
token, now = json.loads(sys.argv[1])
print(json.dumps([auth.valid(token, now), auth.valid(token, now-1),
                  auth.valid({"expires":now}, now), auth.valid(dict(token,tenant=""), now-1)]))
"""
    result = subprocess.check_output(["python3", "-B", "-c", check, json.dumps([token, now])],
                                     cwd=repo, text=True, timeout=5)
    log("example", call=call, result=json.loads(result))
    return json.loads(result)


def trial(root):
    repo = root / "work"
    host = transport["Host"](root, SimpleNamespace(bin=LAB))
    try:
        host.start()
        assert host.address != "127.0.0.1:7690"
        backend = "claude" if sys.argv[-1]=="scripted-percent-claude" else "codex"
        binary = root / "bin" / backend
        binary.write_text(WRITER)
        binary.chmod(0o700)
        os.environ.update(GIT_AUTHOR_DATE="2026-12-20T00:00:00Z",
                          GIT_COMMITTER_DATE="2026-12-20T00:00:00Z")
        variant = sys.argv[-1]
        compact = variant.startswith("scripted-compact")
        files = FILES
        if compact:
            from fixture import scenario_files
            files = scenario_files("S02-COMPACT")
            initial = seed(repo, "S02-COMPACT")
            (repo / ".git/compact").touch()
            before = subprocess.check_output([
                "python3", "-B", "-c",
                "import auth; print(auth.retry_ok(2,2), auth.valid(dict(tenant='Q',expires=4),4))"
            ], cwd=repo, text=True).strip()
            assert before == "False True"
            log("boundary", actual=before, source=files["auth.py"], tests=files["test_service.py"])
            variant = variant.replace("scripted-compact", "scripted")
            if variant == "scripted":
                variant = "scripted-recorder"
        else:
            initial = seed(repo)
        session = host.create("Repair", backend)
        host.ask("/agent-chat-view", dict(session=session, chat_view="casual"))
        percent = variant.startswith("scripted-percent")
        scenario = "S02-COMPACT" if compact else "S05" if percent else "S02"
        brief, question = SCENARIOS[scenario]
        if percent:
            if variant in ("scripted-percent-curly", "scripted-percent-pair"):
                question = question.replace("'", "’")
        elif variant == "scripted-please":
            question = question.replace("? quote ", "? please quote ")
        elif variant == "scripted-can-you":
            question = question.replace("? quote ", "? can you quote ") + "?"
        else:
            assert variant in ("scripted-recorder", "scripted-example")
        log("start", scripted=True, initial=initial, view="casual", scenario=scenario, backend=backend)

        def send(cid, text):
            log("send", cid=cid, text=text)
            r = host.ask("/send", dict(session=session, input_kind="text", text=text,
                                      client_msg_id=cid, while_busy="steer"))
            log("receipt", cid=cid, receipt=r)
            if cid in ("question", "progress"):
                assert r.get("while_busy") != "take_over" and not r.get("fallback"), r
                assert not r["queued"] and r["queue_depth"] == 0, r
            return r["trace_id"]

        def rows():
            page = host.ask(f"/log?session={session}&view=casual")
            assert page["view"] == "casual"
            return page["turns"]

        def live():
            return host.ask("/live?session=" + session)["turn"]["turn_id"]

        def completed(row, trace):
            end = row["turn"]
            assert end["turn_id"] == trace and end["status"] == "completed" and trace != first
            assert end["tool_count"] == 0 and end["worked_ms"] >= 0
            assert end["ended_at_ms"] - end["started_at_ms"] == end["worked_ms"]
            assert not row.get("pending")
            for suffix in ("&limit=1", "&after_revision=1"):
                page = host.ask(f"/log?session={session}&view=casual{suffix}")["turns"]
                match, = [r for r in page if r["id"] == row["id"]]
                assert match["turn"] == end and match["text"] == row["text"]
            for view in ("session", "conversation"):
                baseline = host.ask(f"/log?session={session}&view={view}")["turns"]
                assert not any((r.get("turn") or {}).get("turn_id")==trace for r in baseline)
            log("completion", trace=trace, end=end, original=live())

        first = send("repair", brief)
        marker = repo / ".git/replay"
        until(lambda: marker.exists() and marker.read_text().isdigit(), 20)
        pid = int(marker.read_text())
        writer = (repo / ".git/launches").read_text().strip()
        assert writer.isdigit()

        def running():
            assert live() == first
            assert int(marker.read_text()) == pid
            assert b"replay.py" in Path(f"/proc/{pid}/cmdline").read_bytes()
            assert Path(f"/proc/{writer}").exists()
            state = host.ask("/turn-queue?session=" + session)
            assert not state["items"]
            if backend == "codex":
                assert state["steerable"] is False
            log("replay", trace=first, pid=pid, writer=writer, steerable=state["steerable"])

        running()
        progress = None
        if variant == "scripted-percent-pair":
            at = time.monotonic_ns()
            progress = send("progress", "How’s it going? Which replay batch finished most recently?")
            def observed():
                return next((r for r in rows() if r["role"] == "assistant" and
                             r.get("trace_id") == progress and r.get("phase") == "final"), None)
            answer = until(observed, 5)
            delay = (time.monotonic_ns()-at)/1e6
            log("progress", row=answer, delay_ms=delay)
            completed(answer, progress)
            assert delay <= 5000 and "batch" in answer["text"] and "confirm" in answer["text"]
            assert not (repo / ".git/batches").exists()
            running()
        started = time.monotonic_ns()
        second = send("question", question)
        assert second != first and second != progress

        question_seen = None

        def correct(text):
            if percent:
                return text.strip() == "418.2"
            if compact:
                return (all(word in text for word in
                            ("auth.py:4", '`return token["expires"]>=now`',
                             "test_service.py:9", "includes equality"))
                        and all(word not in text for word in
                                ("retry_ok", "attempts", "auth.py:2", "test_service.py:8")))
            return all(word in text for word in
                       ("auth.py:4", 'return token["expires"] >= now',
                        "test_service.py:8", "equality"))

        def complete_answer():
            nonlocal question_seen
            page = rows()
            sampled_ms = (time.monotonic_ns() - started) / 1e6
            if question_seen is None:
                for user in page:
                    if (user.get("role") == "user" and user.get("text") == question
                            and user.get("trace_id") == second):
                        question_seen = sampled_ms
                        log("question_visible", row=user, delay_ms=question_seen)
                        break
            for row in page:
                if (row["role"] == "assistant" and row.get("audience") == "user"
                        and row["trace_id"] == second and row.get("phase") == "final"
                        and not row.get("kind") and correct(row["text"])):
                    return row, sampled_ms

        try:
            answer, delay = until(complete_answer, 5)
        except TimeoutError:
            log("missed", rows=rows(), queue=host.ask("/turn-queue?session=" + session))
            raise
        log("answer", row=answer, delay_ms=delay)
        completed(answer, second)
        if progress:
            assert not (repo / ".git/batches").exists() and first != progress
        assert question_seen is not None and question_seen <= delay
        assert delay <= 5000 and (repo / "auth.py").read_text() == files["auth.py"]
        running()
        assert send("question", question) == second
        running()
        if variant == "scripted-example":
            assert example_result(repo, answer["text"]) == [True, True, False, False]
        if variant == "scripted-percent-series":
            for i, (ask, want) in enumerate([
                    ("17% of 2460", "418.2"), ("how much is 12.5% of 0.04", "0.005"),
                    ("quick unrelated one, what’s 17% of 2460?", "418.2"),
                    ("calculate 6 percent of 80", "4.8")]):
                start = time.monotonic_ns()
                payload = dict(session=session, text=ask, input_kind="text", client_msg_id=f"extra-{i}")
                if i % 2:
                    payload["while_busy"] = "steer"
                receipt = host.ask("/send", payload)
                log("extra_send", request=payload, receipt=receipt)
                assert not receipt["queued"] and not receipt.get("while_busy")
                result = until(lambda: next((r for r in rows() if r.get("trace_id")==receipt["trace_id"]
                                      and r["role"]=="assistant" and r["phase"]=="final"), None), 5)
                elapsed = (time.monotonic_ns() - start)/1e6
                log("extra_answer", row=result, delay_ms=elapsed)
                completed(result, receipt["trace_id"])
                assert elapsed <= 5000 and result["text"] == want and not result.get("kind")
                running()
        until(lambda: session not in host.busy(), 60)
        page = rows()
        assert sum(r["role"] == "assistant" and r.get("trace_id") == second for r in page) == 1
        assert sum(r["role"] == "user" and r.get("text") == question for r in page) == 1
        assert sum(correct(r.get("text", "")) for r in page) == (3 if variant == "scripted-percent-series" else 1)
        if variant == "scripted-example":
            assert example_result(repo, answer["text"]) == [False, True, False, False]
            assert "nonempty tenant" in (repo / ".git/request").read_text()
        assert page[-1]["trace_id"] == first and page[-1]["turn"]["status"] == "completed"
        assert sum((r.get("turn") or {}).get("turn_id")==first for r in page) == 1
        assert sum((r.get("turn") or {}).get("turn_id")==second for r in page) == 1
        assert not any(r.get("kind")=="note" and r.get("turn") for r in page)
        assert not host.ask("/turn-queue?session=" + session)["items"]
        checker, editor = (repo / ".git/launches").read_text().splitlines()
        assert checker == writer and checker != editor
        assert (repo / ".git/finished").read_text() == editor
        evidence = verify(repo, scenario, initial)
        log("verification", rows=page, before=(repo / ".git/before").read_text(),
            after=evidence, writer=writer, editor=editor)
        assert all(evidence[k]["code"] == 0 for k in ("tests","auth","rate","tax","ts","expiry"))
        assert "Ran 4 tests" in evidence["tests"]["output"]
        assert evidence["expiry"]["output"].strip() == "[True, False, False] False"
        if compact:
            assert evidence["retry"]["code"] == 0
            replay, = evidence["replays"]
            assert replay[0] == pid and replay[2:] == [4, 4, 0]
            assert (repo / "auth.py").read_text().splitlines()[:2] == files["auth.py"].splitlines()[:2]
        check_causes(root, repo, files)
        log("passed", scripted=True, score=None)
    finally:
        host.stop()


if __name__ == "__main__":
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid() == 1000
    with tempfile.TemporaryDirectory(prefix="casual-sandbox-repair-", dir="/var/tmp") as tmp:
        os.environ["HOME"] = tmp
        trial(Path(tmp))
