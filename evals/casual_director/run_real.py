#!/usr/bin/env python3
"""Runs the scenarios with a real worker for each way of answering a user while work runs.

    python3 -B run_real.py --lab <folder with a build per arm, and skills> --out <folder> \
        [--arms conversation,...] [--only HEY,OOPS] [--trials 3] [--jobs 8]
"""

import argparse
import concurrent.futures
import json
import pathlib
import time
import traceback

from real import REAL, Real

ARMS = {
    # Conversation view as it was, forks off: the message is read into the turn, and the reply
    # to it stays hidden.
    "conversation": {"build": "old", "view": "conversation", "forks": False},
    # A: the same, but words after the user's message are shown at once.
    "A-steer": {"build": "steer", "view": "conversation", "forks": False},
    # A: a read-only copy of the conversation answers beside the turn, as the Host does by itself.
    "A-fork": {"build": "steer", "view": "conversation", "forks": True},
    # A: the front desk answers while the worker works.
    "A-director": {"build": "steer", "view": "casual", "forks": False},
    # B: the agent is told to delegate what takes long.
    "B-delegate": {"build": "delegate", "view": "conversation", "forks": False},
    # Both: the rule, and the front desk for a turn that runs long all the same.
    "A+B": {"build": "delegate", "view": "casual", "forks": False},
}


def trial(args, arm, name, number):
    began, lab, figures, checks, failure = time.time(), None, {}, {}, None
    try:
        lab = Real(args.lab, ARMS[arm], args.model, args.effort)
        figures, checks = REAL[name](lab)
    except Exception:  # a scenario that breaks is a failed one, with its reason kept
        failure = traceback.format_exc()
    evidence = {}
    if lab:
        try:
            evidence = lab.evidence()
        except Exception:
            failure = (failure or "") + traceback.format_exc()
        lab.close()
    record = {"arm": arm, "scenario": name, "trial": number, "secs": round(time.time() - began, 1),
              "passed": not failure and bool(checks) and all(checks.values()),
              "figures": figures, "checks": checks, "failure": failure}
    (args.out / f"{arm}-{name}-{number}.json").write_text(
        json.dumps({**record, **evidence}, indent=1, ensure_ascii=False))
    return record


def main():
    ask = argparse.ArgumentParser(description=__doc__)
    ask.add_argument("--lab", required=True, type=pathlib.Path)
    ask.add_argument("--out", required=True, type=pathlib.Path)
    ask.add_argument("--arms", default=",".join(ARMS))
    ask.add_argument("--only", default=",".join(REAL))
    ask.add_argument("--trials", type=int, default=3)
    ask.add_argument("--jobs", type=int, default=8)
    ask.add_argument("--model", default="claude-sonnet-5-6")
    ask.add_argument("--effort", default="medium")
    args = ask.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        jobs = [pool.submit(trial, args, arm, name, number) for number in range(1, args.trials + 1)
                for name in args.only.split(",") for arm in args.arms.split(",")]
        for job in concurrent.futures.as_completed(jobs):
            record = job.result()
            missed = [name for name, passed in record["checks"].items() if not passed]
            why = (record["failure"] or "").strip().splitlines()[-1:]
            print("PASS" if record["passed"] else "FAIL", record["arm"], record["scenario"],
                  record["trial"], f"{record['secs']}s", record["figures"], *missed, *why,
                  sep=" | ", flush=True)


if __name__ == "__main__":
    main()
