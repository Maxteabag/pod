"""Compare usage-limit suggestions on the real isolated Host. No model score."""
import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
from types import SimpleNamespace

from busy import CASES

LAB = Path("/opt/lab")
MODES = ("casual", "session", "conversation")
LIMIT = "Free usage exceeded, subscribe to Go"


def exercise(host, root, view, case, text, subject):
    reason = LIMIT if subject is not None else "scripted interruption"
    if case == "timed":
        reason += " · resets 11:59pm (Europe/Oslo)"
    (root / "bin/reason").write_text(reason)
    session = host.create(f"Quota{view}{case}", "opencode")
    host.ask("/agent-chat-view", dict(session=session, chat_view=view))
    receipt = host.ask("/send", dict(session=session, text=text, client_msg_id=case,
                                      input_kind="text", while_busy="steer"))

    def marker(projection):
        page = host.ask(f"/log?session={session}&view={projection}")
        return next((row for row in page["turns"] if row["id"] == "marker-u-" + case), None)

    transport["until"](lambda: not host.busy() and marker(view), 35)
    live = host.ask("/live?session=" + session)["turn"]
    rows = {v: marker(v) for v in (*MODES, "casual&limit=1")}
    print(json.dumps(dict(view=view, case=case, scripted=True, request_sha256=hashlib.sha256(text.encode()).hexdigest(), receipt=receipt,
                          live=live, rows=rows)), flush=True)
    assert live["status"] == "failed" and live["turn_id"] == receipt["trace_id"]
    assert rows["session"]["text"] == rows["conversation"]["text"]
    assert rows["casual"]["text"] == rows["casual&limit=1"]["text"]
    for row in rows.values():
        assert row["trace_id"] == receipt["trace_id"]
        assert row["error"]["message_id"] == "u-" + case
    errors = [(view, live["error"]), *((v, row["error"]) for v, row in rows.items())]
    checks = []
    for projection, error in errors:
        actions = {a["id"] for a in error["actions"]}
        if subject is not None:
            assert error["code"] == "usage_limit"
            assert {"switch_model", "copy_details"} <= actions
            if case == "timed":
                timed, = [a for a in error["actions"] if a["id"] == "retry_at"]
                checks.append(timed["at_ms"] == error["resets_at_ms"] == live["error"]["resets_at_ms"]
                              and "retry" not in actions)
            else:
                assert "retry_at" not in actions and "resets_at_ms" not in error
                checks.append(("retry" in actions) == (not projection.startswith("casual")))
        else:
            assert "retry" in actions and error["code"] != "usage_limit"
    if subject is not None:
        assert reason in live["error"]["detail"]
        answer = rows["casual"]["text"].lower()
        checks.append(answer.startswith("i've reached the usage limit.") and "reset" in answer
                      and subject.lower() in answer and "try again" not in answer)
        visible = rows["casual"]["text"]
        if case in ("plan", "juniper"):
            checks.append(visible == "I've reached the usage limit. I can resume the Juniper checkout migration plan when it resets.")
        if case == "words":
            quoted = visible.split("“",1)[1].split("”",1)[0]
            # A clipped phrase must be a complete prefix of the request.
            checks.append(quoted.endswith("…") and text.startswith(quoted[:-1] + " ")
                          and quoted.count("…") == 1)
        if case == "unbroken":
            checks.append("…" not in visible and "“" not in visible and text[:8] not in visible)
    return all(checks)


if __name__ == "__main__":
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid() == 1000
    control = runpy.run_path(str(LAB / "server-rs/tools/casual-lab/quota.py"))
    transport = control["lab"]
    with tempfile.TemporaryDirectory(prefix="casual-sandbox-quota-", dir="/var/tmp") as tmp:
        root = Path(tmp)
        host = transport["Host"](root, SimpleNamespace(bin=LAB))
        try:
            host.start()
            subprocess.run(["git", "init", "-q"], cwd=root / "work", check=True,
                           env={"HOME": str(root / "home"), "PATH": "/usr/bin:/bin"})
            binary = root / "bin/opencode"
            binary.write_text(control["PROVIDER"])
            binary.chmod(0o700)
            outcomes = {}
            for view in MODES:
                for case, text, subject in [*control["REQUESTS"],
                                            ("timed", "Inspect the sales report.", "sales report"),
                                            ("juniper", CASES["S13"][0][1], "Juniper checkout migration"),
                                            ("words", "Inspect the café inventory and highlight any inconsistencies " +
                                             "with the documentation before recommending any changes. " * 5, "café inventory"),
                                            ("unbroken", "ø" * 180, "")]:
                    if case == "plan":
                        subject = "Juniper checkout migration"
                    outcomes[f"{view}-{case}"] = exercise(host, root, view, case, text, subject)
            print(json.dumps(dict(checks=outcomes, score=None)), flush=True)
            assert all(outcomes.values())
        finally:
            host.stop()
