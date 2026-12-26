"""What the small tools beside the Host's sources say when something goes wrong: never a pass, never a crash."""
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys

import pytest

TOOLS = Path(__file__).resolve().parents[1]


def tool(name):
    loader = SourceFileLoader(name.replace("-", "_").replace("/", "_").removesuffix(".py"), str(TOOLS / name))
    module = module_from_spec(spec_from_loader(loader.name, loader))
    was, sys.dont_write_bytecode = sys.dont_write_bytecode, True
    try:
        loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = was
    return module


# -- test-shard ------------------------------------------------------------------------------------

def shard(tmp_path, place, script, share):
    binary = tmp_path / place / "tests-1234"
    binary.parent.mkdir(parents=True, exist_ok=True)
    binary.write_text("#!/bin/sh\n" + script)
    binary.chmod(0o755)
    return subprocess.run([str(TOOLS / "test-shard"), str(binary)], capture_output=True, text=True, timeout=30,
                          env={**os.environ, "TEST_SHARD": share})


LISTS = 'case "$*" in *--list*) printf "one: test\\ntwo: test\\nthree: test\\n" ;; *) echo "ran $*" ;; esac\n'


def test_each_test_is_in_one_share(tmp_path):
    ran = [shard(tmp_path, "debug/deps", LISTS, f"{n}/2").stdout.split() for n in (1, 2)]
    assert ran == [["ran", "--exact", "one", "three"], ["ran", "--exact", "two"]]


@pytest.mark.parametrize("share", ["1/2", "2/2"])
def test_a_binary_that_cannot_list_its_tests_fails_every_share(tmp_path, share):
    ran = shard(tmp_path, "debug/deps", "echo cannot start >&2; exit 127\n", share)
    assert ran.returncode == 127 and "did not list its tests" in ran.stderr


def test_a_documentation_test_that_ends_badly_on_purpose_runs_once(tmp_path):
    ran = [shard(tmp_path, "rustdoctest", "echo ran; exit 101\n", f"{n}/2") for n in (1, 2)]
    assert [(one.returncode, one.stdout) for one in ran] == [(101, "ran\n"), (0, "")]


# -- count-load ------------------------------------------------------------------------------------

def test_routes_are_found_in_every_folder_and_not_in_tests(tmp_path):
    for place, route in {"edge/app.rs": "/agents", "chip.rs": "/chip", "edge/app_tests.rs": "/stand-in",
                         "connector/tests.rs": "/provider", "calls/tests/far.rs": "/far"}.items():
        (tmp_path / place).parent.mkdir(parents=True, exist_ok=True)
        (tmp_path / place).write_text(f'Router::new().route("{route}", get(it))')
    found = {pattern.pattern for pattern, _methods in tool("count-load").routes_of(tmp_path)}
    assert found == {"^/agents/?$", "^/chip/?$"}


# -- gated-trees -----------------------------------------------------------------------------------

@pytest.mark.parametrize("changed, same", [("docs/a", True), ("server-rs/a", False), ("contract/a", False),
                                           ("org-rs/a", False), ("skills/a", False)])
def test_a_verdict_stands_only_while_all_it_was_built_from_is_the_same(tmp_path, changed, same):
    def git(*args):
        return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.com", *args], cwd=tmp_path,
                              capture_output=True, text=True, check=True, env={**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null"})

    git("init", "-q")
    for name in ("server-rs/a", "contract/a", "org-rs/a", "skills/a", "docs/a", ".github/workflows/server-rs.yml"):
        (tmp_path / name).parent.mkdir(parents=True, exist_ok=True)
        (tmp_path / name).write_text("one")
    script = tmp_path / "server-rs/tools/gated-trees"
    script.parent.mkdir()
    script.write_text((TOOLS / "gated-trees").read_text())
    git("add", "-A")
    git("commit", "-qm", "one")
    (tmp_path / changed).write_text("two")
    git("commit", "-qam", "two")
    ran = subprocess.run(["bash", str(script), "HEAD~1", "HEAD"], capture_output=True, text=True, timeout=30)
    assert (ran.returncode == 0) == same, ran.stdout + ran.stderr


# -- compare-settings ------------------------------------------------------------------------------

def test_a_long_option_is_restored_whole_on_the_janitor_the_host_names(monkeypatch):
    compare = tool("compare-settings")
    options = {"instructions": "keep it short, " * 20, "api_token": "hidden in the report"}
    db = sqlite3.connect(":memory:")
    db.execute("create table janitor_configs (template_id, options_json)")
    db.execute("insert into janitor_configs values ('labels', ?)", (json.dumps(options),))
    calls = []

    def janitor(*args):
        calls.append(args)
        return 0, {"enabled": True, "options": {"kept": 1}}

    monkeypatch.setattr(compare, "python_db", lambda: db)
    monkeypatch.setattr(compare, "janitor_tool", janitor)
    monkeypatch.setattr(compare, "rust", lambda *_: (200, {"janitors": [{"template_id": "labels", "session": "tidy-labels"}]}))
    compare.restore([("janitor option", "labels.instructions", json.dumps(options["instructions"])[:60], "missing"),
                     ("janitor option", "labels.api_token", "<hidden>", "missing"),
                     ("janitor", "labels", "off", "enabled")])
    configured = [json.loads(args[3])["options"] for args in calls if args[0] == "configure"]
    assert configured == [{"kept": 1, name: options[name]} for name in ("instructions", "api_token")]
    assert {args[1] for args in calls} == {"tidy-labels"}


def test_a_host_that_does_not_list_its_janitors_has_not_lost_them(monkeypatch):
    compare = tool("compare-settings")
    monkeypatch.setattr(compare, "rust", lambda *_: (503, {"error": "starting"}))
    with pytest.raises(SystemExit) as ended:
        compare.rust_janitors()
    assert ended.value.code == 2


# -- herald-eval -----------------------------------------------------------------------------------

def herald(tmp_path, monkeypatch, answer):
    """The whole run with a stand-in for the tool; its exit code and the rows it wrote."""
    run = tool("herald-eval/run_cases.py")
    claude = tmp_path / "claude"
    claude.write_text("#!/bin/sh\ncat > /dev/null\n" + answer)
    claude.chmod(0o755)
    out = tmp_path / "rows.jsonl"
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")
    monkeypatch.setattr(sys, "argv", ["run_cases.py", "--model", "m", "--runs", "1", "--out", str(out)])
    return run.main(), [json.loads(line) for line in out.read_text().splitlines()]


def test_a_model_that_loses_messages_does_not_pass(tmp_path, monkeypatch):
    code, rows = herald(tmp_path, monkeypatch, """echo '{"play": [], "dismiss": [], "deliver": false}'\n""")
    assert code == 1 and any(row["lost"] for row in rows)


def test_a_tool_that_fails_is_told_and_its_output_is_no_answer(tmp_path, monkeypatch, capsys):
    code, rows = herald(tmp_path, monkeypatch, """echo '{"play": [], "dismiss": [], "deliver": true}'; echo not signed in >&2; exit 1\n""")
    assert code == 2 and all(row["answer"] is None for row in rows)
    assert "exit 1: not signed in" in capsys.readouterr().err


def test_a_tool_that_hangs_costs_its_own_case_only(monkeypatch, capsys):
    run = tool("herald-eval/run_cases.py")

    def hangs(command, **how):
        raise subprocess.TimeoutExpired(command, how["timeout"])

    monkeypatch.setattr(run.subprocess, "run", hangs)
    assert run.asked_of(["claude"]) == ""
    assert "no answer within" in capsys.readouterr().err


# -- measure-wire, recordings ----------------------------------------------------------------------

def test_the_wire_measure_takes_no_token_as_an_argument():
    env = {name: value for name, value in os.environ.items() if name != "CLARP_HOST_TOKEN"}
    for args, given in ((["http://127.0.0.1:1", "a"], env), (["http://127.0.0.1:1", "secret", "a"], {**env, "CLARP_HOST_TOKEN": "t"})):
        ran = subprocess.run([sys.executable, "-B", str(TOOLS / "measure-wire.py"), "--remote", *args],
                             capture_output=True, text=True, timeout=30, env=given)
        assert ran.returncode == 1 and ran.stderr.startswith("usage: ")


def test_a_recording_is_written_whole_or_not_at_all(tmp_path, monkeypatch):
    recordings = tool("voice-lab/recordings.py")
    recordings.put(tmp_path / "a.wav", b"whole")
    with pytest.raises(FileExistsError):
        recordings.put(tmp_path / "a.wav", b"other")

    def stopped(*_args):
        raise KeyboardInterrupt

    monkeypatch.setattr(recordings.os, "link", stopped)
    with pytest.raises(KeyboardInterrupt):
        recordings.put(tmp_path / "b.wav", b"part")
    assert [(file.name, file.read_bytes()) for file in tmp_path.iterdir()] == [("a.wav", b"whole")]
