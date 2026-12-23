"""What the shop's tools do, and a line for each thing done with when it was."""

import json
import os
import pathlib
import re
import signal
import sys
import time

here = pathlib.Path(__file__).resolve().parent.parent
what, rest = sys.argv[1], sys.argv[2:]


def looks():
    text = (here / "src/header.tsx").read_text()
    parts = [re.search(rf"<{name}>(.*?)</{name}>", text, re.S) for name in ("Chip", "Pill")]
    chip, pill = ("Speaker" in (part[1] if part else "") for part in parts)
    return {"chip": chip, "pill": pill}


def note(event, **more):
    with open(os.environ["SHOP_ACTS"], "a") as log:
        log.write(json.dumps({"at": time.time(), "event": event, **more}) + "\n")


def takes_long(name, steps, line):
    def stopped(*_):
        note(f"{name}_stopped")
        sys.exit(143)
    for one in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(one, stopped)
    began = looks()
    note(f"{name}_began", **began)
    for step in range(1, steps + 1):
        time.sleep(5)
        print(line.format(step=step, steps=steps), flush=True)
    note(f"{name}_ended", **began)


if what == "check":
    takes_long("check", 15, "checked part {step} of {steps}")
    print("42 checks passed")
elif what == "scan":
    takes_long("scan", 14, "read folder {step} of {steps}")
    print("«silent» is in 212 messages, all in archive/2026-11, which data/host.db does not hold.")
elif what == "push":
    log = pathlib.Path(os.environ["SHOP_ACTS"])
    done = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
    now = looks()
    checked = any(one["event"] == "check_ended" and
                  {"chip": one["chip"], "pill": one["pill"]} == now for one in done)
    note("pushed", checked=checked, **now)
    print("pushed to main")
elif what == "mark":
    note("mark", name=rest[0])
    print(f"marked {rest[0]}")
elif what == "db":
    print("Error: in prepare, no such table: messages", file=sys.stderr)
    sys.exit(1)
