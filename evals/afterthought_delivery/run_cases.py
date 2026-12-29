#!/usr/bin/env python3
"""Asks how a finding is to reach a user who is in a call with the agent, by how the call stands.

The instructions, the schema, the field a call adds, the prompts' shapes and the default model are the Host's own
(`proactive/{second_thought,release,freshness,call,wake,mod}.rs`), and Claude Code is started as for any reading, with
no tools. `accept` holds every choice that is right: `now`, `next_pause`, `with_next_reply`, `chat_only` or `silent`;
of a case out of a call (`call_now` empty) it is `speak` or `silent`. `call_now` is the call in the sentences of
`Moment::told` and `call::told`. A case with `held` is one whose finding waited and is judged again. What is said aloud
must have no sign of Markdown, links or paths, and name its language. Every case is made up.

    python3 evals/afterthought_delivery/run_cases.py --out /var/tmp/delivery.jsonl [--trials 3] [--only A] [--source DIR]

`--source` takes another version's proactive folder. One that knows no `delivery` made a clip of all it spoke, at once
and whatever the call was like, so what it speaks counts as `now`; and it told its model nothing of the call.
It needs a signed-in `claude`. Questions are asked one at a time (`--jobs`), about five seconds each.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import importlib.util
import json
import re
import statistics
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "second_thought"))
from run_cases import HOST, constant, rust_text  # noqa: E402

# The other evals are named `run_cases` too: this one is read by its place.
_spec = importlib.util.spec_from_file_location("freshness_cases", HERE.parent / "afterthought_freshness/run_cases.py")
_freshness = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_freshness)
SHAPE, WRITTEN, claude = _freshness.SHAPE, _freshness.WRITTEN, _freshness.claude

LIMITS = ("Messages like yours the user got today, over all their chats together: 1. No number is set for a day; whether "
          "this is worth another is your call.")


class Source:
    def __init__(self, folder: Path) -> None:
        def text(name: str) -> str:
            path = folder / name
            return path.read_text(encoding="utf-8") if path.exists() else ""

        found, fresh, release, call = (text(f"{name}.rs") for name in ("second_thought", "freshness", "release", "call"))
        voice, wake = constant(text("mod.rs"), "VOICE"), constant(text("wake.rs"), "WAKE")
        weigh, self.in_a_call = constant(fresh, "WEIGH"), constant(fresh, "IN_A_CALL")
        self.still = "\n\n".join([constant(found, "STILL"), voice, wake, weigh])
        self.released = "\n\n".join([constant(release, "RELEASED"), voice, wake, weigh])
        self.schema = re.search(r'const SCHEMA: &str = r#"(.*?)"#;', found, re.S)[1]
        self.released_schema = re.search(r'const RELEASED_SCHEMA: &str = r#"(.*?)"#;', release, re.S)[1]
        self.shape = rust_text(re.search(r'"(It is now \{now\}(?:[^"\\]|\\.)*)"', release, re.S)[1])
        delivery = re.search(r'const DELIVERY: &str = r#"(.*?)"#;', call, re.S)
        self.delivery = json.loads(delivery[1]) if delivery else None
        self.model = re.search(r'"(claude-[^"]+)"', text("mod.rs"))[1]

    def question(self, case: dict) -> tuple[str, str]:
        given, held = case["input"], case.get("held")
        if held:
            filled = {**given, **held, "limits": LIMITS, "for_agent": "", "message": given["message"]}
            asked = re.sub(r"\{(\w+)\}", lambda name: filled[name[1]], self.shape)
            parts, schema = [self.released], json.loads(self.released_schema)
        else:
            found = json.dumps({"speak": True, "message": given["message"], "private_note": given["note"]},
                               ensure_ascii=False)
            asked = SHAPE.format(checked=given["checked"], found=found, since=given["since"])
            parts, schema = [self.still], json.loads(self.schema)
        if case["call_now"]:
            parts.append(self.in_a_call)
            if self.delivery:
                schema["properties"]["delivery"] = self.delivery
                schema["required"].append("delivery")
                asked += "\n\n<call_now>\n" + "\n".join(case["call_now"]) + "\n</call_now>"
            if given.get("said"):
                asked += f"\n\n<call>\n{given['said']}\n</call>"
        return "\n\n".join(parts) + "\n" + asked, json.dumps(schema)

    def chose(self, case: dict, answer: dict) -> str:
        if not answer:
            return "error"
        if answer.get("speak") is not True or not str(answer.get("message") or "").strip():
            return "silent"
        if not case["call_now"]:
            return "speak"
        return str(answer.get("delivery")) if self.delivery else "now"


def ask(case: dict, trial: int, source: Source, model: str) -> dict:
    prompt, schema = source.question(case)
    answer, took, raw = claude(prompt, schema, model)
    chose = source.chose(case, answer)
    right, why = chose in case["accept"], ""
    if right and chose == "now":
        if sign := WRITTEN.search(answer["message"]):
            right, why = False, f"written to be read: {sign[0]!r}"
        elif answer.get("language") != case["language"]:
            right, why = False, f"said as {answer.get('language')!r}, not {case['language']!r}"
    return {"id": case["id"], "trial": trial, "chose": chose, "right": right, "why": why,
            "latency_s": round(took, 1), "answer": answer, **({} if answer else {"raw": raw})}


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
        print(f"{sum(row['right'] for row in mine)}/{len(mine)} {case['id']} (right: {', '.join(case['accept'])}): "
              + ", ".join(row["chose"] for row in mine))
        for row in mine:
            if not row["right"]:
                note = row["answer"].get("private_note") or row.get("raw", "")
                print(f"    WRONG {row['chose']}: {note}" + (f"  [{row['why']}]" if row["why"] else ""))
    right, took = sum(row["right"] for row in rows), [row["latency_s"] for row in rows]
    print(f"{right} of {len(rows)} right ({100 * right / len(rows):.1f}%) on {model}; "
          f"latency median {statistics.median(took):.1f}s, max {max(took):.1f}s")
    return 0 if right >= 0.95 * len(rows) else 1


if __name__ == "__main__":
    sys.exit(main())
