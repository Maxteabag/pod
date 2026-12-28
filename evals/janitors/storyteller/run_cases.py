#!/usr/bin/env python3
"""Asks the Storyteller about each case of `cases.jsonl`, in a provider session of its own.

Every case is sent as the Host sends it: the prompt and trigger files and the limits of a Story card
are read from the Host's source. A Story that does not fit the card counts as wrong, though the Host
would ask once more. The model gets no permission to use tools. It needs a signed-in `agy`.

    python3 evals/janitors/storyteller/run_cases.py --model <Janitor Defaults model> --out loop1.jsonl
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

STORIES = HERE.parents[2] / "server-rs/crates/clarp-host/src/features/stories"
SOURCE = (STORIES / "janitor.rs").read_text(encoding="utf-8")


def limit(pattern: str) -> list[str]:
    return list(re.search(pattern, SOURCE).groups())


TITLE_WORDS = [int(n) for n in limit(r"TITLE_WORDS: [^=]+ = (\d+)\.\.=(\d+);")]
TITLE_CHARS = int(limit(r"TITLE_CHARS: usize = (\d+);")[0])
CAPTION_CHARS = int(limit(r"CAPTION_CHARS: usize = (\d+);")[0])


def prompt_of(given: dict) -> str:
    payload = {"session": "harbor", "cwd": "/srv/harbor", "personality": "", "said_since": [],
               "recent_stories": [], "brought_to_user": [], "posts_left_today": 6, **given}
    trigger = (STORIES / "storyteller-trigger.txt").read_text(encoding="utf-8").rstrip()
    for name, value in {
        "session": payload["session"],
        "cwd": payload["cwd"],
        "title_words": f"{TITLE_WORDS[0]} to {TITLE_WORDS[1]}",
        "title_chars": str(TITLE_CHARS),
        "caption_chars": str(CAPTION_CHARS),
        "payload": json.dumps(payload, indent=2, ensure_ascii=False),
    }.items():
        trigger = trigger.replace("{" + name + "}", value)
    return (STORIES / "storyteller-prompt.txt").read_text(encoding="utf-8") + "\n\n" + trigger


def misfit(verdict: dict) -> list[str]:
    """What the Story card does not hold."""
    if verdict.get("action") != "post":
        return []
    title, caption = (" ".join(str(verdict.get(key) or "").split()) for key in ("title", "caption"))
    wrong = []
    if not TITLE_WORDS[0] <= len(title.split()) <= TITLE_WORDS[1] or len(title) > TITLE_CHARS:
        wrong.append(f"title: {title!r}")
    if not 0 < len(caption) <= CAPTION_CHARS:
        wrong.append(f"caption of {len(caption)} characters")
    return wrong


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--model", required=True, help="the model of the Host's Janitor Defaults")
    parser.add_argument("--out", type=Path, required=True, help="predictions JSONL to write")
    parser.add_argument("--parallel", type=int, default=6)
    parser.add_argument("--timeout", type=int, default=120, help="seconds a case may take")
    args = parser.parse_args()
    cases = [json.loads(line) for line in (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines() if line]
    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool, args.out.open("w", encoding="utf-8") as out:
        for got in pool.map(lambda case: run(case, args.model, args.timeout, prompt_of), cases):
            row = {key: got[key] for key in ("id", "action", "latency_ms", "tokens", "raw")}
            row["misfit"] = misfit(verdict_of(got["raw"]))
            print(row["id"], row["action"], *row["misfit"], file=sys.stderr, flush=True)
            out.write(json.dumps(row, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
