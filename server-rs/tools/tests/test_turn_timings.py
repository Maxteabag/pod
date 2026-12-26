"""tools/turn-timings: a turn that did not run whole is no timing, and the disposable Host never outlives its run."""
import argparse
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

import pytest

TIMINGS = Path(__file__).resolve().parents[1] / "turn-timings"


@pytest.fixture
def timings(monkeypatch):
    monkeypatch.setattr(sys, "dont_write_bytecode", True)
    loader = SourceFileLoader("turn_timings", str(TIMINGS))
    module = module_from_spec(spec_from_loader("turn_timings", loader))
    loader.exec_module(module)
    return module


def ended(*kinds):
    return {"sent": {"status": 200}, "events": [{"type": "agent-state", "kind": kind} for kind in kinds]}


@pytest.mark.parametrize("case, found, why", [
    ("plain", ended("thinking", "done"), ""),
    ("plain", ended("thinking", "interrupted"), "a turn ended interrupted"),
    ("queued", ended("done", "failed"), "a turn ended failed"),
    ("stop", ended("thinking", "stopped"), ""),
    ("plain", ended("thinking"), "no turn ended in time"),
    ("stop", ended("thinking", "failed"), "a turn ended failed"),
    ("plain", {"sent": {"status": 503}, "events": []}, "the Host answered 503 to a message"),
    ("steer", {**ended("done"), "steer": {"status": 0}}, "the Host answered 0 to a message"),
])
def test_only_a_turn_that_ran_whole_is_a_timing(timings, case, found, why):
    assert timings.not_a_timing(case, found) == why


@pytest.mark.parametrize("kind, code", [("done", 0), ("interrupted", 1)])
def test_a_run_whose_turns_failed_shows_no_times_and_does_not_pass(timings, tmp_path, monkeypatch, kind, code):
    class Host:
        def __init__(self, root, bin_dir, _port):
            assert root.is_absolute() and bin_dir.is_absolute()
            self.proc, self.address, self.unowned = argparse.Namespace(pid=0), "", []

        def ask(self, _method, path, *_more, **_options):
            return 200, [] if path == "/peers" else {}

        def events_since(self, since, _session):
            return [(since, {"type": "agent-state", "kind": kind})]

        start = configure = remember = lambda self, *_: None
        stop = lambda self: []

    agent = argparse.Namespace(session="a", agent_id="a", wait_idle=lambda *_: True)
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(timings, "Host", Host)
    monkeypatch.setattr(timings, "make_agent", lambda *_: agent)
    monkeypatch.setitem(timings.RUNNERS, "plain", lambda *_: {"sent": {"status": 200}, "measures": {"end_to_end": 0.5}})
    for name in ("mentions", "live_claude_check", "live_claude_mtime"):
        monkeypatch.setattr(timings, name, lambda *_: {})
    for name in ("undo_mentions", "drop_claude_sessions", "login_links"):
        monkeypatch.setattr(timings, name, lambda *_: [])
    before = [signal.getsignal(one) for one in (signal.SIGTERM, signal.SIGHUP)]
    try:
        assert timings.run(argparse.Namespace(
            out="out", bin="bin", backends="codex", cases="plain", codex_lane=False, claude_lane=False, model=None,
            effort=None, rounds=1, port=0, keep_host=False, lane_settle=0)) == code
    finally:
        for one, was in zip((signal.SIGTERM, signal.SIGHUP), before):
            signal.signal(one, was)
    folder = next((tmp_path / "out").iterdir())
    shown = (folder / "summary.md").read_text()
    assert ("| plain | end_to_end | 0.50 |" in shown) == (code == 0)
    assert json.loads((folder / "timings.json").read_text())["backends"]["codex"]["cases"][0].get("error", "") == (
        "" if code == 0 else "a turn ended interrupted")


def test_every_kind_of_lane_is_seen(timings, tmp_path, monkeypatch):
    lines = {n: f"clarp-shim {kind} {tmp_path}/run/a{end}" for n, (kind, end) in enumerate(
        [("codex-goal-lane", "-cxg.sock"), ("claude-lane", "-cll.sock"), ("opencode-lane", "-ocl.sock")], 1)}
    monkeypatch.setattr(timings, "command_line", lambda pid: lines.get(pid, ""))
    monkeypatch.setattr(timings, "proc_stat", lambda pid: {"pid": pid, "name": "x", "ppid": 0, "pgid": pid})
    monkeypatch.setattr(timings, "lane_inspect", lambda _path: {})
    monkeypatch.setattr(timings.pathlib.Path, "iterdir", lambda _self: iter([Path(f"/proc/{pid}") for pid in lines]))
    assert [lane["pid"] for lane in timings.lanes(argparse.Namespace(root=tmp_path))] == [1, 2, 3]


@pytest.mark.parametrize("ending", [signal.SIGTERM, signal.SIGHUP])
def test_the_host_ends_with_a_run_that_is_ended(tmp_path, ending):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    # A stand-in Host that starts and never says where it listens.
    host = bin_dir / "clarp-host"
    host.write_text(f'#!/bin/sh\necho $$ > "{tmp_path}/pid.part"\nmv "{tmp_path}/pid.part" "{tmp_path}/pid"\nexec sleep 60\n')
    host.chmod(0o755)
    run = subprocess.Popen([sys.executable, "-B", str(TIMINGS), "run", "--bin", str(bin_dir), "--out", str(tmp_path / "out")],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env={**os.environ, "HOME": str(tmp_path)})
    try:
        deadline = time.monotonic() + 15
        while not (tmp_path / "pid").exists():
            assert time.monotonic() < deadline and run.poll() is None
            time.sleep(0.05)
        pid = int((tmp_path / "pid").read_text())
        run.send_signal(ending)
        assert run.wait(timeout=30) == 128 + ending
        assert not Path(f"/proc/{pid}").exists()
    finally:
        if run.poll() is None:
            run.kill()
            run.wait()
