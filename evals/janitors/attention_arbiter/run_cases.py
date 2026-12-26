#!/usr/bin/env python3
"""Asks the Attention Arbiter about each case of `cases.jsonl`, in a provider session of its own.

The instructions and the schema are the Host's own (`pusher/attention-arbiter-prompt.txt`,
`pusher/attention_arbiter.rs`), and a case is the candidate the Host would send. `RING_URGENT` and
`PUSH_NOW` are the action `push`, `SILENT` is `silent`. It needs a signed-in `agy`.

    python3 evals/janitors/attention_arbiter/run_cases.py --model <Janitor Defaults model> --out loop1.jsonl
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "decision_catcher"))
from run_cases import run, verdict_of  # noqa: E402

PUSHER = HERE.parents[2] / "server-rs/crates/clarp-host/src/pusher"
SCHEMA = re.search(r'SCHEMA: &str = r#"(.+?)"#;', (PUSHER / "attention_arbiter.rs").read_text(encoding="utf-8"))[1]
ACTIONS = {"RING_URGENT": "push", "PUSH_NOW": "push", "SILENT": "silent"}
USUAL = {
    "event_kind": "reply", "agent_name": "Harbor", "agent_id": "a1", "session": "harbor", "message": "",
    "desk_active": False, "last_read_age_secs": 1800, "active_voice_call": False, "local_time_hhmm": "14:20",
    "recent_pushes_10m": 0, "recent_agent_pushes_10m": 0, "is_janitor": False, "static_alert_on": True,
    "is_explicit_approval_gate": False, "decision_age_secs": None, "asked_from_desktop": False,
    "asked_again_if_silent": False, "earlier_silences": 0,
}


def prompt_of(given: dict, instructions: Path) -> str:
    candidate = json.dumps({"candidate": {**USUAL, **given}}, indent=2, ensure_ascii=False)
    return (f"{instructions.read_text(encoding='utf-8')}\n\n{candidate}\n\n"
            f"Return only a JSON answer matching this schema: {SCHEMA}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--model", required=True, help="the model of the Host's Janitor Defaults")
    parser.add_argument("--out", type=Path, required=True, help="predictions JSONL to write")
    parser.add_argument("--instructions", type=Path, default=PUSHER / "attention-arbiter-prompt.txt",
                        help="another version of the instructions, to compare with")
    parser.add_argument("--parallel", type=int, default=6)
    parser.add_argument("--timeout", type=int, default=120, help="seconds a case may take")
    args = parser.parse_args()
    cases = [json.loads(line) for line in (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines() if line]
    ask = lambda case: run(case, args.model, args.timeout, lambda given: prompt_of(given, args.instructions))  # noqa: E731
    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool, args.out.open("w", encoding="utf-8") as out:
        for got in pool.map(ask, cases):
            verdict = verdict_of(got["raw"])
            row = {"id": got["id"], "action": ACTIONS.get(verdict.get("decision"), "error"),
                   "decision": verdict.get("decision"), "reasoning": verdict.get("reasoning"),
                   "latency_ms": got["latency_ms"], "tokens": got["tokens"]}
            print(row["id"], row["decision"], file=sys.stderr, flush=True)
            out.write(json.dumps(row, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
