"""Examine the actual prompt after a provider exits following an S13 checkout replay."""
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace


def run(mode):
    assert os.getuid() == 1000 and Path("/.dockerenv").exists()
    root = Path("/opt/lab")
    control = runpy.run_path(str(root / "server-rs/tools/casual-lab/interleaved.py"))
    # Keep the same recorder for the before and after trials. Audit both
    # saved prompts independently of the worker's scripted response.
    control["run"](SimpleNamespace(bin=root, fixture=root/"fixture.py", recovery=mode,
                                   alternate=False, feed=False, slow=False, baseline=True))


def audit(path):
    events = list(map(json.loads, path.read_text().splitlines()))

    def one(name):
        item, = [e for e in events if e["event"] == name]
        return item

    mode = one("start")["recovery"]
    outcome, = one("outcome")["rows"]
    check, continuation = one("inputs")["rows"]
    assert check["ns"] < outcome["ns"] < continuation["ns"]
    assert not check["reader"] and not continuation["reader"]
    sends = [e for e in events if e["event"] == "send"]
    assert len(sends) == 5 and all(e["replay_pid"] == outcome["pid"] for e in sends[1:])
    assert outcome["code"] == 1 and "FAILED (failures=4)" in outcome["stderr"]
    assert one("checkout")["dirty"] == "" and one("checkout")["initial"] == one("checkout")["head"]
    handoff = one("handoff")
    prompt = continuation["prompt"]
    assert prompt.count(sends[2]["text"]) == 1 and "Juniper" in prompt
    assert "Traceback" not in prompt and "AssertionError" not in prompt
    names = ["test_auth", "test_tax", "test_window", "test_checkout"]
    if mode == "reported":
        assert handoff["reported"] and not handoff["unknown"]
        assert "reuse this result" in prompt
        assert all(name in prompt and name in outcome["stderr"] for name in names)
    else:
        assert handoff["unknown"] and not handoff["reported"]
        assert not any(name in prompt for name in names)
        assert "existing output" in prompt
    return dict(scripted=True, mode=mode, replay_pid=outcome["pid"],
                verified_result=handoff["reported"], score=None)


if __name__ == "__main__":
    assert __debug__
    if len(sys.argv) == 3 and sys.argv[1] == "--audit":
        print(json.dumps(audit(Path(sys.argv[-1]))))
    else:
        run(sys.argv[-1].removeprefix("scripted-recovery-"))
