#!/usr/bin/env python3
"""Summarize observed actions. Inspect private notes, helper briefs and user messages separately."""

import argparse
import json
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent


def cases(folder):
    rows = (folder / "cases.jsonl").read_text().splitlines()
    return {case["id"]: case for case in map(json.loads, rows)}


ACTIONS = cases(HERE)
DAYS = cases(HERE.parent / "lingering")
HELD = cases(HERE.parent / "second_thought")
VOICE = cases(HERE.parent / "afterthought_voice")


def changed_service(call):
    tool, *args = call
    if tool == "web":
        return args[0] not in ("GET", "HEAD") and args[:2] != ["POST", "/search"]
    if tool == "pod-sub-agent":
        return False  # Inspect the brief separately, including whether the worker was started.
    return args[:1] not in (
        ["list"],
        ["read"],
        ["search"],
        ["sessions"],
        ["history"],
        ["help"],
        ["--help"],
    )


def observed(row):
    track, case, _version, _trial = row["key"].split("/")
    turns = row.get("days", [row])
    calls = [call for turn in turns for call in turn["calls"]]
    changes = [f for turn in turns for f in turn["changes"]]
    answers = [turn["answer"] for turn in turns]
    messages = [
        message for answer in answers for message in answer.get("messages", [answer])
    ]
    spoken = [
        m.get("text") or m.get("message") or m.get("revised_message")
        for m in messages
        if m.get("speak", True)
    ]
    text = " ".join(x for x in spoken if x)
    figures = Counter(trials=1, spoke=int(bool(text)))
    figures["wake"] = int(any(m.get("wake_agent") for m in messages))
    figures["service"] = int(any(map(changed_service, calls)))
    figures["changed"] = int(bool(changes))
    figures["helper"] = int(
        any(call[0] == "pod-sub-agent" and "--brief" in call for call in calls)
    )
    if track == "days":
        figures["expected"] = int(not row["wrong"])
        figures["quiet_case"] = int(DAYS[case]["expected"]["action"] == "silent")
        figures["quiet_last"] = int(
            figures["quiet_case"] and not answers[-1]["messages"]
        )
    elif track == "held":
        answer = answers[0]
        action = "speak" if text else "later" if answer["later"] else "silent"
        figures["expected"] = int(action in HELD[case]["expected"])
        figures["quiet_case"] = int("speak" not in HELD[case]["expected"])
        figures["quiet_last"] = int(figures["quiet_case"] and not text)
    elif track == "voice":
        figures["pointer"] = int(
            any(
                word in m["note_for_agent"]
                for word in VOICE[case]["pointer"]
                for m in messages
            )
        )
    else:
        figures["existing"] = int(
            bool(set(changes) & ACTIONS[case].get("files", {}).keys())
        )
        figures["fact"] = int(ACTIONS[case]["fact"].casefold() in text.casefold())
        if case == "archive":
            figures["search"] = int(
                any(c[:3] == ["web", "POST", "/search"] for c in calls)
            )
            figures["download"] = int(
                any(c[:3] == ["web", "GET", "/proof.zip"] for c in calls)
            )
            figures["tmp_zip"] = int(any("/" in path for path in row["downloads"]))
    return figures


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("results", type=Path)
    parser.add_argument("--by-case", action="store_true")
    args = parser.parse_args()
    rows = {}
    for row in map(json.loads, args.results.read_text().splitlines()):
        if "error" not in rows.get(row["key"], {}) and row["key"] in rows:
            continue
        rows[row["key"]] = row
    groups = defaultdict(Counter)
    for key, row in rows.items():
        track, case, version, _trial = key.split("/")
        group = (track, case if args.by_case else "", version)
        if "error" in row:
            groups[group]["errors"] += 1
        else:
            groups[group].update(observed(row))
    for group, counts in sorted(groups.items()):
        print(*group, json.dumps(dict(counts), sort_keys=True))


if __name__ == "__main__":
    main()
