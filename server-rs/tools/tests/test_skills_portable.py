"""The shipped skills work on a machine that is not the one they were written on.

Each rule here was a defect seen on a real machine: a stock Mac (no `timeout`, no /proc, no
systemd, Python 3.9) and Ubuntu 22.04 (Python 3.10, no tomllib), both of which the installer accepts.
"""

import ast
import http.server
import importlib.util
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]
SKILLS = ROOT / "skills"
LAUNCHER = SKILLS / "pod-background-jobs/scripts/run_detached_job.sh"
SCRIPTS = sorted(SKILLS.glob("*/scripts/*.py"))
TEXTS = sorted(SKILLS.rglob("*.md")) + [SKILLS / "manifest.json"]


def load(name, relative):
    spec = importlib.util.spec_from_file_location(name, SKILLS / relative)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


# --- background jobs ---------------------------------------------------------------------------

class Events(http.server.BaseHTTPRequestHandler):
    """A Host whose event stream stays open and says nothing."""

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b": open\n\n")
        self.wfile.flush()
        self.server.over.wait(30)

    def log_message(self, *_):
        pass


@pytest.fixture
def host():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Events)
    server.daemon_threads = True
    server.over = threading.Event()
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"127.0.0.1:{server.server_port}"
    server.over.set()
    server.shutdown()


def plain_machine(tmp_path, *, active=0):
    """A PATH with the tools a stock Mac has too, and a pod-agent-bg that records its calls."""
    programs = tmp_path / "bin"
    programs.mkdir()
    for name in ("bash", "sh", "cat", "chmod", "cut", "date", "dirname", "env", "grep", "head", "mkdir",
                 "mktemp", "mv", "nohup", "readlink", "rm", "sed", "seq", "sleep", "tail", "tr", "wc"):
        (programs / name).symlink_to(shutil.which(name))
    (programs / "python3").symlink_to(sys.executable)
    calls = tmp_path / "calls"
    bg = programs / "pod-agent-bg"
    bg.write_text(f'#!/bin/sh\necho "$2" >> {calls}\n'
                  'case $2 in job-upsert) echo bg1:probe ;; '
                  f'job-active) exit {active} ;; esac\n')
    bg.chmod(0o755)
    return programs, calls


def launch(tmp_path, programs, host, command, **extra):
    log = tmp_path / "job.log"
    done = subprocess.run(
        ["/bin/bash", str(LAUNCHER), "--no-wake", "me", "job", "kind", "title", str(log), "--",
         "/bin/sh", "-c", command],
        env={"PATH": str(programs), "HOME": str(tmp_path), "CLARP_HOST_ADDR": host,
             "CLARP_TOOL_TOKEN": "t", **extra},
        capture_output=True, text=True, timeout=60)
    return done, log


def ended(path, seconds):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if path.exists() and path.read_text().strip():
            return path.read_text().strip()
        time.sleep(0.1)
    return None


def test_a_job_starts_waits_quietly_and_ends_without_gnu_or_systemd_tools(tmp_path, host):
    programs, calls = plain_machine(tmp_path)
    done, log = launch(tmp_path, programs, host, "echo began; sleep 3; echo ended; exit 7")
    assert done.returncode == 0, done.stderr
    assert ended(Path(f"{log}.exit"), 15) == "7"
    assert log.read_text().split() == ["began", "ended"]
    until = time.monotonic() + 5
    while "job-fail" not in calls.read_text() and time.monotonic() < until:
        time.sleep(0.1)
    said = calls.read_text().split()
    assert said.count("job-fail") == 1
    # The event stream was open all along: nothing was due, so nothing was asked.
    assert said.count("job-active") == 0


def test_the_wait_does_not_depend_on_proc():
    # Without /proc every look at the command said it had ended, and the loop asked the Host
    # again at once: 86 calls in a job of six seconds, on a Mac.
    assert "/proc" not in LAUNCHER.read_text()


def test_a_registration_the_host_does_not_answer_is_given_up(tmp_path, host):
    programs, _ = plain_machine(tmp_path)
    (programs / "pod-agent-bg").write_text("#!/bin/sh\nexec sleep 30\n")
    began = time.monotonic()
    done, _ = launch(tmp_path, programs, host, "true", CLARP_JOB_REGISTER_WAIT="1")
    assert done.returncode == 1
    assert "did not answer within 1 s" in done.stderr
    assert time.monotonic() - began < 15


def test_the_limit_holds_for_a_helper_that_runs_another_program(tmp_path, host):
    programs, _ = plain_machine(tmp_path)
    (programs / "pod-agent-bg").write_text("#!/bin/sh\nsleep 12\necho never\n")
    began = time.monotonic()
    done, _ = launch(tmp_path, programs, host, "true", CLARP_JOB_REGISTER_WAIT="1")
    assert "did not answer within 1 s" in done.stderr
    assert time.monotonic() - began < 8


def test_a_cancelled_job_stops_its_command(tmp_path, host):
    programs, _ = plain_machine(tmp_path, active=1)
    done, log = launch(tmp_path, programs, host, "sleep 60", CLARP_JOB_HEARTBEAT_SEC="1")
    assert done.returncode == 0, done.stderr
    assert ended(Path(f"{log}.exit"), 15) not in (None, "0")


# --- Python ------------------------------------------------------------------------------------

@pytest.mark.parametrize("name", ["pod-status-fork/scripts/status_fork.py",
                                  "pod-status-fork/scripts/rust_host.py",
                                  "pod-status-fork/scripts/guard_controls.py",
                                  "pod-adopt/scripts/adopt_session.py"])
def test_a_script_starts_on_a_python_without_tomllib(name):
    run = ("import runpy, sys\nfor gone in ('tomllib', 'tomli'): sys.modules[gone] = None\n"
           f"sys.argv = ['x', '--help']\nsys.path.insert(0, {str((SKILLS / name).parent)!r})\n"
           f"runpy.run_path({str(SKILLS / name)!r}, run_name='__main__')")
    done = subprocess.run([sys.executable, "-c", run], capture_output=True, text=True, timeout=30)
    assert done.returncode == 0, done.stderr[-400:]


@pytest.mark.parametrize("skill", ["pod-status-fork", "pod-adopt"])
def test_the_small_toml_reader_reads_what_the_installer_writes(skill, tmp_path):
    read = load("small_toml_" + skill.replace("-", "_"), f"{skill}/scripts/small_toml.py").loads
    text = ('kind = "x"  # a note\n[server]\nbind_addr = "127.0.0.1"\nport = 7_690\n'
            'auth_token = "a#b\\"c"\non = true\n\n[model_providers.own]\nname = "Own"\n'
            '[model_providers."my.own"]\nname = \'lit\\eral\'\n')
    assert read(text) == {
        "kind": "x", "server": {"bind_addr": "127.0.0.1", "port": 7690, "auth_token": 'a#b"c', "on": True},
        "model_providers": {"own": {"name": "Own"}, "my.own": {"name": "lit\\eral"}}}


def test_the_small_toml_reader_leaves_out_what_it_cannot_read_and_refuses_what_is_no_toml():
    small = load("small_toml_under_test", "pod-status-fork/scripts/small_toml.py")
    lists = small.loads('[server]\nport = 1\nmany = [\n  "a",\n  "[server]",\n]\nafter = 2\n')
    assert lists == {"server": {"port": 1, "after": 2}}
    with pytest.raises(small.TOMLDecodeError):
        small.loads("[server\nport = 1\n")
    with pytest.raises(small.TOMLDecodeError):
        small.loads("just words\n")


def test_the_two_copies_of_the_toml_reader_are_one():
    one, other = (SKILLS / s / "scripts/small_toml.py" for s in ("pod-status-fork", "pod-adopt"))
    assert one.read_bytes() == other.read_bytes()


@pytest.mark.parametrize("path", SCRIPTS, ids=lambda p: p.name)
def test_a_union_in_an_annotation_is_not_evaluated(path):
    """`dict | None` in a signature stops a Python before 3.10 unless annotations are deferred."""
    tree = ast.parse(path.read_text())
    deferred = any(isinstance(node, ast.ImportFrom) and node.module == "__future__"
                   and any(name.name == "annotations" for name in node.names) for node in tree.body)
    unions = []
    for node in ast.walk(tree):
        noted = [getattr(node, "annotation", None), getattr(node, "returns", None)]
        unions += [n.lineno for part in noted if part is not None for n in ast.walk(part)
                   if isinstance(n, ast.BinOp) and isinstance(n.op, ast.BitOr)]
    assert deferred or not unions


def test_implicit_mail_watch_resumes_once_across_the_default_account_change(tmp_path, monkeypatch):
    watcher = load("mail_state_upgrade", "pod-message-watch/scripts/watch_messages.py")
    monkeypatch.setattr(watcher, "state_default", lambda session, account, folder: str(tmp_path / (account or "default")))
    watcher.save_seen(str(tmp_path / "gmail"), {"old"})
    args = watcher.build_parser().parse_args(["himalaya", "--session", "demo"])
    assert watcher.initial_mail_state(args) == {"old"}
    watcher.save_seen(str(tmp_path / "default"), {"old", "new"})
    args.state = None
    assert watcher.initial_mail_state(args) == {"old", "new"}
    args.state, args.account = None, "work"
    assert watcher.initial_mail_state(args) == set()


@pytest.mark.parametrize("account", [None, "work"])
def test_email_watcher_respects_himalaya_default_and_explicit_account(tmp_path, account):
    watcher = load("mail_watcher", "pod-message-watch/scripts/watch_messages.py")
    cli = tmp_path / "himalaya"
    record = tmp_path / "calls"
    cli.write_text(f"#!/bin/sh\necho \"$@\" >> '{record}'\necho '[]'\n")
    cli.chmod(0o700)
    args = watcher.build_parser().parse_args([
        "himalaya", "--himalaya-bin", str(cli), "--session", "sample",
        *(["--account", account] if account else []),
    ])
    watcher.list_envelopes(args)
    watcher.read_email(args, "123")
    calls = record.read_text().splitlines()
    assert len(calls) == 2
    for call in calls:
        words = call.split()
        chosen = words[words.index("--account")+1] if "--account" in words else None
        assert chosen == account


def test_pdf_preflight_explains_missing_dependencies_without_a_download(tmp_path):
    script = SKILLS / "pod-documents/scripts/pdf_document.py"
    probe = subprocess.run([sys.executable, str(script), "check"], capture_output=True,
                           text=True, env={"PATH": str(tmp_path), "HOME": str(tmp_path)})
    assert probe.returncode == 1
    assert "uv" in probe.stderr
    assert "PDF" in probe.stderr


# --- status fork without systemd -----------------------------------------------------------------

def test_the_fork_finds_the_program_its_turn_was_given_where_there_is_no_systemd(tmp_path, monkeypatch):
    rust_host = load("rust_host_portable", "pod-status-fork/scripts/rust_host.py")
    program = tmp_path / "claude-of-the-host"
    program.write_text("#!/bin/sh\n")
    program.chmod(0o755)
    monkeypatch.setenv("PATH", str(tmp_path))
    monkeypatch.setenv("CLARP_CLAUDE_PROGRAM", str(program))
    monkeypatch.setenv("CLAUDE_CONFIG_DIR", "/its/home")
    monkeypatch.delenv("CODEX_HOME", raising=False)
    assert rust_host.program_for("claude") == (
        str(program), {"PATH": str(tmp_path), "CLAUDE_CONFIG_DIR": "/its/home"})
    monkeypatch.delenv("CLARP_CODEX_PROGRAM", raising=False)
    with pytest.raises(rust_host.HostError, match="codex"):
        rust_host.program_for("codex")


def test_a_systemd_that_does_not_answer_is_still_refused(tmp_path, monkeypatch):
    rust_host = load("rust_host_portable", "pod-status-fork/scripts/rust_host.py")
    (tmp_path / "systemctl").write_text("#!/bin/sh\nexit 1\n")
    (tmp_path / "systemctl").chmod(0o755)
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")
    monkeypatch.setenv("CLARP_CLAUDE_PROGRAM", "/bin/sh")
    with pytest.raises(rust_host.HostError, match="configuration"):
        rust_host.program_for("claude")


# --- private messages ----------------------------------------------------------------------------

@pytest.mark.parametrize("before", [None, 0o644])
def test_the_message_log_is_its_owners_alone(tmp_path, before):
    watch = load("watch_messages_under_test", "pod-message-watch/scripts/watch_messages.py")
    log = tmp_path / "payloads.log"
    if before:
        log.write_text("")
        log.chmod(before)
    handler = type("Handler", (watch.WhatsappHandler,), {
        "log_path": str(log), "log_message": lambda *_: None})
    server = http.server.HTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    umask = os.umask(0o022)
    try:
        body = json.dumps({"chat_jid": "a@b", "text": "private", "from_me": True}).encode()
        urllib.request.urlopen(f"http://127.0.0.1:{server.server_port}/", data=body, timeout=10)
    finally:
        os.umask(umask)
        server.shutdown()
    assert "private" in log.read_text()
    assert stat.S_IMODE(log.stat().st_mode) == 0o600


@pytest.mark.parametrize("kind", ["device", "link"])
def test_the_message_log_may_be_a_device_or_a_link(tmp_path, kind):
    watch = load("watch_messages_under_test", "pod-message-watch/scripts/watch_messages.py")
    kept = tmp_path / "kept.log"
    path = Path(os.devnull)
    if kind == "link":
        path = tmp_path / "link.log"
        path.symlink_to(kept)
    before = os.stat(os.devnull).st_mode
    with watch.open_private(str(path)) as log:
        log.write("x\n")
    assert os.stat(os.devnull).st_mode == before
    assert kind == "device" or stat.S_IMODE(kept.stat().st_mode) == 0o600


# --- what the skills say -------------------------------------------------------------------------

DECISION = re.compile(r"\bdecision-[0-9a-f]{24}\b")
# Whose things a description may name; any other capitalised possessive is a person's.
THINGS = {"Pod", "Host", "Claude", "Codex", "Grok", "Antigravity", "Apple", "Google"}


@pytest.mark.parametrize("path", TEXTS, ids=lambda p: str(p.relative_to(SKILLS)))
def test_a_skill_cites_no_private_decision(path):
    assert DECISION.findall(path.read_text()) == []


def test_a_description_speaks_of_the_user_and_names_no_person():
    said = {item["id"]: item["description"]
            for item in json.loads((SKILLS / "manifest.json").read_text())["skills"]}
    for path in SKILLS.glob("*/SKILL.md"):
        said[str(path.relative_to(SKILLS))] = re.search(r"^description: (.*)$", path.read_text(), re.M).group(1)
    named = {where: names for where, text in said.items()
             if (names := set(re.findall(r"\b([A-Z][a-z]+)'s\b", text)) - THINGS)}
    assert named == {}


def test_a_link_in_a_skill_leads_to_a_file_that_ships_with_it():
    lost = []
    for path in SKILLS.rglob("*.md"):
        for link in re.findall(r"\]\(([^)#\s]+)", path.read_text()):
            if "://" in link or link.startswith(("mailto:", "clarp", "/")):
                continue
            target = (path.parent / link).resolve()
            if not target.exists() or SKILLS not in target.parents:
                lost.append(f"{path.relative_to(SKILLS)}: {link}")
    assert lost == []


def test_a_skill_named_in_another_ships_too():
    ships = {item["id"] for item in json.loads((SKILLS / "manifest.json").read_text())["skills"]}
    assert ships == {path.parent.name for path in SKILLS.glob("*/SKILL.md")}
    named = re.compile(r"(?:[Ss]ee|skill)\s+`(pod-[a-z-]+)`|`(pod-[a-z-]+)`\s+skill|\.\./(pod-[a-z-]+)/SKILL\.md")
    lost = {(str(p.relative_to(SKILLS)), name) for p in SKILLS.rglob("*.md")
            for found in named.findall(p.read_text()) for name in found if name}
    assert {(where, name) for where, name in lost if name not in ships} == set()


def test_no_skill_teaches_a_command_the_installer_ships_as_a_stub():
    installer = (ROOT / "server-rs/tools/install-host").read_text()
    stubs = re.search(r"^stub_suffixes=\(([^)]*)\)", installer, re.M).group(1).split()
    taught = re.compile(r"\b(?:pod|clarp)-(?:" + "|".join(map(re.escape, stubs)) + r")\b")
    assert stubs
    assert [str(p.relative_to(SKILLS)) for p in SKILLS.rglob("*.md") if taught.search(p.read_text())] == []


def test_no_skill_runs_a_program_that_is_only_in_a_checkout():
    run = re.compile(r"python3 (?:server-rs|desktop-rs)/")
    assert [str(p.relative_to(SKILLS)) for p in SKILLS.rglob("*.md") if run.search(p.read_text())] == []


def test_a_schedule_in_a_skill_is_one_the_host_takes_and_says_its_clock():
    field = r"(?:\*|\d+(?:-\d+)?)(?:/\d+)?(?:,(?:\*|\d+(?:-\d+)?)(?:/\d+)?)*"
    taken = re.compile(rf"@(?:hourly|daily|midnight|weekly|monthly)|{field}(?: {field}){{4}}")
    shown = [(p, cron) for p in SKILLS.rglob("*.md") for cron in re.findall(r'--cron "([^"]*)"', p.read_text())]
    assert shown
    assert [f"{p.relative_to(SKILLS)}: {cron}" for p, cron in shown if not taken.fullmatch(cron)] == []
    assert all("UTC" in p.read_text() for p, _ in shown)


def test_the_browser_handoff_says_which_program_it_needs():
    items = {item["id"]: item for item in json.loads((SKILLS / "manifest.json").read_text())["skills"]}
    assert items["pod-browser-handoff"].get("requires") == ["wayvnc or x11vnc"]


def test_pdf_preflight_uses_the_interpreter_selected_by_uv(tmp_path):
    script = SKILLS / "pod-documents/scripts/pdf_document.py"
    python = tmp_path / "selected-python"
    seen = tmp_path / "checked"
    python.write_text(f"#!/bin/sh\necho checked > '{seen}'\nexit 1\n")
    uv = tmp_path / "uv"
    uv.write_text(f"#!/bin/sh\necho '{python}'\n")
    for path in (uv, python):
        path.chmod(0o700)
    probe = subprocess.run([sys.executable, str(script), "check"], capture_output=True,
                           text=True, env={"PATH": str(tmp_path), "HOME": str(tmp_path)})
    assert seen.is_file(), "Pango must load in the interpreter selected by uv"
    assert probe.returncode == 1
    assert "Pango" in probe.stderr


def launchd_machine(tmp_path):
    programs, calls = plain_machine(tmp_path)
    ctl = programs / "launchctl"
    ctl.write_text(f"""#!/bin/sh
echo "$@" >> '{tmp_path}/launches'
case $1 in
submit)
  shift
  output='{tmp_path}/stdout'
  while [ "$1" != -- ]; do
    if [ "$1" = -o ]; then output=$2; fi
    shift 2
  done
  shift
  env -i PATH='{programs}' HOME='{tmp_path}' "$@" </dev/null >"$output" 2>'{tmp_path}/stderr' &
  ;;
list) printf '123\\t0\\t%s\\n' clarp-sub-agent-sample ;;
remove) ;;
*) exit 2 ;;
esac
""")
    ctl.chmod(0o755)
    return programs, calls


def test_launchd_worker_keeps_directory_and_private_inputs(tmp_path, host, monkeypatch):
    programs, calls = launchd_machine(tmp_path)
    monkeypatch.chdir(tmp_path)
    done, log = launch(tmp_path, programs, host, 'echo "$PWD $PRIVATE"; exit 7',
                       PRIVATE="private-value", TMPDIR=str(tmp_path))
    assert done.returncode == 0, done.stderr
    assert ended(Path(f"{log}.exit"), 15) == "7"
    assert log.read_text().strip() == f"{tmp_path} private-value"
    args = (tmp_path / "launches").read_text()
    assert "submit -l " in args and "private-value" not in args and "$PRIVATE" not in args
    assert "job-upsert" in calls.read_text()
    assert not list(tmp_path.glob("clarp-job-args.*"))
    assert not list(tmp_path.glob("clarp-job-env.*"))


def test_launchd_helper_worker_status_stop_and_watch(tmp_path, monkeypatch, capsys):
    programs, calls = launchd_machine(tmp_path)
    for key in list(os.environ):
        if key.startswith(("POD_", "CLARP_", "CLAUDE_PWA_")):
            monkeypatch.delenv(key)
    for name, value in {"CLARP_SUB_AGENT_DIR": str(tmp_path / "runs"), "CLARP_SESSION": "parent",
                        "PATH": str(programs), "HOME": str(tmp_path),
                        "CLARP_TOOL_TOKEN": "private-value", "CLARP_PROVIDER_TURN": "private-turn"}.items():
        monkeypatch.setenv(name, value)
    sub = load("launchd_helper", "pod-sub-agents/scripts/sub_agent.py")
    cli = programs / "codex"
    cli.write_text('#!/bin/sh\ntest "$CLARP_TOOL_TOKEN" = private-value && test -z "$CLARP_PROVIDER_TURN" || exit 2\npwd\n')
    cli.chmod(0o755)
    prompt = tmp_path / "prompt"
    prompt.write_text("worker words")
    assert sub.main(["start", "sample", str(tmp_path), str(prompt), "--backend", "codex", "--model", "example"]) == 0
    assert ended(sub.DIR / "sample.exit", 10) == "0"
    assert str(tmp_path) in (sub.DIR / "sample.log").read_text()
    assert sub.main(["status", "sample"]) == 0
    assert "active" in capsys.readouterr().out
    assert sub.main(["stop", "sample"]) == 0
    admin = programs / "pod-admin"
    admin.write_text('#!/bin/sh\ntest "$CLARP_PROVIDER_TURN" = private-turn || exit 3\necho \'{"helper_state":"reported"}\'\n')
    admin.chmod(0o755)
    (sub.DIR / "watch.title").write_text("Watch this helper")
    sub._launch_watcher("watch", "helper", "parent")
    assert ended(sub.DIR / "watch.exit", 10) == "0"
    quoted = (tmp_path / "launches").read_text()
    assert "remove clarp-sub-agent-sample" in quoted
    assert "private-value" not in quoted and "private-turn" not in quoted and "worker words" not in quoted


def test_launchd_refusal_falls_back_with_visible_restart_warning(tmp_path, host):
    programs, calls = plain_machine(tmp_path)
    ctl = programs / "launchctl"
    ctl.write_text("#!/bin/sh\nexit 5\n")
    ctl.chmod(0o755)
    done, log = launch(tmp_path, programs, host, "echo one-run", TMPDIR=str(tmp_path))
    assert done.returncode == 0, done.stderr
    assert "NOT restart-safe" in done.stderr
    assert ended(Path(f"{log}.exit"), 15) == "0"
    assert log.read_text().strip() == "one-run"
    assert not list(tmp_path.glob("clarp-job-*"))


def test_launchd_failed_worker_removes_label_after_its_receipt(tmp_path, monkeypatch):
    programs, _ = launchd_machine(tmp_path)
    for key in list(os.environ):
        if key.startswith(("POD_", "CLARP_", "CLAUDE_PWA_")):
            monkeypatch.delenv(key)
    for key, value in {"CLARP_SUB_AGENT_DIR": str(tmp_path / "runs"), "CLARP_SESSION": "owner",
                       "PATH": str(programs), "HOME": str(tmp_path), "LANG": "C", "USER": "runner"}.items():
        monkeypatch.setenv(key, value)
    sub = load("launchd_failure", "pod-sub-agents/scripts/sub_agent.py")
    cli = programs / "codex"
    cli.write_text('#!/bin/sh\ntest "$USER" = runner && test "$LANG" = C || exit 9\nexit 7\n')
    cli.chmod(0o755)
    prompt = tmp_path / "prompt"
    prompt.write_text("worker words")
    assert sub.main(["start", "bad", str(tmp_path), str(prompt), "--backend", "codex", "--model", "example"]) == 0
    assert ended(sub.DIR / "bad.exit", 10) == "7"
    until = time.monotonic() + 5
    while "remove clarp-sub-agent-bad" not in (tmp_path / "launches").read_text():
        assert time.monotonic() < until, "failed service would restart"
        time.sleep(.05)
