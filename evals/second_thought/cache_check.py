#!/usr/bin/env python3
"""Measures that telling an agent of its afterthoughts leaves the provider's prompt cache whole.

A session of Claude Code's is made with a long standing instruction, and its next turn is run four times, each in a fork
of its own from the very same history:

- `control`, `control_again`: the user's words alone, worded two ways.
- `told`: the same words after the `<clarp-afterthoughts>` block, as the Host writes it (`told/afterthoughts.rs`,
  `chat_view.rs`).
- `broken`: the user's words, with the block in the standing instruction instead. This is what must not happen, and shows
  that the measurement sees it.

Claude Code by default records a session's system prompt and sends the record on every resume, whatever it is started
with. That is off here (`--system-prompt-snapshot off`), or `broken` would break nothing and the check could not fail.

Then `control` and `told` take one more turn each. It passes when `told` reads as many tokens from the cache as `control`
does, `broken` reads fewer, and the turn after `told` reads all that `told` left, the block included.

    python3 evals/second_thought/cache_check.py --out /var/tmp/cache.json

It needs a signed-in `claude`, uses made-up words only, and takes about a minute. The sessions it makes are removed.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import re
import shutil
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2] / "server-rs/crates"
KERNEL = ROOT / "clarp-kernel/src"
ASKED = "Which of the two ferries should I book? One short sentence."
# Other words than the control's: the very same ones would be read from what the control left.
ASKED_AGAIN = "Which ferry would you take of those two? One short sentence."


def rust_text(source: str) -> str:
    return json.loads('"' + re.sub(r"\\\n\s*", "", source) + '"')


def told(words: str) -> str:
    """The prompt as `chat_view::prompt_with_reminder` frames the block of `told::afterthoughts`."""
    source = (KERNEL / "told/afterthoughts.rs").read_text(encoding="utf-8")
    head = rust_text(re.search(r'String::from\(\s*"(<clarp-afterthoughts>(?:[^"\\]|\\.)*)"', source, re.S)[1])
    view = (KERNEL / "chat_view.rs").read_text(encoding="utf-8")
    frame = {name: re.search(rf'const {name}: &str = "([^"]+)"', view)[1] for name in ("OPEN", "CLOSE")}
    note = "On second thought: on Sundays the early ferry does not sail, so only the 11:40 is left."
    block = f"{head}\n\n[4 min ago] Message to the user (second thought):\n{note}\n</clarp-afterthoughts>"
    return f"{frame['OPEN']}\n{block}\n{frame['CLOSE']}\n\n{words}"


def standing(nonce: str) -> str:
    """A long instruction no run had before, so that nothing is read that this run did not write."""
    lines = [f"Run {nonce}. You help with a made-up ferry timetable. Answer in one short sentence, use no tools."]
    lines += [f"Rule {n}: crossing {n} leaves pier {n % 7} at minute {n * 13 % 60} and takes {20 + n % 9} minutes."
              for n in range(400)]
    return "\n".join(lines)


def turn(cwd: str, model: str, system: str, words: str, *session: str) -> dict:
    ran = subprocess.run(
        ["claude", "-p", "--output-format", "json", "--model", model, "--append-system-prompt", system, "--tools", "",
         "--strict-mcp-config", "--setting-sources", "", "--system-prompt-snapshot", "off", *session],
        input=words, capture_output=True, text=True, timeout=180, cwd=cwd)
    try:
        said = json.loads(ran.stdout)
        said = next(one for one in reversed(said) if one.get("type") == "result") if isinstance(said, list) else said
        usage = said["usage"]
    except (ValueError, KeyError, StopIteration):
        raise SystemExit(f"claude gave no usage (exit {ran.returncode}): {(ran.stdout + ran.stderr)[-600:]}") from None
    if said.get("is_error"):
        raise SystemExit(f"the turn failed: {said.get('result')}")
    return {"session": said["session_id"], "read": usage["cache_read_input_tokens"],
            "written": usage["cache_creation_input_tokens"], "uncached": usage["input_tokens"]}


def judge(runs: dict) -> dict[str, bool]:
    left = runs["told"]["read"] + runs["told"]["written"]
    return {
        "the cache was used at all": runs["control"]["read"] > 0,
        "two controls read the same": runs["control"]["read"] == runs["control_again"]["read"],
        "told reads what the control reads": runs["told"]["read"] == runs["control"]["read"],
        "a changed instruction is seen to break it": runs["broken"]["read"] < runs["control"]["read"],
        "the turn after told reads all it left": runs["after_told"]["read"] >= left,
    }


def measure(cwd: str, model: str) -> dict:
    system = standing(uuid.uuid4().hex)
    base = turn(cwd, model, system, "Two ferries go on Sunday, 08:10 and 11:40. Say OK.", "--session-id",
                str(uuid.uuid4()))
    prompt = told(ASKED)
    fork = ("--resume", base["session"], "--fork-session")
    # The first fork leaves a few tokens that all of them begin with: it goes alone and is compared with none.
    runs = {"base": base, "first": turn(cwd, model, system, "Is either of them late today? One word.", *fork)}
    asked = {"control": (system, ASKED), "control_again": (system, ASKED_AGAIN), "told": (system, prompt),
             "broken": (f"{prompt.removesuffix(ASKED)}{system}", ASKED_AGAIN)}
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        going = {name: pool.submit(turn, cwd, model, *what, *fork) for name, what in asked.items()}
        runs |= {name: one.result() for name, one in going.items()}
        going = {f"after_{name}": pool.submit(turn, cwd, model, system, "Thanks. Say OK.", "--resume",
                                              runs[name]["session"]) for name in ("control", "told")}
        runs |= {name: one.result() for name, one in going.items()}
    return runs


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    default = re.search(r'DEFAULT_MODEL: &str = "([^"]+)"',
                        (ROOT / "clarp-host/src/proactive/mod.rs").read_text(encoding="utf-8"))[1]
    parser.add_argument("--model", default=default, help=f"default: {default}")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--show", action="store_true", help="print the told prompt and ask nothing")
    args = parser.parse_args()
    if args.show:
        print(told(ASKED))
        return 0
    cwd = tempfile.mkdtemp(prefix="cache-check-", dir="/var/tmp")
    try:
        runs = measure(cwd, args.model)
    finally:
        shutil.rmtree(cwd, ignore_errors=True)
        # Claude Code keeps a folder's sessions under its path, with every other sign a dash.
        kept = Path.home() / ".claude/projects" / re.sub(r"[^A-Za-z0-9]", "-", cwd)
        shutil.rmtree(kept, ignore_errors=True)
    checks = judge(runs)
    args.out.write_text(json.dumps({"model": args.model, "runs": runs, "checks": checks}, indent=2) + "\n",
                        encoding="utf-8")
    for name, run in runs.items():
        print(f"{name:14} cache_read {run['read']:>7}  cache_creation {run['written']:>7}  input {run['uncached']:>5}")
    for name, right in checks.items():
        print("ok   " if right else "WRONG", name)
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
