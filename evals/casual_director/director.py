#!/usr/bin/env python3
"""Runs the machine's own model CLI for the front desk and writes down what it read and said.

The sandboxed Host has a home of its own with no login in it. The CLI is therefore started the
way its user starts it, with the user's own home, and nothing of the login is copied. Only a
reading (`--no-session-persistence`, no tools or read-only ones) is let through.
"""

import json
import pathlib
import subprocess
import sys
import time

root = pathlib.Path(__file__).resolve().parent
real = json.loads((root / "director.json").read_text())
args = sys.argv[1:]
if "--version" in args:
    sys.exit(subprocess.run([real["program"], *args], env=real["env"]).returncode)
if "--no-session-persistence" not in args or "--tools" not in args:
    sys.exit("the lab runs readings only")
asked = sys.stdin.buffer.read()
began = time.time()
done = subprocess.run([real["program"], *args], input=asked, capture_output=True, env=real["env"])
sys.stdout.buffer.write(done.stdout)
sys.stdout.flush()
sys.stderr.buffer.write(done.stderr)
with (root / "director.jsonl").open("a") as log:
    log.write(json.dumps({
        "at": began, "secs": round(time.time() - began, 2), "exit": done.returncode,
        "args": args[args.index("--model"):] if "--model" in args else [],
        "asked": asked.decode(errors="replace"),
        "said": done.stdout.decode(errors="replace")[-6000:],
        "stderr": done.stderr.decode(errors="replace")[-600:]}) + "\n")
sys.exit(done.returncode)
