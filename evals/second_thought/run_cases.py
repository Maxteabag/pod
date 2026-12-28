#!/usr/bin/env python3
"""Asks whether held Second Thoughts are still worth saying, one question a case of `cases.jsonl`,
and whether the agent itself has to act on them at once.

The instructions, the schema, the prompt's shape and the default model are the Host's own
(`proactive/release.rs`, `proactive/freshness.rs`, `proactive/wake.rs`, `proactive/mod.rs`, `claude/mod.rs`), and Claude Code is started as for
any reading, with no tools. `expected` holds the answers that are right: `speak`, `silent` or `later`. `wake`, where a
case has it, is whether the agent is to be woken. `shown` is what the user was brought besides the chat's messages. Every case is made up.

    python3 evals/second_thought/run_cases.py --out /var/tmp/held.jsonl

It needs a signed-in `claude`, asks every case at once and takes under a minute.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
HOST = HERE.parents[1] / "server-rs/crates/clarp-host/src/proactive"
SOURCE = (HOST / "release.rs").read_text(encoding="utf-8")
WAKE_SOURCE = (HOST / "wake.rs").read_text(encoding="utf-8")


def rust_text(source: str) -> str:
    return json.loads('"' + re.sub(r"\\\n\s*", "", source) + '"')


def constant(source: str, name: str) -> str:
    text = re.search(rf'const {name}: &str\s*=\s*"((?:[^"\\]|\\.)*)"', source, re.S)[1]
    return rust_text(re.sub(r"(?<!\\)\n", r"\\n", text))


WEIGH = constant((HOST / "freshness.rs").read_text(encoding="utf-8"), "WEIGH")
VOICE = constant((HOST / "mod.rs").read_text(encoding="utf-8"), "VOICE")
INSTRUCTIONS = f"{constant(SOURCE, 'RELEASED')}\n\n{VOICE}\n\n{constant(WAKE_SOURCE, 'WAKE')}\n\n{WEIGH}"
SCHEMA = re.search(r'const RELEASED_SCHEMA: &str = r#"(.*?)"#;', SOURCE, re.S)[1]
CLAUDE = (HERE.parents[1] / "server-rs/crates/clarp-backend/src/claude/mod.rs").read_text(encoding="utf-8")
SYSTEM = rust_text(re.search(r'const READ_SYSTEM_PROMPT: &str =\s*"((?:[^"\\]|\\.)*)"', CLAUDE, re.S)[1])
SHAPE = rust_text(re.search(r'"(It is now \{now\}(?:[^"\\]|\\.)*)"', SOURCE, re.S)[1])


SHOWN = re.search(r'const SHOWN: &str = "((?:[^"\\]|\\.)*)"',
                  (HOST / "second_thought.rs").read_text(encoding="utf-8"), re.S)[1]


def ask(case: dict, model: str) -> dict:
    given = dict(case["input"])
    filled = {**given, "at": given["found_at"], "waiting": given["waiting"] + "\n", "for_agent": ""}
    asked = re.sub(r"\{(\w+)\}", lambda name: filled[name[1]], SHAPE)
    if given.get("shown"):
        asked += SHOWN.replace("{shown}", given["shown"])
    prompt = (f"{INSTRUCTIONS}\n{asked}\nReturn only the assistant answer as one JSON object matching this "
              f"exact schema: {SCHEMA}")
    began = time.monotonic()
    with tempfile.TemporaryDirectory(dir="/var/tmp") as empty:
        ran = subprocess.run(
            ["claude", "-p", "--no-session-persistence", "--strict-mcp-config", "--tools", "",
             "--disable-slash-commands", "--setting-sources", "", "--system-prompt",
             SYSTEM, "--model", model],
            input=prompt, capture_output=True, text=True, timeout=120, cwd=empty)
    found = re.search(r"\{.*\}", ran.stdout, re.S)
    try:
        answer = json.loads(found[0]) if found else {}
    except json.JSONDecodeError:
        answer = {}
    action = "error" if not answer else "silent"
    if answer.get("speak") is True and str(answer.get("message") or "").strip():
        action = "speak"
    elif answer.get("later") is True:
        action = "later"
    wake = action == "speak" and answer.get("wake_agent") is True
    right = action in case["expected"] and case.get("wake", wake) == wake
    return {"id": case["id"], "action": action, "wake": wake, "right": right, "answer": answer,
            "latency_ms": round((time.monotonic() - began) * 1000),
            **({} if answer else {"raw": (ran.stdout + ran.stderr)[-400:]})}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    default = re.search(r'"(claude-[^"]+)"', (HOST / "mod.rs").read_text(encoding="utf-8"))[1]
    parser.add_argument("--model", default=default, help=f"default: {default}")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    cases = [json.loads(line) for line in (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()]
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        rows = list(pool.map(lambda case: ask(case, args.model), cases))
    args.out.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows), encoding="utf-8")
    for row in rows:
        said = row["answer"].get("message") or row["answer"].get("private_note") or row.get("raw", "")
        print("ok   " if row["right"] else "WRONG", row["id"], row["action"], "+wake" if row["wake"] else "", f"{row['latency_ms'] / 1000:.0f}s", said)
    right = sum(row["right"] for row in rows)
    print(f"{right} of {len(rows)} right on {args.model}")
    return 0 if right == len(rows) else 1


if __name__ == "__main__":
    sys.exit(main())
