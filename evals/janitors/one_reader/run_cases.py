#!/usr/bin/env python3
"""Asks one reader to do the work of three janitors, on the cases each of them has.

The Decision Catcher, the Storyteller and the Goal keeper all read a turn that has just ended. Here
one model gets the prompts of all three as the Host has them, with the same turn for each, and gives
the three answers at once. The answer to the case's own janitor is written as its prediction, so
`run_eval.py` scores the one reader exactly as it scores that janitor. No Host runs this: it shows
whether the three could be merged.

    python3 evals/janitors/one_reader/run_cases.py --janitor storyteller --model <model> --out one.jsonl
    python3 evals/janitors/run_eval.py --janitor storyteller --predictions one.jsonl

What follows `--janitor NAME` is given to that janitor's own runner. It needs a signed-in `agy`.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
JOBS = {"decision_catcher": "card", "storyteller": "story", "goal_keeper": "goal"}


def load(name: str):
    spec = importlib.util.spec_from_file_location(name, HERE.parent / name / "run_cases.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


RUNNERS = {name: load(name) for name in JOBS}
asking = RUNNERS["decision_catcher"]
ask_once = asking.run


def turn_of(janitor: str, given: dict) -> list[dict]:
    """The chat a case is about, as the Decision Catcher is shown one."""
    if janitor == "decision_catcher":
        return given["conversation"]
    if janitor == "storyteller":
        rows = [("user", given.get("user_prompt", "")), ("assistant", given["final_reply"])]
        rows += [("user" if row["from"] == "user" else "assistant", row["text"]) for row in given.get("said_since", [])]
    else:
        rows = [("user" if "from" in row else "assistant", row["text"]) for row in given["activity"]
                if row.get("from", "user") == "user" and row["who"].startswith("owner")]
    return [{"id": f"m{n}", "role": role, "text": text} for n, (role, text) in enumerate(rows, 1)]


def records_of(janitor: str, given: dict) -> dict[str, dict]:
    """What each job is given of the case. A job the case holds nothing for is not asked."""
    turn = turn_of(janitor, given)
    said = [row["text"] for row in turn if row["role"] == "assistant"]
    asked = [row["text"] for row in turn if row["role"] == "user"]
    records = {}
    if said:
        records["decision_catcher"] = {"conversation": turn, "cards": []}
        records["storyteller"] = {"visual_candidates": [], "persona": "Harbor", "final_reply": said[-1],
                                  "user_prompt": asked[-1] if asked else ""}
    records[janitor] = given
    return records


def merged(prompts: dict[str, str]) -> str:
    jobs = "\n\n".join(f"===== JOB {JOBS[name]} =====\n{prompt}" for name, prompt in prompts.items())
    shape = ", ".join(f'"{JOBS[name]}": <the JSON object JOB {JOBS[name]} asks for>' for name in prompts)
    return (
        "You read a turn of an agent that has just ended, once, for the jobs below. Each job says what it is for, "
        "what it is given and what it answers. Do every job as it says, on its own terms. You see what you bring "
        "the user in one job when you do the next: do not bring them the same thing twice.\n\n"
        f"{jobs}\n\n===== YOUR ANSWER =====\nAnswer all jobs in one JSON object and nothing else: {{{shape}}}"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--janitor", choices=JOBS, required=True, help="whose cases are asked")
    args, rest = parser.parse_known_args()

    def run(case: dict, model: str, seconds: int, prompt_for, tool: str = "agy") -> dict:
        def prompt(given: dict) -> str:
            records = records_of(args.janitor, given)
            own = {name: prompt_for if name == args.janitor else RUNNERS[name].prompt_of for name in records}
            return merged({name: own[name](record) for name, record in records.items()})

        got = ask_once(case, model, seconds, prompt, tool)
        answer = asking.verdict_of(got["raw"])
        part = answer.get(JOBS[args.janitor])
        part = part if isinstance(part, dict) else {"action": got["action"] or "error:no_answer"}
        card = {key: part.get(key) for key in ("action", "response_type", "message_id", "form_id")}
        words = {"title": part.get("title") or "", "question": part.get("question") or "",
                 "options": [option.get("label", "") for option in part.get("options") or []]}
        return {**got, **card, **words, "raw": json.dumps(part, ensure_ascii=False), "all": got["raw"]}

    runner = RUNNERS[args.janitor]
    asking.run = run
    # The keeper's runner has a copy of the Decision Catcher's of its own.
    for module in (runner, getattr(runner, "asking", runner)):
        module.run = run
    sys.argv = [sys.argv[0], *rest]
    return runner.main()


if __name__ == "__main__":
    sys.exit(main())
