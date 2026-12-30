#!/usr/bin/env python3
"""Asks the Decision Catcher about each case of `cases.jsonl`, in a provider session of its own.

Every case is sent as the Host sends it: the prompt and trigger files are the Host's own and the
payload has the fields `decision_catcher.rs` gives it. The verdicts are written as predictions for
`run_eval.py`. The model gets no permission to use tools, so nothing reaches the Host of this machine.

    python3 evals/janitors/decision_catcher/run_cases.py --model <the Janitor Default it follows> --out loop1.jsonl

It needs a signed-in `claude`, or `agy` with `--tool agy`.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from functools import partial
from pathlib import Path

HERE = Path(__file__).resolve().parent
PROMPTS = HERE.parents[2] / "server-rs/crates/clarp-host/src/features/intentions"


def prompt_of(given: dict, instructions: Path = PROMPTS / "decision-catcher-prompt.txt") -> str:
    """The Host's message for a case: the replies after the user's last words are the new ones."""
    rows = [dict(row) for row in given["conversation"]]
    last_user = max((n for n, row in enumerate(rows) if row["role"] == "user"), default=-1)
    for row in rows[last_user + 1:]:
        if "to_another_agent" not in row:
            row["new"] = True
    said = {"conversation": rows, "artifacts": given.get("artifacts", []), "cards": given["cards"]}
    payload = json.dumps(said, indent=2, ensure_ascii=False)
    trigger = (PROMPTS / "decision-catcher-trigger.txt").read_text(encoding="utf-8").rstrip()
    trigger = trigger.replace("{session}", "harbor").replace("{cwd}", "/srv/harbor")
    return f"{instructions.read_text(encoding='utf-8')}\n\n{trigger.replace('{payload}', payload)}"


def verdict_of(text: str) -> dict:
    """The JSON object in an answer, read as leniently as the Host reads it."""
    try:
        found = json.loads(text[text.index("{"):text.rindex("}") + 1])
    except ValueError:
        return {"action": "error:not_json"}
    return found if isinstance(found, dict) else {"action": "error:not_an_object"}


def command_of(tool: str, model: str, prompt: str) -> list[str]:
    if tool == "agy":
        return ["agy", "-p", prompt, "--model", model, "--output-format", "json", "--no-server"]
    return ["claude", "-p", prompt, "--model", model, "--output-format", "json", "--no-session-persistence",
            "--strict-mcp-config", "--tools", "", "--disable-slash-commands", "--setting-sources", ""]


def answer_of(tool: str, said: dict) -> tuple[str, str, int]:
    """How a run ended, what it answered, and the tokens it read and wrote."""
    usage = said.get("usage") or {}
    if tool == "agy":
        counted = ("input_tokens", "cache_read_tokens", "output_tokens")
        status, text = said.get("status"), said.get("response", "")
    else:
        counted = ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens")
        status = said.get("status") or ("ERROR" if said.get("is_error", True) else "SUCCESS")
        text = said.get("result") or ""
    return status, text, sum(usage.get(kind) or 0 for kind in counted)


def run(case: dict, model: str, seconds: int, prompt_for=prompt_of, tool: str = "agy") -> dict:
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLARP_", "POD_", "CLAUDE"))}
    start = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="harbor-", dir="/var/tmp") as cwd:
        command = command_of(tool, model, prompt_for(case["input"]))
        ran = subprocess.Popen(command, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL, text=True, start_new_session=True)
        try:
            said = json.loads(ran.communicate(timeout=seconds)[0])
        except subprocess.TimeoutExpired:
            os.killpg(ran.pid, signal.SIGKILL)  # with what it started itself
            ran.wait()
            said = {"status": "TIMEOUT"}
        except json.JSONDecodeError:
            said = {"status": "ERROR"}
    status, text, tokens = answer_of(tool, said)
    verdict = verdict_of(text) if status == "SUCCESS" else {"action": f"error:{status}"}
    return {
        "id": case["id"],
        "action": verdict.get("action"),
        "response_type": verdict.get("response_type"),
        "message_id": verdict.get("message_id"),
        "form_id": verdict.get("form_id"),
        "title": verdict.get("title", ""),
        "question": verdict.get("question", ""),
        "context": verdict.get("context", ""),
        "open_cards": verdict.get("open_cards") or [],
        "options": [option.get("label", "") for option in verdict.get("options") or []],
        "latency_ms": round((time.monotonic() - start) * 1000),
        "tokens": tokens,
        "raw": text,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--model", required=True, help="the model of the Janitor Default it follows")
    parser.add_argument("--tool", choices=("claude", "agy"), default="claude", help="the CLI that runs the model")
    parser.add_argument("--instructions", type=Path, default=PROMPTS / "decision-catcher-prompt.txt",
                        help="the prompt to run, to compare another version of it")
    parser.add_argument("--out", type=Path, required=True, help="predictions JSONL to write")
    parser.add_argument("--only", nargs="*", help="case ids")
    parser.add_argument("--parallel", type=int, default=6)
    parser.add_argument("--timeout", type=int, default=120, help="seconds a case may take")
    args = parser.parse_args()
    lines = (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()
    cases = [c for c in map(json.loads, filter(None, lines)) if not args.only or c["id"] in args.only]
    ask = partial(run, model=args.model, seconds=args.timeout, tool=args.tool,
                  prompt_for=partial(prompt_of, instructions=args.instructions))
    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool, args.out.open("w", encoding="utf-8") as out:
        for got in pool.map(ask, cases):
            print(got["id"], got["action"], got["response_type"] or "", f"{got['latency_ms'] / 1000:.1f}s",
                  file=sys.stderr, flush=True)
            out.write(json.dumps(got, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
