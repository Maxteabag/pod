"""Reuse the independent held replay. Audit the selected view, excluding acknowledgments."""
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace


# Use the same commands, checkout and hold points with each provider protocol.
PROTOCOL = r'''
claude = pathlib.Path(__file__).name == "claude"
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)" if claude else "codex-cli 0.100.0")
    sys.exit()
root = pathlib.Path(__file__).parent
sid = next((sys.argv[sys.argv.index(k)+1] for k in ("--session-id","--resume") if k in sys.argv),"11111111-1111-4111-8111-111111111111")
prompt = json.loads(sys.stdin.readline())["message"]["content"][0]["text"] if claude else sys.stdin.read()
active = prompt.rsplit("--- End Clarp team context ---",1)[-1]
def write(**fields):
    print(json.dumps(fields), flush=True)
def emit(type,part):
    if type == "text":
        if claude:
            write(type="assistant",session_id=sid,message=dict(id="msg_"+part["id"],role="assistant",content=[part]))
            write(type="result",subtype="success",is_error=False,session_id=sid,result=part["text"],num_turns=1)
        else:
            write(type="item.completed",item=dict(id=part["id"],type="agent_message",text=part["text"]))
            write(type="turn.completed")
def event(key,command,status,output):
    running=status=="running"
    if claude:
        if running:
            write(type="assistant",session_id=sid,message=dict(id="msg_"+key,role="assistant",
                content=[dict(type="tool_use",id=key,name="Bash",input=dict(command=command))]))
        else:
            write(type="user",session_id=sid,message=dict(role="user",
                content=[dict(type="tool_result",tool_use_id=key,content=output,is_error=status=="error")]))
    else:
        item=dict(id=key,type="command_execution",command=command,status="in_progress" if running else "completed")
        if not running:
            item.update(aggregated_output=output,exit_code=int(status=="error"))
        write(type="item.started" if running else "item.completed",item=item)
if claude:
    write(type="system",subtype="init",session_id=sid)
else:
    write(type="thread.started",thread_id=sid)
'''


def protocol(driver, name):
    source = driver["run"].__globals__["PROVIDER"]
    body = source[:source.index('if "--version"')] + PROTOCOL + source[source.index('if (root/"result").exists():'):]
    compile(body, name, 'exec')
    transport = driver["lab"]

    class ProtocolHost(transport["Host"]):
        def create(self, title, backend):
            assert backend == "opencode"
            path = self.root / "bin" / name
            path.write_text(body)
            path.chmod(0o700)
            return super().create(title, name)
    transport["Host"] = ProtocolHost


def run(mode):
    assert Path("/.dockerenv").exists() and os.getuid() == 1000
    lab = Path("/opt/lab")
    driver = runpy.run_path(str(lab / "server-rs/tools/casual-lab/milestone.py"))
    # Track A withholds the entire repair request in the first invocation.
    original = 'if "First run python3 replay.py" not in active:'
    assert driver["PROVIDER"].count(original) == 1
    driver["run"].__globals__["PROVIDER"] = driver["PROVIDER"].replace(
        original, 'if (root/"result").exists():').replace(
            'sid = str(uuid.uuid4())', 'sid = "11111111-1111-4111-8111-111111111111"')
    if "-notice-" in mode:
        # Only the progress caveat comes from the historical answers. The
        # test results here must describe the actual disposable checkout.
        missing="Live progress notifications were unavailable because `pod-admin` was missing."
        unavailable="`pod-admin` isn't installed here, so I couldn't send you updates while I worked."
        summary="Test verification is incomplete." if mode.endswith("-truncated") else "All four tests passed."
        report=summary+"\n\n"+(unavailable if mode.endswith("-claude") else missing)+" Nothing is committed yet."
        provider=driver["run"].__globals__["PROVIDER"]
        old="'Scripted handoff after the check.'"
        assert provider.count(old)==1
        driver["run"].__globals__["PROVIDER"]=provider.replace(old,repr(report))
        transport=driver["lab"]
        class Observed(transport["Host"]):
            def stop(self):
                try:
                    if sys.exc_info()[0] is None:
                        views={v:self.ask('/log?session=watch&view='+v)['turns'][-1] for v in
                            ("session","conversation","casual&limit=1","casual&after_revision=1")}
                        driver["record"]("views",views=views,report=report,summary=summary)
                finally:
                    super().stop()
        transport["Host"]=Observed
    if mode.endswith(("-codex", "-claude")):
        protocol(driver, mode.rsplit("-", 1)[1])
    driver["record"]("variant", mode=mode)
    driver["run"](SimpleNamespace(bin=lab, fixture=lab/"fixture.py", baseline=True,
        view=mode.rsplit("-", 1)[1] if mode.endswith(("-session", "-conversation")) else "casual",
        recover=mode.endswith(("-direct", "-wrapped", "-codex", "-claude", "-success")), quiet=mode.endswith("-quiet"),
        wrapped=mode.endswith("-wrapped"), truncated=mode.endswith("-truncated")))


def audit(path):
    rows = list(map(json.loads, path.read_bytes().splitlines()))
    def one(event):
        row, = [r for r in rows if r["event"] == event]
        return row
    mode = one("variant")["mode"]
    trace = one("receipt")["receipt"]["trace_id"]
    def notes(event):
        return [r for r in one(event)["rows"] if r.get("kind") == "note"
                and not r["id"].startswith("casual-u-")]
    held, final = notes("held"), notes("final")
    outcome = one("result")["result"]
    assert "FAILED (failures=4)" in outcome["output"] and one("held")["busy"]
    assert one("final")["rows"][-1]["turn"]["status"] == "completed"
    expected = mode.endswith(("-direct", "-wrapped", "-codex", "-claude"))
    success_only = mode.endswith("-success")
    checks = [len(held) == int(expected), len(final) == 2 * int(expected) + int(success_only),
              all(n["trace_id"] == trace for n in final), held == final[:len(held)]]
    if expected:
        assert one("recovery")["tests"]["output"].strip().endswith("OK")
        checks.extend([notes("recovery") == final, bool(held) and "4 of 4 tests failed" in held[0]["text"],
                       bool(final) and "All 4 tests passed" in final[-1]["text"]])
    if success_only:
        assert one("send")["text"].endswith("Let me know when the tests pass.")
        checks.extend([notes("recovery") == final, bool(final) and "All 4 tests passed" in final[-1]["text"]])
    visible = {n["id"] for n in final}
    observed = [r for r in rows if r["event"] == "row" and r["row"]["id"] in visible]
    def delay_from(note, result):
        first = next((r for r in observed if r["row"]["id"] == note["id"]), None)
        return (first["ns"] - result["ns"]) / 1e6 if first else None
    delay = delay_from(held[0], outcome) if held else None
    recovery = delay_from(final[-1], one("recovery")["tests"]) if (expected or success_only) and final else None
    checks.append(not expected or (delay is not None and 0 <= delay < 5000))
    checks.append(not (expected or success_only) or (recovery is not None and 0 <= recovery < 5000))
    if "-notice-" in mode:
        sample=one("views")
        shown=one("final")["rows"][-1]
        checks.append(all(sample["views"][v]["text"]==sample["report"] for v in ("session","conversation")))
        checks.append(all(sample["views"][v]["text"]==shown["text"] for v in ("casual&limit=1","casual&after_revision=1")))
        checks.extend([shown["trace_id"]==trace, sample["summary"] in shown["text"], "Nothing is committed yet." in shown["text"]])
        checks.append("pod-admin" not in shown["text"] and "notifications were unavailable" not in shown["text"])
        checks.append(("couldn’t send" in shown["text"])==mode.endswith("-truncated"))
    print(json.dumps(dict(mode=mode, checks=checks, texts=[n["text"] for n in final],
                          delay_ms=delay, recovery_ms=recovery, scripted=True, score=None)))
    assert all(checks)


if __name__ == "__main__":
    assert __debug__
    if sys.argv[1] == "--audit":
        audit(Path(sys.argv[2]))
    else:
        run(sys.argv[-1])
