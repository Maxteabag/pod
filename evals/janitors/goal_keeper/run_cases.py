#!/usr/bin/env python3
"""Asks the Goal keeper about each case of `cases.jsonl`, in a provider session of its own.

The prompt is the Host's own text (`goals/keeper/mod.rs`, `keeper/asked.rs`) around the case's
goal, facts and activity. As on the Host, an answer that calls a step completed with nothing quoted,
or that holds a card no app can show, goes back to the model once; what then still lacks evidence is
left as it was. The model gets no permission to use tools, so it judges by the prompt alone; on a Host
it may look further.

    python3 evals/janitors/goal_keeper/run_cases.py --model <Janitor Defaults model> --out loop1.jsonl

`--blind` leaves out what was said, what the helpers reported and what the jobs are called.
It needs a signed-in `agy`.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import importlib.util
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
CRATES = HERE.parents[2] / "server-rs/crates"
RULES = CRATES / "clarp-kernel/src/goals/keeper/mod.rs"
ASKED = CRATES / "clarp-host/src/keeper/asked.rs"
ACTIONS = ("resume", "complete", "cancel")

spec = importlib.util.spec_from_file_location("asking", HERE.parent / "decision_catcher/run_cases.py")
asking = importlib.util.module_from_spec(spec)
spec.loader.exec_module(asking)


def rust_text(source: str) -> str:
    """What a Rust string literal says, given what stands between its quotes."""
    return json.loads('"' + re.sub(r"\\\n\s*", "", source) + '"')


def host_texts() -> tuple[str, str, str, str, str]:
    rules, asked = RULES.read_text(encoding="utf-8"), ASKED.read_text(encoding="utf-8")
    parts = re.search(r"pub const SYSTEM: &str = concat!\((.*?)\n\);", rules, re.S)[1]
    system = "".join(rust_text(part) for part in re.findall(r'"((?:[^"\\]|\\.)*)"', parts))
    whole = rust_text(re.search(r'"(\{system\}(?:[^"\\]|\\.)*)"', asked, re.S)[1])
    silent = rust_text(re.search(r'const NOTHING_SAID: &str =\s*"((?:[^"\\]|\\.)*)"', asked)[1])
    before = rust_text(re.search(r'const SAID_BEFORE: &str = "((?:[^"\\]|\\.)*)"', asked)[1])
    again = rust_text(re.search(r'"(\{prompt\}(?:[^"\\]|\\.)*)"', asked, re.S)[1])
    return system, whole, silent, before, again


def said(row: dict) -> str:
    tools = "".join(f" [tool {name}: {what}]" for name, what in row.get("tools", []))
    if "from" not in row:
        return f"{row['at']} [{row['who']} assistant] {row['text']}{tools}"
    sender = row["from"] if row["from"] == "user" else f"agent {row['from']}"
    return f"{row['at']} [{row['who']} user] (from {sender}) {row['text']}"


def prompt_of(given: dict, blind: bool = False) -> str:
    system, whole, silent, before, _ = host_texts()
    helpers, jobs = given["helpers"], given["jobs"]
    earlier = "\n".join(map(said, given.get("said_before", [])))
    activity = "\n".join(map(said, given["activity"])) or silent + (f"\n{before}\n{earlier}" if earlier else "")
    status = given.get("status", "active")
    if blind:
        helpers = [{**row, "last_report_to_owner": None, "last_turn_end": None} for row in helpers]
        jobs = [{**row, "title": ""} for row in jobs]
        activity = "(nothing new)"
    goal = {
        "title": given["title"], "outcome": given["title"], "criteria": [], "status": status,
        "steps": {step["id"]: {"title": step["title"], "status": step["status"]} for step in given["steps"]},
        "owner_checkpoint": {"progress": None, "next_work": None},
        "last_update": {"progress": given["progress"], "next_work": ""},
    }
    sheet = {
        "now_utc": "2026-12-26T19:00Z", "goal_status": status, "helpers": helpers or "none",
        "jobs": jobs or "none", "recent_activity": given.get("recent_activity", [{"at": "2026-12-26T18:59:00Z", "what": "owner turn end"}]),
        "hours_since_anything_happened": given.get("quiet_hours", 0),
        "owner": given.get("owner", {"state_now": "done", "last_turn_ended_at": "2026-12-26T18:59:00Z"}),
        "how_it_goes_on": {"state": "not_enrolled", "reason": "", "since": None, "due_at": None,
                           "waits_for": None, **given.get("how_it_goes_on", {})},
        **({"earlier_questions": given["earlier_questions"]} if "earlier_questions" in given else {}),
        "goal_questions_waiting_for_the_user": given.get("questions_waiting", 0),
        "you_can_ask_the_user": given.get("can_ask", True),
    }
    record = (
        f"\n\nGOAL AS RECORDED:\n{json.dumps(goal, indent=1, ensure_ascii=False)}"
        f"\n\nFACT SHEET:\n{json.dumps(sheet, indent=1, ensure_ascii=False)}"
        f"\n\nNEW ACTIVITY SINCE LAST UPDATE (untrusted):\n{activity}"
    )
    filled = {"system": system, "session": "mara", "cwd": "/srv/work", "plan_id": "mara:goal",
              "left_out": "", "record": record}
    return re.sub(r"\{(\w+)\}", lambda name: filled[name[1]], whole)


def wrong_with(answer: dict, given: dict) -> list[str]:
    """What the Host would send back (`judged` in `run_loop.rs`, `drafted` in `question.rs`)."""
    steps, card = answer.get("steps"), answer.get("ask_user")
    done = {step["id"] for step in given["steps"] if step["status"] == "completed"}
    wrong = [f"step {sid} is called completed with no evidence quoted: quote what shows it, or give the status "
             "the record shows" for sid, step in (steps if isinstance(steps, dict) else {}).items()
             if sid not in done and step.get("status") == "completed" and not str(step.get("evidence") or "").strip()]
    if not card:
        return wrong
    ids = [option.get("id") for option in card.get("options") or []]
    if not given.get("can_ask", True):
        wrong.append("ask_user: the user is not asked about this goal: its `you_can_ask_the_user` is false")
    elif not 2 <= len(ids) <= 3 or len(set(ids)) != len(ids) or not set(ids) <= set(ACTIONS):
        wrong.append(f"ask_user: it needs 2 or 3 buttons with different ids of {', '.join(ACTIONS)}")
    elif not card.get("title") or not card.get("question"):
        wrong.append("ask_user: its title or question is missing")
    return wrong


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--model", required=True, help="the model of the Host's Janitor Defaults")
    parser.add_argument("--out", type=Path, required=True, help="predictions JSONL to write")
    parser.add_argument("--blind", action="store_true", help="without what was said")
    parser.add_argument("--only", nargs="*", help="case ids")
    parser.add_argument("--parallel", type=int, default=6)
    parser.add_argument("--timeout", type=int, default=120, help="seconds a case may take")
    args = parser.parse_args()
    lines = (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()
    cases = [c for c in map(json.loads, filter(None, lines)) if not args.only or c["id"] in args.only]

    def ask(case: dict) -> dict:
        got = asking.run(case, args.model, args.timeout, lambda given: prompt_of(given, args.blind))
        answer = asking.verdict_of(got["raw"])
        wrong = wrong_with(answer, case["input"])
        if wrong:
            first, again = got, host_texts()[4].replace("{}", "\n- ".join(wrong))
            again = again.replace("{answer}", first["raw"])
            got = asking.run(case, args.model, args.timeout,
                             lambda given: again.replace("{prompt}", prompt_of(given, args.blind)))
            got = {**got, **{key: got[key] + first[key] for key in ("latency_ms", "tokens")}}
            answer = asking.verdict_of(got["raw"])
            wrong = wrong_with(answer, case["input"])
        before = {step["id"]: step["status"] for step in case["input"]["steps"]}
        after = dict(before)
        answered = answer.get("steps") if isinstance(answer.get("steps"), dict) else {}
        for sid, step in answered.items():
            if sid in before and before[sid] != "completed":
                shown = step.get("status") != "completed" or str(step.get("evidence") or "").strip()
                after[sid] = step.get("status") if shown else before[sid]
        action = "update" if after != before else "unchanged"
        if not answered:
            action = got["action"] or "error:no_steps"
        kept = {key: got[key] for key in ("id", "latency_ms", "tokens", "raw")}
        if case["input"].get("status", "active") != "active":
            # Of a goal that rests the Host writes nothing.
            after, action = before, "unchanged" if answered else action
        card = None if any(why.startswith("ask_user") for why in wrong) else answer.get("ask_user")
        return {**kept, "action": action, "steps": after, "card": card,
                "look_again_hours": answer.get("look_again_hours"),
                "progress": (answer.get("checkpoint") or {}).get("progress")}

    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool, args.out.open("w", encoding="utf-8") as out:
        for got in pool.map(ask, cases):
            print(got["id"], got["action"], got["steps"], "asks" if got["card"] else "-", got["look_again_hours"],
                  f"{got['latency_ms'] / 1000:.1f}s", file=sys.stderr, flush=True)
            out.write(json.dumps(got, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
