"""Pod's programs that ask the Host themselves show it the turn they run in.

The Host knows an agent by its turn's proof. The token of the agents' tools says only that it is
some agent's, and for one that works for an organization that is not enough: its own file, job or
helper is refused it then. What a program of a turn is given is the proof itself or, where one
process runs turn after turn, a file that holds the newest one's.
"""

import http.server
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]
PUBLISHES = ROOT / "scripts/clarp-media-publish.py"
HELPS = ROOT / "skills/pod-sub-agents/scripts/sub_agent.py"
DETACHED = ROOT / "skills/pod-background-jobs/scripts/run_detached_job.sh"


@pytest.fixture
def host():
    """Answers as a Host does, and keeps what was asked of it."""
    asked = []

    class Answers(http.server.BaseHTTPRequestHandler):
        def heard(self):
            turn = self.headers.get("X-Clarp-Turn")
            asked.append((self.command, self.path, self.headers.get("Authorization"), turn))

        def do_POST(self):
            self.heard()
            self.rfile.read(int(self.headers.get("Content-Length") or 0))
            body = json.dumps({"markdown": "![a](clarp-media://asset/a)"}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            self.heard()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for event in (
                {"type": "agent-roster", "session": "helper", "kind": "helper-state"},
                {"type": "background-job-updated", "job_id": "build", "status": "cancelled"},
            ):
                self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Answers)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"127.0.0.1:{server.server_port}", asked
    server.shutdown()


@pytest.fixture(params=["itself", "in a file", "both", "none", "no proof"])
def turn(request, tmp_path):
    """What a turn gives its programs, and what they have to show of it."""
    kept = tmp_path / "turn.token"
    kept.write_text("1.the.newest\n" if request.param != "no proof" else "two words\n")
    itself, file = {"CLARP_PROVIDER_TURN": "1.the.turns"}, {"CLARP_PROVIDER_TURN_FILE": str(kept)}
    return {
        "itself": (itself, "1.the.turns"),
        "in a file": (file, "1.the.newest"),
        "both": (itself | file, "1.the.turns"),
        "none": ({"CLARP_PROVIDER_TURN_FILE": str(tmp_path / "gone")}, None),
        "no proof": (file, None),
    }[request.param]


def given(host, tmp_path, turn):
    """The environment of a program of a turn."""
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(tmp_path),
        "CLARP_HOST_ADDR": host,
        "CLARP_TOOL_TOKEN": "the-tools-token",
        **turn,
    }


def test_what_publishes_a_file_shows_whose_it_is(host, turn, tmp_path):
    (address, asked), (turn, shown) = host, turn
    picture = tmp_path / "a.png"
    picture.write_bytes(b"\x89PNG\r\n\x1a\n")
    command = [sys.executable, str(PUBLISHES), "--session", "ada", str(picture)]
    ran = subprocess.run(command, env=given(address, tmp_path, turn), capture_output=True,
                         text=True, timeout=30)
    assert ran.returncode == 0, ran.stderr
    assert asked == [("POST", "/media", "Bearer the-tools-token", shown)]


def test_what_waits_for_a_helper_shows_whose_it_is(host, turn, tmp_path, monkeypatch):
    (address, asked), (turn, shown) = host, turn
    for name in ("CLARP_PROVIDER_TURN", "CLARP_PROVIDER_TURN_FILE"):
        monkeypatch.delenv(name, raising=False)
    for name, value in given(address, tmp_path, turn).items():
        monkeypatch.setenv(name, value)
    monkeypatch.setenv("CLARP_SUB_AGENT_DIR", str(tmp_path))
    spec = importlib.util.spec_from_file_location("sub_agent_with_a_turn", HELPS)
    sub_agent = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(sub_agent)
    assert sub_agent._wait_helper_event("helper", 10)
    assert asked == [("GET", "/events?compact=1", "Bearer the-tools-token", shown)]


def test_what_waits_for_a_job_shows_whose_it_is(host, turn, tmp_path):
    """Its owner ends the job, and the worker hears of it at once."""
    (address, asked), (turn, shown) = host, turn
    tools = tmp_path / "tools"
    tools.mkdir()
    # No systemd: the worker is this test's then, and ends with what it started.
    for name in ("bash", "cat", "cut", "date", "dirname", "env", "grep", "head", "mkdir", "mktemp",
                 "mv", "nohup", "python3", "readlink", "rm", "sed", "seq", "setsid", "sleep",
                 "tail", "touch", "tr"):
        if found := shutil.which(name):
            (tools / name).symlink_to(found)
    reports = tools / "pod-agent-bg"
    reports.write_text("#!/bin/sh\n"
                       "case $2 in job-upsert) echo bg1:1:build ;; job-active) exit 1 ;; esac\n")
    reports.chmod(0o755)
    log = tmp_path / "build.log"
    command = [str(DETACHED), "--no-wake", "ada", "build", "worker", "The build", str(log), "--",
               "sleep", "60"]
    env = given(address, tmp_path, turn) | {"PATH": str(tools), "TMPDIR": str(tmp_path)}
    ran = subprocess.run(command, env=env, capture_output=True, text=True, timeout=30)
    assert ran.returncode == 0, ran.stderr
    until = time.monotonic() + 30
    ended = Path(f"{log}.exit")
    while not ended.exists() and time.monotonic() < until:
        time.sleep(0.1)
    assert ended.exists(), "the job went on"
    assert asked[0] == ("GET", "/events?compact=1", "Bearer the-tools-token", shown)
