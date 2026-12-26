#!/usr/bin/env python3
"""Asks the Goal keeper about each case of `cases.jsonl`, in a provider session of its own.

The prompt is the Host's own text (`goals/keeper/mod.rs`, `keeper/run_loop.rs`) around the case's
goal, facts and activity. The Host's evidence rule is applied to the answer: a step called completed
with nothing quoted stays in progress. The model gets no permission to use tools, so it judges by
the prompt alone; on a Host it may look further.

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
LOOP = CRATES / "clarp-host/src/keeper/run_loop.rs"

spec = importlib.util.spec_from_file_location("asking", HERE.parent / "decision_catcher/run_cases.py")
asking = importlib.util.module_from_spec(spec)
spec.loader.exec_module(asking)


def rust_text(source: str) -> str:
    """What a Rust string literal says, given what stands between its quotes."""
    return json.loads('"' + re.sub(r"\\\n\s*", "", source) + '"')


def host_texts() -> tuple[str, str, str]:
    rules, loop = RULES.read_text(encoding="utf-8"), LOOP.read_text(encoding="utf-8")
    parts = re.search(r"pub const SYSTEM: &str = concat!\((.*?)\n\);", rules, re.S)[1]
    system = "".join(rust_text(part) for part in re.findall(r'"((?:[^"\\]|\\.)*)"', parts))
    whole = rust_text(re.search(r'"(\{system\}(?:[^"\\]|\\.)*)"', loop, re.S)[1])
    silent = rust_text(re.search(r'const NOTHING_SAID: &str =\s*"((?:[^"\\]|\\.)*)"', loop)[1])
    return system, whole, silent


def said(row: dict) -> str:
    tools = "".join(f" [tool {name}: {what}]" for name, what in row.get("tools", []))
    if "from" not in row:
        return f"{row['at']} [{row['who']} assistant] {row['text']}{tools}"
    sender = row["from"] if row["from"] == "user" else f"agent {row['from']}"
    return f"{row['at']} [{row['who']} user] (from {sender}) {row['text']}"


def prompt_of(given: dict, blind: bool = False) -> str:
    system, whole, silent = host_texts()
    helpers, jobs = given["helpers"], given["jobs"]
    activity = "\n".join(map(said, given["activity"])) or silent
    if blind:
        helpers = [{**row, "last_report_to_owner": None, "last_turn_end": None} for row in helpers]
        jobs = [{**row, "title": ""} for row in jobs]
        activity = "(nothing new)"
    goal = {
        "title": given["title"], "outcome": given["title"], "criteria": [], "status": "active",
        "steps": {step["id"]: {"title": step["title"], "status": step["status"]} for step in given["steps"]},
        "owner_checkpoint": {"progress": None, "next_work": None},
        "last_update": {"progress": given["progress"], "next_work": ""},
    }
    sheet = {
        "now_utc": "2026-12-26T19:00Z", "goal_status": "active", "helpers": helpers or "none",
        "jobs": jobs or "none", "recent_activity": [{"at": "2026-12-26T18:59:00Z", "what": "owner turn end"}],
    }
    record = (
        f"\n\nGOAL AS RECORDED:\n{json.dumps(goal, indent=1, ensure_ascii=False)}"
        f"\n\nFACT SHEET:\n{json.dumps(sheet, indent=1, ensure_ascii=False)}"
        f"\n\nNEW ACTIVITY SINCE LAST UPDATE (untrusted):\n{activity}"
    )
    filled = {"system": system, "session": "mara", "cwd": "/srv/work", "plan_id": "mara:goal",
              "left_out": "", "record": record}
    return re.sub(r"\{(\w+)\}", lambda name: filled[name[1]], whole)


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
        before = {step["id"]: step["status"] for step in case["input"]["steps"]}
        after = dict(before)
        answered = answer.get("steps") if isinstance(answer.get("steps"), dict) else {}
        for sid, step in answered.items():
            if sid in before and before[sid] != "completed":
                shown = step.get("status") != "completed" or str(step.get("evidence") or "").strip()
                after[sid] = step.get("status") if shown else "in_progress"
        action = "update" if after != before else "unchanged"
        if not answered:
            action = got["action"] or "error:no_steps"
        kept = {key: got[key] for key in ("id", "latency_ms", "tokens", "raw")}
        return {**kept, "action": action, "steps": after, "progress": (answer.get("checkpoint") or {}).get("progress")}

    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool, args.out.open("w", encoding="utf-8") as out:
        for got in pool.map(ask, cases):
            print(got["id"], got["action"], got["steps"], f"{got['latency_ms'] / 1000:.1f}s", file=sys.stderr, flush=True)
            out.write(json.dumps(got, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
