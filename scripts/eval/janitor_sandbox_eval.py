#!/usr/bin/env python3
"""Build on the remote build VM, run in an isolated container and collect synthetic evidence."""

import argparse
import base64
import hashlib
import io
import json
import os
import re
import secrets
import shlex
import socket
import subprocess as sp
import sys
import tarfile
import time
from datetime import datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = Path.home() / "Shared/Agents/janitor-eval-lab"
SUFFIX = "-janitor-eval-lab"
CASES = (
    "Busy fork",
    "Prose answer",
    "Dropped question",
    "Banter",
    "Coordination note",
    "Unrelated helper",
    "Brainstorming",
    "Concrete choices",
    "Native deduplication",
    "Routine replies",
    "Persona highlight",
    "Story safeguards",
    "Stale goal limits",
    "Goal actions",
    "Goal updater",
    "Hotseat",
    "Tool explainer",
    "Label audit",
    "Heartbeat",
    "Router",
    "Audio lifecycle",
    "Vocabulary",
    "Quota monitor",
    "Recording module follow-up",
    "Dictated company name",
    "Delivered research report",
    "Thinking aloud",
    "Hygiene sweep",
)


def email_code(since):
    # Only the new account sign-in message. Some login senders put the
    # code on a line by itself and include other six-digit numbers in links.
    senders = {
        "noreply@tm1.openai.com",
        "noreply@tm.openai.com",
        "noreply@openai.com",
        "otp@tm1.openai.com",
    }
    deadline = time.monotonic() + 65
    while time.monotonic() < deadline:
        envs = sp.check_output(
            [
                "himalaya",
                "--json",
                "envelope",
                "search",
                "-m",
                "INBOX",
                "-s",
                "8",
                "from",
                "openai.com",
            ],
            stderr=sp.DEVNULL,
            timeout=25,
        )
        for msg in json.loads(envs)["envelopes"]:
            if datetime.fromisoformat(msg["date"]).timestamp() < since:
                continue
            if not msg.get("from") or msg["from"][0]["email"].lower() not in senders:
                continue
            if not re.search(r"code|verify|otp", msg["subject"], re.IGNORECASE):
                continue
            codes = re.findall(r"\b[0-9]{6}\b", msg["subject"])
            if not codes:
                body = sp.check_output(
                    ["himalaya", "message", "read", "-m", "INBOX", str(msg["id"])],
                    text=True,
                    stderr=sp.DEVNULL,
                    timeout=25,
                )
                codes = re.findall(r"(?m)^\s*([0-9]{6})\s*$", body)
            if len(set(codes)) == 1:
                return codes[0]
        time.sleep(2)
    raise RuntimeError("new sign-in code unavailable")


def fresh_input(kind, seat, since):
    # Import the approved account helpers only on the controller.
    sys.path.insert(
        0, str(Path.home() / ".agents/skills/auth-logins/codex-accounts/scripts")
    )
    from password_lookup import lookup

    if kind == "email":
        accounts = json.loads(sp.check_output(["hotseat", "codex", "--json"]))[
            "accounts"
        ]
        row = next(a for a in accounts if a["alias"] == "personal")
        if row["is_active"] or not row["usage"]["usable"] or row["usage"]["blocked"]:
            raise RuntimeError("fixture seat unavailable")
        seat.append(row["email"])
        return seat[0]
    if kind == "password":
        return lookup("openai", seat[0])
    if kind == "otp":
        return email_code(since)
    if kind == "totp":
        # Keep mailbox output, one-time codes and browser dependencies off the VM.
        helper = """
import contextlib,io,sys
sys.path.insert(0,sys.argv[1])
from codex_auto_login import totp_code
with contextlib.redirect_stdout(io.StringIO()):
    value=totp_code(input())
print(value)
"""
        return sp.check_output(
            [
                "uv",
                "run",
                "--with",
                "playwright",
                "python",
                "-B",
                "-c",
                helper,
                sys.path[0],
            ],
            input=seat[0] + "\n",
            text=True,
            stderr=sp.DEVNULL,
        ).strip()
    raise ValueError("unknown sign-in request")


def sources():
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        for name in (
            "inside.sh",
            "local_model.py",
            "signin.py",
            "suite.py",
            "transcript.py",
            "seats.py",
            "scenarios.py",
            "workers.py",
        ):
            tar.add(HERE / name, arcname=name)
    return base64.b64encode(buf.getvalue()).decode()


def run(args, save, evidence):
    digest = hashlib.sha256(str(ROOT).encode()).hexdigest()[:8]
    mirror = f"{ROOT.name}-{socket.gethostname().split('.')[0]}-{digest}{SUFFIX}"
    cmd = [
        "bash",
        "-ec",
        (HERE / "launch.sh").read_text(),
        "_",
        mirror,
        args.provider,
        str(args.repeat),
        args.scope,
    ]
    ssh = [
        "ssh",
        "-T",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        os.environ.get("POD_EVAL_SSH_HOST", "buildbox"),
        shlex.join(cmd),
    ]
    with sp.Popen(ssh, stdin=sp.PIPE, stdout=sp.PIPE, text=True) as proc:
        print(sources(), file=proc.stdin, flush=True)
        seat, requested, started = [], set(), time.time()
        try:
            for line in proc.stdout:
                item = json.loads(line)
                if "login" in item:
                    kind = item["login"]
                    if (
                        args.provider != "codex"
                        or kind in requested
                        or "ready" in requested
                    ):
                        raise RuntimeError("unexpected credential request")
                    requested.add(kind)
                    if kind == "email":
                        started = time.time()
                    value = fresh_input(kind, seat, started)
                    print(json.dumps(value), file=proc.stdin, flush=True)
                    continue
                requested.add("ready")
                print(line, end="", file=evidence, flush=True)
                if "status" in item:
                    save(item)
                elif "event" in item:
                    print(item["event"], flush=True)
        finally:
            proc.stdin.close()
        if proc.wait():
            raise RuntimeError(f"remote runner exited {proc.returncode}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scope", choices=["all", "intentions"], default="all")
    parser.add_argument("--repeat", type=int, default=2)
    parser.add_argument(
        "--keep-mirror",
        action="store_true",
        help="reuse the Buildbox copy during repairs",
    )
    parser.add_argument(
        "--provider", choices=["codex", "opencode", "offline", "qwen"], default="codex"
    )
    args = parser.parse_args()
    if args.repeat < 1 or Path.cwd() != ROOT:
        parser.error("run from the checkout root with a positive repeat count")
    os.umask(0o077)
    run_id = time.strftime("%Y%m%d-%H%M%S") + "-" + secrets.token_hex(4)
    folder = OUT / "transcripts" / run_id
    folder.mkdir(parents=True)
    commit = sp.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    state = {
        (r, i): {
            "run": run_id,
            "commit": commit,
            "provider": args.provider,
            "repeat": r,
            "case": i,
            "name": name,
            "status": "pending",
        }
        for r in range(1, args.repeat + 1)
        for i, name in enumerate(CASES, 1)
        if args.scope == "all" or i <= 6 or i >= 24
    }

    def save(item=None, error=""):
        if item:
            key = item["repeat"], item["case"]
            if state[key]["status"] != "pending":
                raise RuntimeError("duplicate result")
            state[key].update(item)
            print(key, item["status"], item.get("reason", ""), flush=True)
        if error:
            for row in state.values():
                if row["status"] == "pending":
                    row.update(status="blocked", reason=error)
        passed = sum(x["status"] == "pass" for x in state.values())
        lines = [
            "# Janitor sandbox evaluation",
            "",
            f"Run {run_id} · {commit} · {args.provider}",
            "",
            f"**{passed}/{len(state)} passed** across {args.repeat} requested rounds.",
            "Chat inputs and replies are scripted fixtures. Janitor judgments require a real provider.",
            "Account telemetry and speech bytes are synthetic. The Host clock advances inside the fixture.",
            "",
            f"Evidence in `transcripts/{run_id}/events.jsonl`.",
            "",
        ]
        for row in state.values():
            lines.append(
                f"- Round {row['repeat']} S{row['case']} {row['name']} — "
                + row["status"]
                + " "
                + row.get("reason", "")
            )
        if error:
            lines.extend(["", error])
        for name, data in [
            ("report.md", "\n".join(lines) + "\n"),
            ("results.jsonl", "".join(json.dumps(x) + "\n" for x in state.values())),
        ]:
            for target in (folder / name, OUT / name):
                temp = target.with_suffix(".tmp-" + run_id)
                temp.write_text(data)
                temp.replace(target)

    env = dict(os.environ, BUILDBOX_NAME_SUFFIX=SUFFIX)
    save()
    try:
        sp.run(
            [
                "buildbox-cargo",
                "server-rs",
                "build",
                "--locked",
                "-p",
                "clarp-host",
                "-p",
                "clarp-shim",
            ],
            env=env,
            check=True,
        )
        with (folder / "events.jsonl").open("x") as evidence:
            run(args, save, evidence)
        if any(x["status"] == "pending" for x in state.values()):
            raise RuntimeError("incomplete result stream")
    except Exception as exc:  # noqa: BLE001 - mark every missing receipt blocked
        save(error=str(exc) if isinstance(exc, RuntimeError) else type(exc).__name__)
        return 2
    finally:
        if not args.keep_mirror:
            sp.run(["buildbox-cargo", "drop", "server-rs"], env=env, check=True)
    return int(any(x["status"] != "pass" for x in state.values()))


if __name__ == "__main__":
    sys.exit(main())
