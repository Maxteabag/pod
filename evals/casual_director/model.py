#!/usr/bin/env python3
"""Stands between the sandboxed Host and the model CLI: writes down each start of it, and lets
through a turn of an agent's and the front desk's readings, and nothing else the Host might ask."""

import json
import os
import pathlib
import subprocess
import sys
import time

root = pathlib.Path(__file__).resolve().parent.parent
real, args = "/usr/local/bin/claude", sys.argv[1:]
if "--version" in args:
    os.execv(real, [real, *args])
turn, reading = "--input-format" in args, "--no-session-persistence" in args and "--tools" in args
if not turn and not reading:
    sys.exit("the lab runs turns and readings only")


def note(**what):
    with (root / "model.jsonl").open("a") as log:
        log.write(json.dumps({"at": time.time(), **what}) + "\n")


if turn:
    note(kind="turn", session=os.environ.get("CLARP_SESSION") or os.environ.get("POD_SESSION"),
         fork=os.environ.get("CLARP_FORK") == "1")
    os.execv(real, [real, *args])
asked = sys.stdin.buffer.read()
began = time.time()
done = subprocess.run([real, *args], input=asked, capture_output=True)
sys.stdout.buffer.write(done.stdout)
sys.stdout.flush()
sys.stderr.buffer.write(done.stderr)
note(kind="reading", secs=round(time.time() - began, 2), exit=done.returncode,
     said=done.stdout.decode(errors="replace")[-3000:])
sys.exit(done.returncode)
