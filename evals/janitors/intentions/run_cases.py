#!/usr/bin/env python3
"""Runs the Intentions janitor on `cases.jsonl`, each case in a provider session of its own.

Every case is sent as the Host sends it: the prompt files are the Host's own, and the payload has
the fields `janitor.rs` and `hygiene.rs` give it. The janitor works with real tools: a git
workspace is made for the case, and `sandbox_host.py` stands in for the Host, so nothing it does
reaches the Host of this machine. What it did is written as predictions for `run_eval.py`.

    python3 evals/janitors/intentions/run_cases.py --model <Janitor Defaults model> --out loop1.jsonl

Linux only (it mounts over the installed tools in a namespace of its own).
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
PROMPTS = HERE.parents[2] / "server-rs/crates/clarp-host/src/features/intentions"
INSTALLED = Path.home() / ".local/share/clarp-host"
VERBS = {"create": "create", "answer": "answer", "verify": "verify", "complete": "verify",
         "merge": "merge", "close": "close", "delete": "close"}
FINISHED = ("done", "verified_done", "closed")
MINUTE = 60_000
# What the chat was about before a case begins, all of it settled. A real chat has hundreds of
# messages, so the janitor has to find what matters among them.
EARLIER = (
    ("Run the {n} tests of the {part} again", "All {n} tests of the {part} pass."),
    ("What does the {part} do on an empty list?", "The {part} shows a short text and a link to the help page."),
    ("Rename the {part} module, it reads badly", "Renamed the {part} module and committed it; {n} files changed."),
    ("Is the {part} covered by the linter?", "Yes, the {part} is linted with everything else, {n} files in all."),
    ("Remove the old logging in the {part}", "The old logging in the {part} is gone, {n} lines less. Committed."),
)
PARTS = ("host profile", "review form", "tax table", "photo gallery", "message inbox", "coupon box",
         "cookie banner", "sitemap", "price slider", "address field", "receipt archive", "help menu")


def workspace(at: Path, spec: dict | None) -> None:
    at.mkdir()
    if not spec:
        return
    git = ["git", "-c", "user.name=Agent", "-c", "user.email=agent@example.com",
           "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main", "-C", str(at)]
    subprocess.run([*git, "init", "-q"], check=True)
    for commit in spec["commits"]:
        for name, text in commit["files"].items():
            path = at / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        subprocess.run([*git, "add", "-A"], check=True)
        subprocess.run([*git, "commit", "-q", "--allow-empty", "-m", commit["message"]], check=True)


def earlier(now: int) -> list[dict]:
    rows = []
    for k in range(len(EARLIER) * len(PARTS)):
        asked, said = EARLIER[k % len(EARLIER)]
        blanks = {"part": PARTS[k % len(PARTS)], "n": 12 + k * 7 % 90}
        at = now - (20_000 - k * 60) * MINUTE
        rows.append({"id": f"u-e{k}", "role": "user", "at_ms": at, "text": asked.format(**blanks)})
        rows.append({"id": f"r-e{k}", "role": "assistant", "at_ms": at + 5 * MINUTE, "text": said.format(**blanks)})
    return rows


def lay_out(case: dict, root: Path) -> str:
    """Makes the case's world under `root` and returns the prompt of its trigger."""
    given = case["input"]
    cwd = root / "harbor"
    workspace(cwd, given.get("workspace"))
    now = int(time.time() * 1000)
    chat = given["chat"]
    messages = [
        {"id": m["id"], "role": m["role"], **({"type": m["type"]} if "type" in m else {}),
         "at_ms": now - m["minutes_ago"] * MINUTE, "text": m["text"]}
        for m in given["messages"]
    ]
    items = [
        {"id": i["id"], "kind": i["kind"], "title": i["title"], "summary": i["summary"],
         "status": i["status"], "source_prompts": [i["source_prompt"]] if "source_prompt" in i else [],
         "status_history": [{"status": i["status"], "note": i.get("note", ""), "at_ms": now - i["age_minutes"] * MINUTE,
                             "actor": "agent:clarp-intentions-janitor"}],
         "owner_session": chat["session"], "owner_name": chat["name"],
         "worker_sessions": i.get("workers", []), "checkpoint": "", "evidence": [],
         "answer": i.get("answer", ""), "updated_at": now - i["age_minutes"] * MINUTE}
        for i in given["intentions"]
    ]
    (root / "state.json").write_text(json.dumps({
        "items": items,
        "chats": [{"session": chat["session"], "name": chat["name"], "cwd": str(cwd),
                   "messages": [*earlier(now), *messages]}],
        "status_fork": given.get("status_fork", {}),
    }, ensure_ascii=False), encoding="utf-8")
    shutil.copy(root / "state.json", root / "before.json")

    still_open = [i for i in items if i["status"] not in FINISHED]
    if given["trigger"] in ("hygiene", "idle"):
        source = "idle" if given["trigger"] == "idle" else "interval"
        name, blanks = "hygiene", {"{source}": source}
        payload = {
            "trigger": source,
            "open_intentions_count": len(still_open),
            "open_intentions": [
                {"id": i["id"], "kind": i["kind"], "status": i["status"],
                 "owner_session": i["owner_session"], "owner_name": i["owner_name"],
                 "owner_cwd": str(cwd), "worker_sessions": i["worker_sessions"], "title": i["title"],
                 "summary": i["summary"], "updated_age_minutes": (now - i["updated_at"]) // MINUTE,
                 "working_now": given.get("working_now", False),
                 "quiet_minutes": min((m["minutes_ago"] for m in given["messages"]), default=0),
                 "prompts": i["source_prompts"]}
                for i in still_open
            ],
        }
    else:
        name, blanks = "capture", {"{session}": chat["session"]}
        new = [m for m in messages if m["id"] in given["new"]]
        payload = {
            "chat": {"session": chat["session"], "name": chat["name"], "cwd": str(cwd),
                     "conversation_id": "00000000-0000-4000-8000-000000000000"},
            "new_messages": new,
            "attachments": [],
            "open_intentions": [
                {"id": i["id"], "kind": i["kind"], "title": i["title"], "summary": i["summary"],
                 "state": i["status"], "source_prompt": next(iter(i["source_prompts"]), None)}
                for i in still_open
            ],
        }
    instructions = {"capture": "janitor-prompt.txt", "hygiene": "hygiene-prompt.txt"}[name]
    trigger = (PROMPTS / f"{name}-trigger.txt").read_text(encoding="utf-8").rstrip()
    for blank, value in blanks.items():
        trigger = trigger.replace(blank, value)
    text = json.dumps(payload, indent=2, ensure_ascii=False)
    return f"{(PROMPTS / instructions).read_text(encoding='utf-8')}\n\n{trigger.replace('{payload}', text)}"


def stand_ins(root: Path) -> tuple[Path, Path]:
    """The tools and the Host binary as the case sees them."""
    call = f'exec python3 "{HERE / "sandbox_host.py"}" "{root}"'
    binary = root / "host"
    binary.write_text(f'#!/bin/sh\n{call} "$@"\n', encoding="utf-8")
    binary.chmod(0o755)
    tools = root / "tools"
    tools.mkdir()
    for tool in (INSTALLED / "tools").iterdir():
        (tools / tool.name).write_text(f'#!/bin/sh\n{call} tool {tool.name} "$@"\n', encoding="utf-8")
        (tools / tool.name).chmod(0o755)
    return tools, binary


def run(case: dict, model: str, seconds: int, root: Path) -> dict:
    root.mkdir()
    prompt = lay_out(case, root)
    (root / "prompt.txt").write_text(prompt, encoding="utf-8")
    tools, binary = stand_ins(root)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLARP_", "POD_", "CLAUDE", "BASH_ENV"))}
    env["PATH"] = f"{INSTALLED / 'tools'}:{Path.home() / '.local/bin'}:/usr/local/bin:/usr/bin:/bin"
    mounts = 'mount --bind "$1" "$2" && mount --bind "$3" "$4" && shift 4 && exec "$@"'
    command = ["unshare", "--map-current-user", "--mount", "--keep-caps", "sh", "-c", mounts, "sh",
               str(tools), str(INSTALLED / "tools"), str(binary), str((INSTALLED / "bin/clarp-host").resolve()),
               "agy", "-p", prompt, "--model", model, "--output-format", "json",
               "--dangerously-skip-permissions", "--no-server"]
    start = time.monotonic()
    said: dict = {}
    try:
        ran = subprocess.run(command, cwd=root / "harbor", env=env, stdin=subprocess.DEVNULL,
                             capture_output=True, text=True, timeout=seconds, check=False)
        (root / "answer.json").write_text(ran.stdout + ran.stderr, encoding="utf-8")
        said = json.loads(ran.stdout)
    except subprocess.TimeoutExpired:
        said = {"status": "TIMEOUT"}
    except json.JSONDecodeError:
        said = {"status": "ERROR"}
    before = {i["id"]: i for i in json.loads((root / "before.json").read_text(encoding="utf-8"))["items"]}
    after = {i["id"]: i for i in json.loads((root / "state.json").read_text(encoding="utf-8"))["items"]}
    log = root / "ops.jsonl"
    ops = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()] if log.exists() else []
    calls = root / "calls.jsonl"
    usage = said.get("usage", {})
    actions = sorted({VERBS.get(op["verb"], "update") for op in ops}) or ["ignore"]
    if said.get("status") != "SUCCESS":
        actions = [f"error:{said.get('status')}"]
    return {
        "id": case["id"],
        "action": actions[0] if len(actions) == 1 else "+".join(actions),
        "actions": actions,
        "created": [after[i] for i in after if i not in before],
        "items": {i: {k: after[i].get(k) for k in ("status", "title", "summary", "answer", "superseded_by")}
                  if i in after else {"status": "closed"} for i in before},
        "finished": [i for i, was in before.items() if was["status"] not in FINISHED
                     and (i not in after or after[i]["status"] in FINISHED)],
        "ops": ops,
        "calls": [json.loads(line) for line in calls.read_text(encoding="utf-8").splitlines()] if calls.exists() else [],
        "latency_ms": round((time.monotonic() - start) * 1000),
        "tokens": usage.get("input_tokens", 0) + usage.get("cache_read_tokens", 0) + usage.get("output_tokens", 0),
        "raw": said.get("response", ""),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--model", required=True, help="the model of the Host's Janitor Defaults")
    parser.add_argument("--out", type=Path, required=True, help="predictions JSONL to write")
    parser.add_argument("--only", nargs="*", help="case ids")
    parser.add_argument("--parallel", type=int, default=6)
    parser.add_argument("--timeout", type=int, default=300, help="seconds a case may take")
    args = parser.parse_args()
    lines = (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()
    cases = [c for c in map(json.loads, filter(None, lines)) if not args.only or c["id"] in args.only]
    keep = Path(tempfile.mkdtemp(prefix="harbor-", dir="/var/tmp"))
    # The janitor sees where it works, so the directories do not say what a case is about.
    print(f"what each case saw and did: {keep}/<number of the case>", file=sys.stderr)
    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool, args.out.open("w", encoding="utf-8") as out:
        for got in pool.map(lambda case: run(case, args.model, args.timeout, keep / case["id"].split("-")[1]), cases):
            print(got["id"], got["action"], f"{got['latency_ms'] / 1000:.1f}s", file=sys.stderr, flush=True)
            out.write(json.dumps(got, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
