#!/usr/bin/env python3
"""The lab's scripted worker: it stands in for the coding CLI, so every run has the same work.

It plays the steps `worker_plan.json` gives for this start of it (the first list for the first
start, and so on; a start past the last list answers at once), and writes what it was asked and
when it began, changed something, ended or was stopped to `worker.jsonl`.

A copy of its session that may only read and is not kept (`--ephemeral`) is the front desk. The
machine's own model CLI answers for it, from a copy of the session a coding CLI would have by then
(`played.py`): the same copying, on a real model, as a real worker's.
"""

import json
import pathlib
import signal
import subprocess
import sys
import time
import uuid

from played import session

if "exec" not in sys.argv:
    print("codex-cli 0.179.0")
    sys.exit(0)

root = pathlib.Path(__file__).resolve().parent
prompt = sys.stdin.read()


def say(value):
    print(json.dumps(value), flush=True)


ONLY_READS = json.dumps({"hooks": {"PreToolUse": [{
    "matcher": "^(?!(Read|Glob|Grep)$)",
    "hooks": [{"type": "command", "command":
               "echo 'Commands and changes do not work here. Open files with Read, and leave the "
               "rest to your main session.' >&2; exit 2"}]}]}})


def front_desk():
    real = json.loads((root / "director.json").read_text())
    played = root / "worker.jsonl"
    events = [json.loads(line) for line in played.read_text().splitlines()] if played.exists() else []
    copied = session(events, pathlib.Path.cwd(), real["env"]["HOME"]) if "fork" in sys.argv else None
    args = [real["program"], "-p", "--dangerously-skip-permissions", "--strict-mcp-config",
            "--setting-sources", "", "--output-format", "json", "--model", real["model"],
            "--effort", real["effort"], "--settings", ONLY_READS, "--no-session-persistence"]
    if copied:
        args += ["--resume", copied, "--fork-session", "--session-id", str(uuid.uuid4())]
    began = time.time()
    done = subprocess.run(args, input=prompt, capture_output=True, text=True, env=real["env"])
    with (root / "director.jsonl").open("a") as log:
        log.write(json.dumps({
            "at": began, "secs": round(time.time() - began, 2), "exit": done.returncode,
            "args": ["copy" if copied else "fresh"], "asked": prompt,
            "said": done.stdout[-6000:], "stderr": done.stderr[-600:]}) + "\n")
    if done.returncode:
        sys.exit(done.returncode)
    say({"type": "thread.started", "thread_id": str(uuid.uuid4())})
    say({"type": "turn.started"})
    say({"type": "item.completed", "item": {
        "id": "item_0", "type": "agent_message", "text": json.loads(done.stdout)["result"]}})
    say({"type": "turn.completed", "usage": {
        "input_tokens": 1, "cached_input_tokens": 0, "output_tokens": 1,
        "reasoning_output_tokens": 0}})


if "--ephemeral" in sys.argv:
    front_desk()
    sys.exit(0)

count = root / "worker.count"
start = int(count.read_text()) if count.exists() else 0
count.write_text(str(start + 1))
plan = json.loads((root / "worker_plan.json").read_text())
steps = plan[start] if start < len(plan) else [{"answer": "Done."}]


def note(event, **more):
    with (root / "worker.jsonl").open("a") as log:
        log.write(json.dumps({"at": time.time(), "start": start, "event": event, **more}) + "\n")


def used(tool, given, output, failed=False):
    note("used", tool=tool, input=given, output=output, failed=failed)


def stopped(*_):
    note("stopped")
    sys.exit(0)


signal.signal(signal.SIGTERM, stopped)
signal.signal(signal.SIGINT, stopped)
note("began", prompt=prompt)
say({"type": "thread.started", "thread_id": "00000000-0000-7000-8000-0000000000aa"})
say({"type": "turn.started"})
item = 0
for step in steps:
    item += 1
    ident = f"item_{start}_{item}"
    if "sleep" in step:
        time.sleep(step["sleep"])
    elif "say" in step or "answer" in step:
        text = step.get("say") or step["answer"]
        note("said", text=text)
        say({"type": "item.completed",
             "item": {"id": ident, "type": "agent_message", "text": text}})
    elif "run" in step:
        call = {"id": ident, "type": "command_execution", "command": step["run"]}
        say({"type": "item.started", "item": {**call, "status": "in_progress"}})
        time.sleep(step.get("takes", 0.05))
        failed = step.get("exit", 0)
        used("Bash", {"command": step["run"]}, step.get("output", ""), bool(failed))
        say({"type": "item.completed", "item": {
            **call, "aggregated_output": step.get("output", ""), "exit_code": failed,
            "status": "failed" if failed else "completed"}})
    elif "write" in step:
        path = pathlib.Path.cwd() / step["write"]
        path.write_text(step["text"])
        note("changed", path=step["write"])
        used("Write", {"file_path": str(path), "content": step["text"]}, "File written.")
        say({"type": "item.completed", "item": {
            "id": ident, "type": "file_change", "status": "completed",
            "changes": [{"path": str(path), "kind": "update"}]}})
    elif "commit" in step:
        subprocess.run(["git", "commit", "-qam", step["commit"]], check=True)
        note("committed")
        used("Bash", {"command": f"git commit -am '{step['commit']}' && git push"},
             "1 file changed")
        say({"type": "item.completed", "item": {
            "id": ident, "type": "command_execution",
            "command": f"git commit -am '{step['commit']}' && git push",
            "aggregated_output": "1 file changed", "exit_code": 0, "status": "completed"}})
say({"type": "turn.completed", "usage": {
    "input_tokens": 1, "cached_input_tokens": 0, "output_tokens": 1,
    "reasoning_output_tokens": 0}})
note("ended")
