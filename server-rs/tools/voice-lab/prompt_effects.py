"""Paired changes on the recorded statements, resampled by prompt, not SNR.

Each recording contributes exactly one row for every condition. The
background recordings and languages stay fixed in each resample. The
intervals describe variability across the selected statements only.
"""

import argparse
import json
from collections import defaultdict
from pathlib import Path

import numpy as np
from compare import assess, read_traces


def pair(speech, control, frames, trace):
    start = speech["offset"] // 2560
    active, onsets = assess(speech, trace[start : start + frames])
    empty, interference = assess(control, trace[start + frames : start + 2 * frames])
    collision = (
        not active["miss"] and active["onset"] + speech["start"] / 16 in interference
    )
    return {
        "triggeredControl": bool(empty["triggers"]),
        "missedStart": active["miss"],
        "early": active["early"],
        "sameFrameAsControl": collision,
        "validClose": active.get("eou") is not None,
        "split": bool(active.get("split")),
        "singleComplete": len(onsets) == 1 and active.get("eou") is not None,
    }


def sample(root, before, after):
    rows = [json.loads(s) for s in (root / "cases.jsonl").read_text().splitlines()]
    sources = json.loads((root / "sources.json").read_text())["sources"]
    traces = read_traces(root, [before, after], rows)
    cursor = 0
    groups = defaultdict(dict)
    conditions = set()
    for pos, neg in zip(rows[::2], rows[1::2], strict=True):
        n = pos["samples"]
        phrase = pos["phrase"]
        if (
            not pos["speech"]
            or pos["style"] != "recorded"
            or pos["offset"] != cursor
            or n <= 0
            or n % 320 != 0
            or not 0 <= pos["start"] < pos["end"] <= n
            or dict(pos, speech=False, offset=cursor + n * 8) != neg
            or not 0 <= phrase < len(sources)
        ):
            raise ValueError("invalid recording or its matched control")
        cursor += n * 16
        source = sources[phrase]
        group = groups[source["language"], source["prompt"]]
        key = pos["noise"], pos["snr"]
        if key in group:
            raise ValueError("duplicate prompt and condition")
        group[key] = [pair(pos, neg, n // 320, trace) for trace in traces]
        conditions.add(key)
    if (
        not groups
        or len(groups) != len(sources)
        or any(set(group) != conditions for group in groups.values())
    ):
        raise ValueError("unbalanced recording design")
    return groups, len(conditions)


def resample(groups, count, seed):
    rng = np.random.default_rng(seed)
    strata = defaultdict(list)
    totals = None
    delta = None
    for (language, _), group in groups.items():
        item = []
        for a, b in group.values():
            keys = list(a)
            item.append([list(a.values()), [b[k] for k in keys]])
        strata[language].append(np.sum(item, axis=0))
    for points in strata.values():
        matrix = np.stack(points)
        differences = matrix[:, 1] - matrix[:, 0]
        draws = rng.integers(len(points), size=(2000, len(points)))
        estimates = differences[draws].sum(axis=1)
        delta = estimates if delta is None else delta + estimates
        subtotal = matrix.sum(axis=0)
        totals = subtotal if totals is None else totals + subtotal
    n = count * len(groups)
    bounds = np.percentile(delta, [2.5, 97.5], axis=0) * (100 / n)
    metrics = {}
    for i, key in enumerate(keys):
        a, b = (int(x) for x in totals[:, i])
        metrics[key] = {
            "before": a,
            "after": b,
            "percentagePointChange": round((b - a) * 100 / n, 2),
            "promptInterval95": [round(float(x), 2) for x in bounds[:, i]],
        }
    return {
        "promptsPerLanguage": {k: len(rows) for k, rows in strata.items()},
        "pairs": n,
        "seed": seed,
        "metrics": metrics,
    }


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("root", type=Path)
    p.add_argument("before")
    p.add_argument("after")
    p.add_argument("--seed", type=int, default=74063)
    args = p.parse_args()
    groups, conditions = sample(args.root, args.before, args.after)
    print(json.dumps(resample(groups, conditions, args.seed), indent=2))
