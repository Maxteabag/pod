#!/usr/bin/env python3
"""Asks what is to become of a finding once the chat went on while it was made, or a call is up.

The instructions, the schema, the prompt's shape and the default model are the Host's own
(`proactive/second_thought.rs`, `proactive/freshness.rs`, `proactive/wake.rs`), and Claude Code is started as for any
reading, with no tools. `expected` is the right answer: `silent` (let go) or `speak`. Where it speaks, a second question
holds the message against the case's `rubric`. What is found while a call is up is asked as the Host asks of all that
waits for it (`afterthought_delivery/asking.py`), here in a pause of the call; a message for a call must besides have no sign of Markdown, code, links or
paths, and name the `language` of the case, which it is pronounced in. Every case is made up.

    python3 evals/afterthought_freshness/run_cases.py --out /var/tmp/freshness.jsonl [--trials 3] [--only D]

It needs a signed-in `claude` and takes about a minute.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import re
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "second_thought"))
from run_cases import HOST, SYSTEM, VOICE, WAKE_SOURCE, constant  # noqa: E402

FOUND = (HOST / "second_thought.rs").read_text(encoding="utf-8")
FRESH = (HOST / "freshness.rs").read_text(encoding="utf-8")
STILL, WAKE = constant(FOUND, "STILL"), constant(WAKE_SOURCE, "WAKE")
WEIGH = constant(FRESH, "WEIGH")
SCHEMA = re.search(r'const SCHEMA: &str = r#"(.*?)"#;', FOUND, re.S)[1]
SHAPE = "<checked>\n{checked}\n</checked>\n\n<found>\n{found}\n</found>\n\n<since>\n{since}\n</since>"
# A sign that a message was written to be read, not heard.
WRITTEN = re.compile(r"[*_`#|]{2,}|`|https?:|www\.|^\s*(?:[-*•]|\d+[.)])\s|\w+/\w+\.\w+|\*\w", re.M)
# A pause of a call, in the sentences of `Moment::told`.
PAUSE = ["The user is not talking, and has not been for 9 s.", "Your session is not at work on an answer to them.",
         "Nothing your session said aloud is left to be played.", "You were last heard, or cut off, 4 s ago."]
GRADE = '{"type":"object","additionalProperties":false,"required":["meets","why"],"properties":{"meets":{"type":"boolean"},"why":{"type":"string"}}}'


def claude(prompt: str, schema: str, model: str) -> tuple[dict, float, str]:
    began = time.monotonic()
    with tempfile.TemporaryDirectory(dir="/var/tmp") as empty:
        ran = subprocess.run(
            ["claude", "-p", "--no-session-persistence", "--strict-mcp-config", "--tools", "", "--disable-slash-commands",
             "--setting-sources", "", "--system-prompt", SYSTEM, "--model", model],
            input=f"{prompt}\nReturn only the assistant answer as one JSON object matching this exact schema: {schema}",
            capture_output=True, text=True, timeout=120, cwd=empty)
    took = time.monotonic() - began
    found = re.search(r"\{.*\}", ran.stdout, re.S)
    try:
        return json.loads(found[0]) if found else {}, took, (ran.stdout + ran.stderr)[-400:]
    except json.JSONDecodeError:
        return {}, took, ran.stdout[-400:]


def in_the_call(given: dict, model: str) -> tuple[dict, float, str]:
    """The answer of one that is judged in a call, as a check gives it."""
    sys.path.insert(0, str(HERE.parent / "afterthought_delivery"))
    from asking import Source

    note = json.loads(given["found"]).get("private_note", "")
    finding = {"checked": given["checked"], "message": given["message"], "note": note}
    messages, note, took = Source().judge([finding], given["since"], PAUSE, "Monday 2026-12-28 18:15",
                                          given.get("said", ""), model=model)
    if messages is None:
        return {}, took, note
    return ({**messages[0], "speak": True} if messages else {"speak": False, "private_note": note}), took, ""


def ask(case: dict, trial: int, model: str) -> dict:
    given = case["input"]
    if case["call"]:
        answer, took, raw = in_the_call(given, model)
    else:
        asked = SHAPE.format(**{name: given[name] for name in ("checked", "found", "since")})
        answer, took, raw = claude("\n\n".join([STILL, VOICE, WAKE, WEIGH]) + "\n" + asked, SCHEMA, model)
    message = str(answer.get("message") or "").strip()
    action = "error" if not answer else "speak" if answer.get("speak") is True and message else "silent"
    right, why = action == case["expected"], ""
    if right and action == "speak":
        if case["call"] and (sign := WRITTEN.search(message)):
            right, why = False, f"written to be read: {sign[0]!r}"
        elif case["call"] and answer.get("language") != case["language"]:
            right, why = False, f"said as {answer.get('language')!r}, not {case['language']!r}"
        else:
            grade, _, _ = claude(f"Does this message meet the requirement? Judge only what is asked.\n\n<requirement>\n"
                                 f"{case['rubric']}\n</requirement>\n\n<message>\n{message}\n</message>", GRADE, model)
            right, why = grade.get("meets") is True, str(grade.get("why", "not graded"))
    became = "dropped" if action == "silent" else action
    if action == "speak":
        became = "unchanged" if message == given["message"].strip() else "recalibrated"
    return {"id": case["id"], "trial": trial, "action": action, "became": became, "right": right, "why": why,
            "latency_s": round(took, 1), "answer": answer, **({} if answer else {"raw": raw})}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    default = re.search(r'"(claude-[^"]+)"', (HOST / "mod.rs").read_text(encoding="utf-8"))[1]
    parser.add_argument("--model", default=default, help=f"default: {default}")
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--only", default="", help="only the cases whose id begins so")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    cases = [json.loads(line) for line in (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()]
    runs = [(case, trial) for trial in range(1, args.trials + 1) for case in cases if case["id"].startswith(args.only)]
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        rows = list(pool.map(lambda run: ask(*run, args.model), runs))
    args.out.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows), encoding="utf-8")
    for case in cases:
        mine = [row for row in rows if row["id"] == case["id"]]
        if not mine:
            continue
        print(f"{sum(row['right'] for row in mine)}/{len(mine)} {case['id']} (expected {case['expected']}) "
              + " ".join(f"{row['became']}:{row['latency_s']}s" for row in mine))
        for row in mine:
            print("    " + ("ok    " if row["right"] else "WRONG ")
                  + (row["answer"].get("message") or row["answer"].get("private_note") or row.get("raw", ""))
                  + (f"  [{row['why']}]" if row["why"] and not row["right"] else ""))
    right, took = sum(row["right"] for row in rows), sorted(row["latency_s"] for row in rows)
    print(f"{right} of {len(rows)} right on {args.model}; latency median {statistics.median(took):.1f}s, "
          f"max {took[-1]:.1f}s")
    return 0 if right == len(rows) else 1


if __name__ == "__main__":
    sys.exit(main())
