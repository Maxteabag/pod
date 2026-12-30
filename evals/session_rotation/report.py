"""Summarize matched synthetic trials. Reject incomplete runs and mixed models."""

import argparse
import hashlib
import json
import math
from pathlib import Path
from statistics import median

from measure import fixture


def metrics(rows):
    if [r["seed"] for r in rows] != list(range(100, 120)):
        raise ValueError("Expected exactly one pair per scheduled seed, in order")
    for row in rows:
        history, _ = fixture(row["seed"])
        if hashlib.sha256(history.encode()).hexdigest() != row["source_sha256"]:
            raise ValueError("Source fixture changed")
        if row["order"] != ("AB" if row["seed"] % 2 == 0 else "BA"):
            raise ValueError("Incorrect pairing order")
        for name in ["A", "B", "prepare"]:
            stat = row[name]
            if (
                stat["model"] != "gemini-4-neon-high"
                or stat["input"] + stat["output"] != stat["total"]
            ):
                raise ValueError("Unexpected model or counters")

    arms = {name: [row[name] for row in rows] for name in ["A", "B", "prepare"]}
    fields = ["wall_ms", "cpu_ms", "rss_kib", "input", "output", "total", "cached"]
    arms["prepare+B"] = [
        {
            key: (max if key == "rss_kib" else sum)(
                [row["prepare"][key], row["B"][key]]
            )
            for key in fields
        }
        for row in rows
    ]
    for name, arm in arms.items():
        print(name)
        if name in ("A", "B"):
            print(
                " tasks",
                sum(s["pass"] for s in arm),
                "/",
                len(rows),
                "facts",
                sum(s["correct"] for s in arm),
                "/",
                12 * len(rows),
            )
        for key in fields:
            vals = sorted(s[key] for s in arm)
            print(
                f" {key} median {median(vals):.3f} p95 {vals[math.ceil(len(vals) * 0.95) - 1]:.3f} max {vals[-1]:.3f}"
            )
    for name in ["B", "prepare+B"]:
        print(name, "vs A")
        for key in fields:
            deltas = [round(b[key] - a[key], 3) for a, b in zip(arms["A"], arms[name])]
            print(
                f" {key} median paired delta {median(deltas):.3f}, lower in {sum(x < 0 for x in deltas)}/{len(deltas)}"
            )
    print(
        "Lost tasks", [r["seed"] for r in rows if r["A"]["pass"] and not r["B"]["pass"]]
    )
    print(
        "Fewer facts",
        [r["seed"] for r in rows if r["B"]["correct"] < r["A"]["correct"]],
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pairs", type=Path)
    args = parser.parse_args()
    metrics([json.loads(line) for line in args.pairs.read_text().splitlines()])
