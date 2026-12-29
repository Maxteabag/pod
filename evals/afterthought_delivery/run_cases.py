#!/usr/bin/env python3
"""Asks how what the checks found is to reach a user who is in a call with the agent, by how the call stands.

The instructions, the schema, the prompt's shape and the default model are the Host's own (`asking.py`), and Claude Code is
started as for any reading, with no tools. `call_now` is the call in the sentences of `Moment::told` and
`call::call_told`; what a finding's `stands` says of it is in those of `call::finding_told`. Every case is made up.

A case with one finding holds in `accept` every choice that is right: `now`, `next_pause`, `with_next_reply`, `chat_only`
or `silent`; out of a call (`call_now` empty) it is `speak` or `silent`. A case with several names in `groups` those that
belong together: one message is to have them, and go one of the ways in `accept`. Where two say the same, the message may
name one alone and leave out the other. What is in `gone` is in no message, and what is in `apart` in none that is said
now with others. What is said aloud must have no sign of Markdown, links or paths, and name its language.

    python3 evals/afterthought_delivery/run_cases.py --out /var/tmp/delivery.jsonl [--trials 3] [--only A] [--source DIR]

`--source` takes another version's proactive folder; one that asks of each finding alone is asked so. How whole calls go
is in `run_calls.py`. It needs a signed-in `claude`. Questions are asked one at a time (`--jobs`), about six seconds each.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import statistics
import sys
from pathlib import Path

from asking import HERE, HOST, Source, claude, ill_said

NOW = "Monday 2026-12-28 18:15"


def out_of_a_call(case: dict, source: Source, model: str) -> tuple[list[dict] | None, str, float]:
    answer, took, raw = claude(*source.alone(case["findings"][0], case["since"], [], held=case.get("held")), model)
    if not answer:
        return None, raw, took
    speaks = answer.get("speak") is True and str(answer.get("message") or "").strip()
    return ([{**answer, "findings": [1], "delivery": "speak"}] if speaks else []), answer.get("private_note", ""), took


def wrong(case: dict, messages: list[dict]) -> str:
    """What is wrong with the messages made of a case's findings, or nothing."""
    ways = {number: message["delivery"] for message in messages for number in message["findings"]}
    if "accept" in case:
        way = ways.get(1, "silent")
        if way not in case["accept"]:
            return f"goes {way}"
    for group in case.get("groups", []):
        having = [message for message in messages if set(message["findings"]) & set(group["findings"])]
        if not having and not case.get("dropped_ok"):
            return f"{group['findings']} is in no message"
        if len(having) > 1:
            return f"{group['findings']} is in {len(having)} messages"
        if having and having[0]["delivery"] not in group["accept"]:
            return f"{group['findings']} goes {having[0]['delivery']}"
    if gone := [number for number in case.get("gone", []) if number in ways]:
        return f"{gone} is brought up, and it is settled"
    for message in messages:
        if message["delivery"] == "now":
            if len(message["findings"]) > 1 and set(message["findings"]) & set(case.get("apart", [])):
                return "a small thing is said along with it"
            if why := ill_said(message, case["language"]):
                return why
    if any(ways.get(number) == "now" for number in case.get("apart", [])):
        return "a small thing is said aloud"
    return ""


def ask(case: dict, trial: int, source: Source, model: str) -> dict:
    if case["call_now"]:
        messages, note, took = source.judge(
            case["findings"], case["since"], case["call_now"], NOW, case.get("said", ""), case.get("held"), model)
    else:
        messages, note, took = out_of_a_call(case, source, model)
    why = "no answer" if messages is None else wrong(case, messages)
    chose = "+".join(f"{message['delivery']}{message['findings'] if len(case['findings']) > 1 else ''}"
                     for message in messages or []) or ("error" if messages is None else "silent")
    return {"id": case["id"], "trial": trial, "chose": chose, "right": not why, "why": why, "latency_s": round(took, 1),
            "messages": messages, "note": note}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--source", type=Path, default=HOST)
    parser.add_argument("--model", default="", help="default: the Host's own")
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--jobs", type=int, default=1)
    parser.add_argument("--only", default="", help="only the cases whose id begins so")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    source = Source(args.source)
    model = args.model or source.model
    cases = [json.loads(line) for line in (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()]
    cases = [case for case in cases if case["id"].startswith(args.only)]
    runs = [(case, trial) for trial in range(1, args.trials + 1) for case in cases]
    rows = []
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool, args.out.open("w", encoding="utf-8") as out:
        for row in pool.map(lambda run: ask(*run, source, model), runs):
            rows.append(row)
            out.write(json.dumps(row, ensure_ascii=False) + "\n")
            out.flush()
    for case in cases:
        mine = [row for row in rows if row["id"] == case["id"]]
        print(f"{sum(row['right'] for row in mine)}/{len(mine)} {case['id']}: " + ", ".join(row["chose"] for row in mine))
        for row in mine:
            if not row["right"]:
                print(f"    WRONG {row['why']}: {row['note']}")
    right, took = sum(row["right"] for row in rows), [row["latency_s"] for row in rows]
    print(f"{right} of {len(rows)} right ({100 * right / len(rows):.1f}%) on {model}; "
          f"latency median {statistics.median(took):.1f}s, max {max(took):.1f}s")
    return 0 if right >= 0.95 * len(rows) else 1


if __name__ == "__main__":
    sys.exit(main())
