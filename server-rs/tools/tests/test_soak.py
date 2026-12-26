"""tools/soak: a run that was stopped goes on without repeating or losing a round, and its report never
passes on what it did not prove."""
import argparse
import http.server
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
from pathlib import Path
import subprocess
import sys
import threading

import pytest

SOAK = Path(__file__).resolve().parents[1] / "soak"
AT = 1_790_000_000_000


@pytest.fixture
def soak(monkeypatch):
    monkeypatch.setattr(sys, "dont_write_bytecode", True)
    loader = SourceFileLoader("soak_tool", str(SOAK))
    module = module_from_spec(spec_from_loader("soak_tool", loader))
    loader.exec_module(module)
    monkeypatch.setattr(module.time, "sleep", lambda _seconds: None)
    monkeypatch.setattr(module, "up_since", lambda: "then")
    return module


def written(path, *lines):
    path.write_text("".join(json.dumps(line) + "\n" for line in lines))
    return path


def a_round(n, outcome="ok", **more):
    return {"at": AT + n, "run": "r", "n": n, "message_id": f"u-soak-r-{n}", "outcome": outcome, **more}


def report(tmp_path, *lines):
    evidence = written(tmp_path / "evidence.jsonl", *lines)
    return subprocess.run([sys.executable, str(SOAK), "report", "--evidence", str(evidence)],
                          capture_output=True, text=True, timeout=30)


@pytest.mark.parametrize("code, lines", [
    (0, [a_round(1)]),
    (0, [a_round(1, "no_end_in_time"), {"kind": "late_end", "run": "r", "of_round": 1, "outcome": "ok"}]),
    (2, [a_round(1), a_round(2, "lost")]),
    (2, [a_round(1), {"at": AT, "run": "r", "outcome": "audit", "messages": 1, "doubled": ["u-soak-r-1"], "ended_twice": []}]),
    (2, [a_round(1), {"at": AT, "run": "r", "outcome": "audit", "messages": 1, "doubled": [], "ended_twice": ["u-soak-r-1"]}]),
    (2, [a_round(1), {"at": AT, "kind": "restart_summary", "outcome": "host_did_not_come_back", "agents": 3}]),
    (2, [a_round(1), {"at": AT, "kind": "restart_summary", "outcome": "restart_failed", "agents": 3}]),
    # An exercise that could not begin says nothing against the Host.
    (0, [a_round(1), {"at": AT, "kind": "restart_summary", "outcome": "agent_not_made", "agents": 3}]),
    # Nothing was answered: no proof, and no pass.
    (1, [a_round(1, "host_unreachable"), a_round(2, "not_accepted")]),
])
def test_the_report_passes_only_what_was_proved(tmp_path, code, lines):
    ran = report(tmp_path, *lines)
    assert ran.returncode == code, ran.stdout + ran.stderr


def test_a_stopped_run_keeps_its_open_rounds_and_their_numbers(soak, tmp_path):
    evidence = written(
        tmp_path / "evidence.jsonl",
        {"kind": "sending", "run": "r", "n": 1, "message_id": "u-soak-r-1"}, a_round(1),
        {"kind": "sending", "run": "r", "n": 2, "message_id": "u-soak-r-2"}, a_round(2, "no_end_in_time"),
        {"kind": "sending", "run": "r", "n": 3, "message_id": "u-soak-r-3"}, a_round(3, "waiting_for_account"),
        {"kind": "late_end", "run": "r", "of_round": 3, "outcome": "ok"},
        {"kind": "sending", "run": "r", "n": 4, "message_id": "u-soak-r-4"})
    run_id, n, unended = soak.rounds_before(evidence)
    assert (run_id, n, [line["n"] for line in unended]) == ("r", 4, [2, 4])
    assert soak.rounds_before(tmp_path / "none") == ("", 0, [])


@pytest.mark.parametrize("arrived, outcome", [(True, "ok"), (False, "never_sent")])
def test_the_round_a_run_was_stopped_in_is_looked_up_and_not_sent_again(soak, tmp_path, monkeypatch, arrived, outcome):
    evidence = written(tmp_path / "evidence.jsonl", a_round(1),
                       {"kind": "sending", "run": "r", "n": 2, "message_id": "u-soak-r-2"})
    log = []

    def said(n):
        return [{"id": f"u-soak-r-{n}", "role": "user"},
                {"role": "assistant", "text": f"ack {n}", "turn": {"status": "completed"}}]

    if arrived:
        log += said(2)
    sent = []

    def ask(_self, method, path, body=None, timeout=30):
        if path == "/send":
            # Its round is on record before the Host has the message.
            assert json.loads(evidence.read_text().splitlines()[-1])["kind"] == "sending"
            sent.append(body["client_msg_id"])
            log.extend(said(3))
            return 200, {}
        return 200, {"turns": list(log), "has_more": False} if path.startswith("/log") else {"version": "test"}

    monkeypatch.setattr(soak.Host, "ask", ask)
    soak.run(argparse.Namespace(host="h", evidence=str(evidence), session="s", every=0, rounds=1,
                                turn_timeout=5, fresh_every=0))
    lines = [json.loads(line) for line in evidence.read_text().splitlines()]
    assert sent == ["soak-r-3"]
    assert [(line["of_round"], line["outcome"]) for line in lines if line.get("kind") == "late_end"] == [(2, outcome)]
    assert [line["outcome"] for line in lines if line.get("n") == 3 and "outcome" in line] == ["ok"]


def test_an_answer_cut_off_is_no_answer(soak):
    class Cut(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200 if self.path == "/ok" else 503)
            self.send_header("Content-Length", "100")
            self.end_headers()
            self.wfile.write(b"{")

        def log_message(self, *args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Cut)
    threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True).start()
    try:
        host = soak.Host(f"127.0.0.1:{server.server_address[1]}", "")
        assert host.ask("GET", "/ok")[0] == 0
        assert host.ask("GET", "/refused")[0] == 503
    finally:
        server.shutdown()
        server.server_close()


@pytest.mark.parametrize("ran_command, restarts, outcome", [(True, True, "held"), (False, True, "not_held"),
                                                            (True, False, "restart_timed_out")])
def test_a_restart_is_held_only_when_it_ended_and_the_commands_ran(soak, tmp_path, monkeypatch, ran_command, restarts, outcome):
    evidence, marks, asked = tmp_path / "evidence.jsonl", tmp_path / "restart-marks.txt", {}
    ups = iter(["before", "after", "after"])
    monkeypatch.setattr(soak, "up_since", lambda: next(ups))

    def ask(_self, method, path, body=None, timeout=30):
        if path == "/send":
            asked["id"], asked["word"] = f"u-{body['client_msg_id']}", "held 1"
            if ran_command:
                marks.write_text(f"mark-{body['client_msg_id'].removeprefix('restart-')} 1.0\n")
            return 200, {}
        if path.startswith("/log"):
            return 200, {"turns": [{"id": asked["id"], "role": "user"},
                                   {"role": "assistant", "text": asked["word"], "turn": {"status": "completed"}}]}
        if path == "/agents/snapshot":
            return 200, {"agents": [{"session": "restart-codex-1", "busy": True}] if asked else [{"session": "other"}]}
        return 200, {"version": "test"}

    def restarted(how, **_more):
        if not restarts:
            raise subprocess.TimeoutExpired(how, 300)
        return subprocess.CompletedProcess(how, 0, "", "")

    monkeypatch.setattr(soak.Host, "ask", ask)
    monkeypatch.setattr(soak.subprocess, "run", restarted)
    soak.restart(argparse.Namespace(
        unit="clarp-host.service", host="h", evidence=str(evidence), cwd=str(tmp_path), backend="codex", model="",
        agents=1, seconds=0, moment="accepted", stagger=0, settle=0, start_timeout=1, turn_timeout=1, by=""))
    last = json.loads(evidence.read_text().splitlines()[-1])
    assert (last["kind"], last["outcome"]) == ("restart_summary", outcome)
