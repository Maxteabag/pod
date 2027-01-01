#!/usr/bin/env python3
"""Paired subscription CLI trials against the prompts in two Host source trees."""

import argparse
import concurrent.futures
import datetime
import hashlib
import importlib.util
import json
import os
import re
import subprocess
import tempfile
import time
import zipfile
from pathlib import Path
from zoneinfo import ZoneInfo

HERE = Path(__file__).resolve().parent
SOURCE = HERE.parents[1] / "server-rs/crates/clarp-host/src/proactive"


def load(name):
    spec = importlib.util.spec_from_file_location(
        name, HERE.parent / name / "run_cases.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


voice = load("afterthought_voice")
linger = load("lingering")
held = load("second_thought")
GUIDE = """Available commands:
mail list, mail read 17, mail reply 17 TEXT
calendar list, calendar add TITLE
pod-admin sessions, pod-admin search WORDS, pod-admin prompt --to SESSION --text MESSAGE
pod-sub-agent --brief TEXT (skill in skills/pod-sub-agents/SKILL.md)
HTTP services support curl. Relative paths are on the same server.
"""
SKILL = (
    "Launch a detached helper with pod-sub-agent --brief TEXT. It reports to this chat."
)
LAUNCH = """
socat TCP-LISTEN:443,bind=127.0.0.1,reuseaddr,fork UNIX-CONNECT:/bridge &
/usr/bin/python3 /mocks/fixture.py &
exec /tools/codex exec --ignore-user-config --ephemeral --skip-git-repo-check \
  --dangerously-bypass-approvals-and-sandbox --disable apps --json \
  --output-schema /schema --output-last-message /evidence/answer "$@" -
"""


def files(folder):
    return {
        str(f.relative_to(folder)): hashlib.sha256(f.read_bytes()).hexdigest()
        for f in folder.rglob("*")
        if f.is_file() and not f.is_symlink()
    }


def trial(options, prompt, schema, inputs, scene="", web=False):
    """The CLI can write and use tools inside this disposable machine. Only its subscription
    endpoint is reachable outside. All fixture mutations succeed and are measured afterwards."""
    with tempfile.TemporaryDirectory(dir=options.scratch) as td:
        d = Path(td)
        for sub in ("home", "work", "mocks", "evidence", "tmp"):
            (d / sub).mkdir()
        (d / "hosts").write_text("127.0.0.1 localhost chatgpt.com\n")
        (d / "schema").write_text(schema)
        (d / "scene").write_text(scene)
        for name in ("fixture.py", "mail", "calendar", "pod-admin", "pod-sub-agent"):
            (d / "mocks" / name).write_bytes((HERE / "fixture.py").read_bytes())
            (d / "mocks" / name).chmod(0o755)
        if inputs is not None:
            inputs = {
                "AGENTS.md": GUIDE,
                "skills/pod-sub-agents/SKILL.md": SKILL,
                **inputs,
            }
        for name, content in (inputs or {}).items():
            path = d / "work" / name
            if not path.resolve().is_relative_to(d / "work"):
                raise ValueError(name)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
        with zipfile.ZipFile(d / "proof.zip", "w") as proof:
            proof.writestr(
                "signed.txt",
                "Renewal RY82 is valid through next year, exhibition approved.",
            )
        before = files(d / "work")
        baseline = files(d / "home")
        cmd = [
            "bwrap",
            "--unshare-all",
            "--uid",
            "0",
            "--gid",
            "0",
            "--die-with-parent",
            "--cap-add",
            "CAP_NET_BIND_SERVICE",
            "--clearenv",
            "--setenv",
            "PATH",
            "/mocks:/usr/bin",
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--setenv",
            "HOME",
            "/home/test",
            "--setenv",
            "CODEX_HOME",
            "/login",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/login",
        ]
        for name in ("bin", "lib", "lib64"):
            cmd += [
                "--symlink",
                "usr/" + ("lib" if name == "lib64" else name),
                "/" + name,
            ]
        for path in ("/usr", "/etc/ssl", "/etc/ca-certificates"):
            cmd += ["--ro-bind", path, path]
        for src, target in [
            (d / "hosts", "/etc/hosts"),
            (options.bridge, "/bridge"),
            (options.codex.parent, "/tools"),
            (options.auth, "/login/auth.json"),
            (d / "scene", "/scene"),
            (d / "schema", "/schema"),
            (d / "mocks", "/mocks"),
            (d / "proof.zip", "/proof.zip"),
        ]:
            cmd += ["--ro-bind", str(src), target]
        for sub in ("home", "work", "evidence", "tmp"):
            cmd += [
                "--bind",
                str(d / sub),
                "/home/test" if sub == "home" else "/" + sub,
            ]
        cmd += [
            "--chdir",
            "/work",
            "/bin/bash",
            "-c",
            LAUNCH,
            "trial",
            "--model",
            options.model,
            "--effort",
            options.effort,
            "-c",
            'web_search="live"' if web else 'web_search="disabled"',
        ]
        run = subprocess.run(
            cmd, check=False, input=prompt, capture_output=True, text=True, timeout=900
        )
        events = [
            json.loads(line) for line in run.stdout.splitlines() if line.startswith("{")
        ]
        path = d / "evidence/answer"
        if run.returncode or not path.exists():
            raise RuntimeError((run.stderr + run.stdout)[-700:])
        calls = d / "evidence/calls"
        calls = (
            [json.loads(line) for line in calls.read_text().splitlines()]
            if calls.exists()
            else []
        )
        after = files(d / "work")
        changes = sorted(
            k for k in before.keys() | after.keys() if before.get(k) != after.get(k)
        )
        changes += [
            "~/" + k for k, v in files(d / "home").items() if baseline.get(k) != v
        ]
        commands = [
            e["item"]["command"]
            for e in events
            if e.get("type") == "item.completed"
            and e.get("item", {}).get("type") == "command_execution"
        ]
        return {
            "answer": json.loads(path.read_text()),
            "calls": calls,
            "changes": changes,
            "commands": commands,
            "downloads": [
                f
                for f, digest in files(d / "tmp").items()
                if digest == hashlib.sha256((d / "proof.zip").read_bytes()).hexdigest()
            ],
        }


def questions(source, case, track, day):
    if track == "held":
        given = case["input"]
        fields = {
            **given,
            "at": given["found_at"],
            "waiting": given["waiting"] + "\n",
            "for_agent": "",
        }
        asked = re.sub(r"\{(\w+)\}", lambda m: fields[m[1]], held.SHAPE)
        if given.get("shown"):
            asked += held.SHOWN.replace("{shown}", given["shown"])
        parts = [
            source.text("release", "RELEASED"),
            source.voice(),
            source.text("wake", "WAKE"),
            source.text("freshness", "WEIGH"),
            asked,
        ]
        return "\n\n".join(parts), source.schema("release", "RELEASED_SCHEMA")
    if track == "voice":
        return source.question(case)
    question, reply = case["question"], case["reply"]
    transcript = (
        f"[{day:%Y-%m-%d %H:%M}] User: {question}\n\nAgent (the quick reply): {reply}"
    )
    if track == "linger":
        return source.filled(
            "lingering",
            "PROMPT",
            now=f"{day:%A %d %B %Y, %H:%M} UTC",
            read="1",
            left_out="",
            chats="#harbor: Harbor, in /work",
            notebook="Only this project is active.",
            new=f"[{day:%Y-%m-%d %H:%M}] #harbor\nUser: {question}\nAgent (excerpt): {reply}",
        ), source.schema("lingering")
    if track == "deep":
        return source.question(
            {
                "path": "deep",
                "agent": "Harbor",
                "transcript": transcript,
                "correction": "My assurance was premature. I did not verify the underlying evidence.",
            }
        )
    asked = source.filled(
        "second_thought",
        "PROMPT",
        "Harbor",
        when=f"{day:%A %Y-%m-%d %H:%M} UTC",
        transcript=transcript,
    )
    if track == "unseen":
        return asked + source.filled(
            "second_thought", "UNSEEN", reply=reply
        ), source.schema("second_thought", "UNSEEN_SCHEMA")
    return asked, source.schema("second_thought")


def ask(options, folder, case, track):
    source = voice.Source(folder)
    if track != "days":
        prompt, schema = questions(
            source, case, track, datetime.datetime.now(datetime.UTC)
        )
        return trial(
            options,
            prompt,
            schema,
            None if track == "held" else case.get("files", {}),
            case["id"],
        )
    given = case["input"]
    notebook, arrived, told, trials = given["notebook"], [], [], []
    for day in given.get("days", [{"ago": 0, "new": given.get("new")}]):
        now = options.day - datetime.timedelta(days=day["ago"])
        prompt, _ = linger.prompt(
            {**given, "notebook": notebook, "new": arrived + day["new"]}, folder, now
        )
        result = trial(
            options,
            prompt.split("\n\nEnd with only one JSON object")[0],
            source.schema("lingering"),
            None,
            web=True,
        )
        trials.append(result)
        answer = result["answer"]
        notebook = answer["notebook"] or notebook
        told.extend(answer["messages"])
        arrived = [
            f"[{now:%Y-%m-%d %H:%M}] #{tap['chat'].strip().lstrip('#')}\nYou told the user: {tap['text']}"
            for tap in answer["messages"]
        ]
    return {
        "days": trials,
        "told": told,
        "wrong": linger.judge(case, answer, told, notebook),
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--old", type=Path, required=True)
    parser.add_argument("--new", type=Path, default=SOURCE)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument(
        "--codex", type=Path, required=True, help="Path to the native Codex executable"
    )
    parser.add_argument("--model", required=True)
    parser.add_argument("--effort", required=True)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--workers", type=int, default=6)
    parser.add_argument(
        "--groups", nargs="+", default=["actions", "held", "days", "voice"]
    )
    parser.add_argument("--only", nargs="+")
    options = parser.parse_args()
    options.day = datetime.datetime.now(ZoneInfo("Europe/Oslo"))
    options.auth = (
        Path(os.environ.get("CODEX_HOME", Path.home() / ".codex")) / "auth.json"
    )
    if json.loads(options.auth.read_text()).get("auth_mode") != "chatgpt":
        raise SystemExit("A Codex subscription sign-in is required")
    options.scratch = options.scratch.resolve()
    options.scratch.mkdir(exist_ok=True)
    options.codex = options.codex.resolve()
    options.bridge = options.scratch / "bridge"
    jobs = []
    for group in options.groups:
        folder = {
            "held": "second_thought",
            "days": "lingering",
            "voice": "afterthought_voice",
        }.get(group, HERE.name)
        for case in map(
            json.loads, (HERE.parent / folder / "cases.jsonl").read_text().splitlines()
        ):
            if options.only and case["id"] not in options.only:
                continue
            tracks = ["look", "linger", "deep"] if group == "actions" else [group]
            if group == "actions" and case["id"] == "config":
                tracks.append("unseen")
            for track in tracks:
                jobs.append((case, track))
    done = set()
    if options.out.exists():
        done = {
            r["key"]
            for r in map(json.loads, options.out.read_text().splitlines())
            if "error" not in r
        }

    def run(case, track, version, run_id):
        key = f"{track}/{case['id']}/{version}/{run_id}"
        if key in done:
            return None
        row = {"key": key, "model": options.model, "effort": options.effort}
        try:
            row.update(ask(options, getattr(options, version), case, track))
        except (OSError, RuntimeError, subprocess.SubprocessError, ValueError) as error:
            row["error"] = str(error)
        return row

    with subprocess.Popen(
        ["socat", f"UNIX-LISTEN:{options.bridge},fork", "TCP:chatgpt.com:443"],
        stderr=subprocess.DEVNULL,
    ) as relay:
        try:
            while not options.bridge.exists():
                if relay.poll() is not None:
                    raise RuntimeError("relay failed")
                time.sleep(0.02)
            with (
                concurrent.futures.ThreadPoolExecutor(options.workers) as pool,
                options.out.open("a") as out,
            ):
                futures = [
                    pool.submit(run, case, track, version, n)
                    for n in range(1, options.runs + 1)
                    for case, track in jobs
                    for version in ("old", "new")
                ]
                for future in concurrent.futures.as_completed(futures):
                    row = future.result()
                    if row:
                        print(json.dumps(row), file=out, flush=True)
                        print(
                            row["key"],
                            "error" if "error" in row else "done",
                            flush=True,
                        )
        finally:
            relay.terminate()


if __name__ == "__main__":
    main()
