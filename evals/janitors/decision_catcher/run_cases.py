#!/usr/bin/env python3
"""Asks the Decision Catcher about each case of `cases.jsonl`, in a provider session of its own.

Every case is sent as the Host sends it: the prompt and trigger files are the Host's own and the
payload has the fields `decision_catcher.rs` gives it. The verdicts are written as predictions for
`run_eval.py`. The model gets no permission to use tools, so nothing reaches the Host of this machine.

    python3 evals/janitors/decision_catcher/run_cases.py --model <Janitor Defaults model> --out loop1.jsonl

It needs a signed-in `agy`.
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
from pathlib import Path

HERE = Path(__file__).resolve().parent
PROMPTS = HERE.parents[2] / "server-rs/crates/clarp-host/src/features/intentions"


def prompt_of(given: dict) -> str:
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
    instructions = (PROMPTS / "decision-catcher-prompt.txt").read_text(encoding="utf-8")
    return f"{instructions}\n\n{trigger.replace('{payload}', payload)}"


def verdict_of(text: str) -> dict:
    """The JSON object in an answer, read as leniently as the Host reads it."""
    try:
        found = json.loads(text[text.index("{"):text.rindex("}") + 1])
    except ValueError:
        return {"action": "error:not_json"}
    return found if isinstance(found, dict) else {"action": "error:not_an_object"}


def run(case: dict, model: str, seconds: int, prompt_for=prompt_of) -> dict:
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLARP_", "POD_", "CLAUDE"))}
    start = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="harbor-", dir="/var/tmp") as cwd:
        command = ["agy", "-p", prompt_for(case["input"]), "--model", model, "--output-format", "json", "--no-server"]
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
    text = said.get("response", "")
    verdict = verdict_of(text) if said.get("status") == "SUCCESS" else {"action": f"error:{said.get('status')}"}
    usage = said.get("usage", {})
    return {
        "id": case["id"],
        "action": verdict.get("action"),
        "response_type": verdict.get("response_type"),
        "message_id": verdict.get("message_id"),
        "form_id": verdict.get("form_id"),
        "title": verdict.get("title", ""),
        "question": verdict.get("question", ""),
        "options": [option.get("label", "") for option in verdict.get("options") or []],
        "latency_ms": round((time.monotonic() - start) * 1000),
        "tokens": usage.get("input_tokens", 0) + usage.get("cache_read_tokens", 0) + usage.get("output_tokens", 0),
        "raw": text,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--model", required=True, help="the model of the Host's Janitor Defaults")
    parser.add_argument("--out", type=Path, required=True, help="predictions JSONL to write")
    parser.add_argument("--only", nargs="*", help="case ids")
    parser.add_argument("--parallel", type=int, default=6)
    parser.add_argument("--timeout", type=int, default=120, help="seconds a case may take")
    args = parser.parse_args()
    lines = (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()
    cases = [c for c in map(json.loads, filter(None, lines)) if not args.only or c["id"] in args.only]
    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool, args.out.open("w", encoding="utf-8") as out:
        for got in pool.map(lambda case: run(case, args.model, args.timeout), cases):
            print(got["id"], got["action"], got["response_type"] or "", f"{got['latency_ms'] / 1000:.1f}s",
                  file=sys.stderr, flush=True)
            out.write(json.dumps(got, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
