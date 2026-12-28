#!/usr/bin/env python3
"""Replays the front-desk scenarios against a built Host and writes what happened.

    python3 -B run.py --binaries <folder with clarp-host and clarp-shim> --out <folder> \
        [--trials 3] [--jobs 6] [--only S14,S17] [--model claude-sonnet-5-6] [--effort low] \
        [--front-desk own|fast] [--more-files 300]
"""

import argparse
import concurrent.futures
import json
import os
import pathlib
import shutil
import time
import traceback

from conversation import CONVERSATION
from core import CORE
from lab import Lab
from scenarios import SCENARIOS
from thread import THREAD

LIVE = {**SCENARIOS, **THREAD, **CONVERSATION}
ALL = {**LIVE, **CORE}


def trial(args, name, number):
    play, options = ALL[name]
    began, lab, checks, failure = time.time(), None, {}, None
    try:
        lab = Lab(args.binaries, vars(args), **options)
        checks = play(lab)
    except Exception:  # a scenario that breaks is a failed one, with its reason kept
        failure = traceback.format_exc()
    evidence = {}
    if lab:
        try:
            evidence = lab.evidence()
        except Exception:
            failure = (failure or "") + traceback.format_exc()
        lab.close()
    record = {"scenario": name, "trial": number, "secs": round(time.time() - began, 1),
              "passed": not failure and bool(checks) and all(checks.values()),
              "checks": checks, "failure": failure, "figures": getattr(lab, "figures", None)}
    (args.out / f"{name}-{number}.json").write_text(
        json.dumps({**record, **evidence}, indent=1, ensure_ascii=False))
    return record


def main():
    ask = argparse.ArgumentParser(description=__doc__)
    ask.add_argument("--binaries", required=True)
    ask.add_argument("--out", required=True, type=pathlib.Path)
    ask.add_argument("--trials", type=int, default=3)
    ask.add_argument("--jobs", type=int, default=6)
    ask.add_argument("--only", default=",".join(LIVE))
    ask.add_argument("--program",
                     default=os.environ.get("CLARP_CLAUDE_PROGRAM") or shutil.which("claude"))
    ask.add_argument("--model", default="claude-sonnet-5-6")
    ask.add_argument("--effort", default="low")
    ask.add_argument("--front-desk", choices=("own", "fast"), default="own",
                     help="the Host's own setting: a copy of the worker's session, or the Fast tier")
    ask.add_argument("--more-files", type=int, default=0,
                     help="so many more files in the checkout, which is then not given whole")
    args = ask.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    names = args.only.split(",")
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        jobs = [pool.submit(trial, args, name, number)
                for number in range(1, args.trials + 1) for name in names]
        records = []
        for job in concurrent.futures.as_completed(jobs):
            record = job.result()
            records.append(record)
            missed = [name for name, passed in record["checks"].items() if not passed]
            why = (record["failure"] or "").strip().splitlines()[-1:]
            print("PASS" if record["passed"] else "FAIL", record["scenario"], record["trial"],
                  f"{record['secs']}s", *missed, *why,
                  *([record["figures"]] if record["figures"] else []), sep=" | ", flush=True)
    summary = {name: {"passed": sum(r["passed"] for r in records if r["scenario"] == name),
                      "of": args.trials} for name in names}
    (args.out / "summary.json").write_text(json.dumps(
        {"model": args.model, "effort": args.effort, "front_desk": args.front_desk,
         "more_files": args.more_files, "scenarios": summary}, indent=1))
    for name, tally in summary.items():
        print(f"{name}: {tally['passed']}/{tally['of']}")


if __name__ == "__main__":
    main()
