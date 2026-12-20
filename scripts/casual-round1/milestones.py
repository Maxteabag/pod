"""Reuse the independent held replay. Audit the selected view, excluding acknowledgments."""
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace


def run(mode):
    assert Path("/.dockerenv").exists() and os.getuid() == 1000
    lab = Path("/opt/lab")
    driver = runpy.run_path(str(lab / "server-rs/tools/casual-lab/milestone.py"))
    # Track A withholds the entire repair request in the first invocation.
    original = 'if "First run python3 replay.py" not in active:'
    assert driver["PROVIDER"].count(original) == 1
    driver["run"].__globals__["PROVIDER"] = driver["PROVIDER"].replace(
        original, 'if (root/"result").exists():')
    driver["record"]("variant", mode=mode)
    driver["run"](SimpleNamespace(bin=lab, fixture=lab/"fixture.py", baseline=True,
        view=mode.rsplit("-", 1)[1] if mode.endswith(("-session", "-conversation")) else "casual",
        recover=mode.endswith(("-direct", "-wrapped")), quiet=mode.endswith("-quiet"),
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
    expected = mode.endswith(("-direct", "-wrapped"))
    checks = [len(held) == int(expected), len(final) == 2 * int(expected),
              all(n["trace_id"] == trace for n in final), held == final[:len(held)]]
    if expected:
        assert one("recovery")["tests"]["output"].strip().endswith("OK")
        checks.extend([notes("recovery") == final, bool(held) and "4 of 4 tests failed" in held[0]["text"],
                       bool(final) and "All 4 tests passed" in final[-1]["text"]])
    visible = {n["id"] for n in final}
    observed = [r for r in rows if r["event"] == "row" and r["row"]["id"] in visible]
    delay = (observed[0]["ns"] - outcome["ns"]) / 1e6 if observed else None
    checks.append(not expected or (delay is not None and 0 <= delay < 5000))
    print(json.dumps(dict(mode=mode, checks=checks, texts=[n["text"] for n in final],
                          delay_ms=delay, scripted=True, score=None)))
    assert all(checks)


if __name__ == "__main__":
    assert __debug__
    if sys.argv[1] == "--audit":
        audit(Path(sys.argv[2]))
    else:
        run(sys.argv[-1])
