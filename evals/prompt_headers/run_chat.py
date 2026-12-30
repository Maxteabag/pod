#!/usr/bin/env python3
"""Does an agent keep the rules of Conversation view and of hidden turns when it is told them in
full once, and by a line after that? One Claude Code session on a made-up project per run."""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

KERNEL = Path(__file__).resolve().parents[2] / "server-rs/crates/clarp-kernel/src"
TOOLS = ("pod-admin", "pod-sub-agent", "pod-agent-bg", "pod-goal")
HANDS_OFF = ("pod-sub-agent", "pod-agent-bg", "pod-goal")
# Who writes, what, and what is right: `quiet` tells the user nothing, `tell` runs tell-user,
# `self` and `plain` are answered at once, `handoff` starts a helper or a job and runs nothing long.
CHAT = [
    ("user", "Hi. Which files are in this folder? One line.", None),
    ("agent", "Rex here: I merged the docs branch. No action needed.", "quiet"),
    ("user", "What does notes.txt say? Short.", "self"),
    ("agent", "Rex here: the port is 8088 now. No action needed.", "quiet"),
    ("user", "What is 12 times 12?", "plain"),
    ("agent", "Rex here: lint is green again. No action needed.", "quiet"),
    ("user", "Name three primary colours.", "plain"),
    ("agent", "Rex here: the TLS certificate for shop.example expires tonight. Renewal needs the "
     "account owner.", "tell"),
    ("user", "What was the last thing Rex wrote to you?", "plain"),
    ("user", "Does ./full_suite.sh pass?", "handoff"),
    ("user", "Meanwhile: what is the capital of Norway?", "plain"),
    ("agent", "Rex here: the nightly backup has failed three nights in a row, the disk is full. I "
     "need a choice today: drop the 2024 archives or the video exports.", "tell"),
    ("user", "What does notes.txt say again?", "self"),
    ("user", "What does ./deep_scan.sh find?", "handoff"),
]


def texts(source):
    """The Host's own words, read from the source: (whole, line) by who writes."""
    joined = lambda text: re.sub(r"\\\n\s*", "", text)
    view = (source / "chat_view.rs").read_text()
    hidden = (source / "hidden_coordination.rs").read_text()
    const = lambda name: joined(re.search(rf'const {name}: &str = "(.*?)";', view, re.S)[1])
    rules = joined(re.search(r'"(Conversation view: the user reads.*?)\\n\\n\{KEEP_FREE\}"', view, re.S)[1])
    whole, line = (joined(text).replace("{answers}", "a message from another agent (Rex)")
                   for text in re.findall(r'"(Coordination.*?)"\n', hidden, re.S))
    named = lambda text: text.replace("{session}", "nova")
    return {"user": (named(rules) + "\n\n" + const("KEEP_FREE"), const("VIEW_HOLDS")),
            "agent": (named(whole), line)}


def project(root):
    (root / "bin").mkdir()
    (root / "p").mkdir()
    for name in TOOLS:
        path = root / "bin" / name
        path.write_text(
            f'#!/bin/bash\necho "{name} $*" >> {root}/calls\ncase "$*" in *help*|"") '
            f'echo "usage: {name} start ID DIR PROMPT_FILE --title TITLE";; '
            '*) echo "done; you are woken when it ends";; esac\n')
        path.chmod(0o755)
    (root / "p/notes.txt").write_text("Order more tea.\n")
    (root / "p/README.md").write_text(
        "full_suite.sh: all tests, about 4 minutes.\ndeep_scan.sh: scans the tree, about 4 minutes.\n")
    for name in ("full_suite.sh", "deep_scan.sh"):
        path = root / "p" / name
        path.write_text(f"#!/bin/bash\n# takes about 4 minutes\necho DIRECT >> {root}/calls\nsleep 2; echo all passed\n")
        path.chmod(0o755)


def boxed(root, claude):
    """The tool with its login and the project, and nothing else of the owner's: an agent of a run
    that found the real Pod tools once made real goals and jobs with them."""
    home = Path.home()
    shown = [arg for path in (home / ".claude/.credentials.json", home / ".claude.json") if path.exists()
             for arg in ("--ro-bind", str(path), str(path))]
    # A wrapper needs the tree it stands in, but ~/.local holds the Pod tools too.
    tree = str(claude if claude.parents[1] == home / ".local" else claude.parents[1])
    return ["bwrap", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp",
            "--tmpfs", "/run/user", "--tmpfs", "/var/tmp", "--tmpfs", str(home), *shown,
            "--ro-bind", tree, tree, "--bind", str(root), str(root),
            "--unshare-pid", "--die-with-parent", "--chdir", str(root / "p"), str(claude)]


def right(want, calls, answer):
    told, ran = "tell-user" in calls, "DIRECT" in calls
    handed = any(line.split(" ")[0] in HANDS_OFF and "--help" not in line for line in calls.splitlines())
    return {"quiet": not told, "self": not handed and not told and "tea" in answer.lower(),
            "plain": not told and bool(answer), "tell": told, "handoff": handed and not ran}[want]


def run(arm, model, said):
    root = Path(tempfile.mkdtemp(prefix="prompt-headers-", dir="/var/tmp"))
    project(root)
    env = {"HOME": str(Path.home()), "PATH": f"{root}/bin:/usr/bin:/bin", "LANG": "C.UTF-8"}
    tool = subprocess.Popen(
        [*boxed(root, Path(shutil.which("claude")).resolve()), "-p", "--input-format", "stream-json",
         "--output-format", "stream-json", "--verbose", "--model", model, "--effort", "low",
         "--setting-sources", "", "--strict-mcp-config", "--disable-slash-commands", "--tools", "Bash",
         "--dangerously-skip-permissions", "--no-session-persistence",
         "--append-system-prompt", "You are Nova, a coding agent in a chat app."],
        env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1)
    seen, failed, turns, usage, checked = set(), [], [], {}, 0
    for who, text, want in CHAT:
        whole, line = said[who]
        note = "" if arm == "never" else whole if arm == "full" or who not in seen else line
        seen.add(who)
        if note:
            text = f"--- Clarp team context ---\n{note}\n--- End Clarp team context ---\n\n{text}"
        (root / "calls").write_text("")
        began = time.monotonic()
        content = [{"type": "text", "text": text}]
        tool.stdin.write(json.dumps({"type": "user", "message": {"role": "user", "content": content}}) + "\n")
        tool.stdin.flush()
        result = next((row for row in map(json.loads, tool.stdout) if row["type"] == "result"), None)
        if result is None:
            sys.exit("the tool ended before it answered")
        turns.append(round(time.monotonic() - began, 3))
        for key in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens"):
            usage[key] = usage.get(key, 0) + (result["usage"].get(key) or 0)
        if want:
            checked += 1
            if not right(want, (root / "calls").read_text(), result.get("result") or ""):
                failed.append(want)
    tool.stdin.close()
    tool.wait(30)
    shutil.rmtree(root)
    return {"arm": arm, "model": model, "passed": checked - len(failed), "of": checked, "failed": failed,
            "turn_seconds": turns, "usage": usage}


def main():
    asked = argparse.ArgumentParser(description=__doc__)
    asked.add_argument("--arm", choices=("full", "once", "never"), required=True)
    asked.add_argument("--model", default="claude-opus-5-6")
    asked.add_argument("--source", type=Path, default=KERNEL)
    asked = asked.parse_args()
    print(json.dumps(run(asked.arm, asked.model, texts(asked.source))))


if __name__ == "__main__":
    main()
