"""Compare playback claim schedules with identical neural event streams."""

import json
import sys
from pathlib import Path

import numpy as np
from score import groups, neural


def claim(seq, acoustic, scores, wait=405):
    """Credit confirmed frames already buffered when the neural gate opened."""
    evidence = {i * 20: int(frame[4]) for i, frame in enumerate(acoustic, 1)}
    speaking = np.cumsum(acoustic[:, 0])
    posteriors = scores[7::8]
    baseline, candidate = [], []
    censored = 0
    for i, (t, event) in enumerate(seq):
        if event != 1:
            continue
        # Pair only fully observed deadlines. A late start near EOF must
        # never become a completed baseline pause by extrapolation.
        if t + wait > len(acoustic) * 20:
            censored += 1
            continue
        stop = seq[i + 1][0] if i + 1 < len(seq) else len(acoustic) * 20 + 1
        lead = evidence.get(t // 20 * 20, 0)
        index = t // 256 - 1
        frame_scores = acoustic[index * 256 // 20 : t // 20, 3]
        if (
            np.count_nonzero(frame_scores > 0.95) < 3
            or index < 3
            or posteriors[index] < 0.75
            or any(p >= 0.4 for p in posteriors[index - 3 : index])
            or speaking[index * 256 // 20 - 1] > 0
        ):
            lead = 0
        delay = max(100, wait - lead)
        for out, target in [(baseline, t + wait), (candidate, t + delay)]:
            if target < stop:
                out.append(target)
    return baseline, candidate, censored


def compute(root, label):
    rows = [json.loads(x) for x in (root / "cases.jsonl").read_text().splitlines()]
    scores = [json.loads(x) for x in (root / "neural.jsonl").read_text().splitlines()]
    f = np.load(root / (label + ".npy"))
    features = np.split(f, np.cumsum([r["samples"] // 320 for r in rows])[:-1])
    for row, s, a in zip(rows, scores, features, strict=True):
        seq = list(neural(s))
        old, new, censored = claim(seq, a, s)
        row.update(old=old, new=new, censored=censored)
    return rows


def describe(rows):
    valid = [
        r
        for r in rows
        if r["speech"]
        and r["old"]
        and r["start"] / 16 < r["old"][0] - 405 <= r["end"] / 16
    ]
    before = np.array([r["old"][0] - r["start"] / 16 for r in valid])
    after = np.array([r["new"][0] - r["start"] / 16 for r in valid])
    return {
        "n": len(valid),
        "positive": sum(r["speech"] for r in rows),
        "faster": int(sum(before > after)),
        "slower": int(sum(before < after)),
        "before": np.round(np.percentile(before, [50, 95]), 1).tolist()
        if len(valid)
        else [],
        "after": np.round(np.percentile(after, [50, 95]), 1).tolist()
        if len(valid)
        else [],
        "averageSaved": round(float(np.mean(before - after)), 1)
        if len(valid)
        else None,
        "censoredStarts": sum(r["censored"] for r in rows),
        "falseEventsBefore": sum(len(r["old"]) for r in rows if not r["speech"]),
        "falseEventsAfter": sum(len(r["new"]) for r in rows if not r["speech"]),
        "acceleratedFalseClips": sum(
            r["old"] != r["new"] for r in rows if not r["speech"]
        ),
    }


if __name__ == "__main__":
    root = Path(sys.argv[1])
    rows = compute(root, sys.argv[2])
    for n, chosen in groups(rows):
        print(n, describe(chosen))
    (root / "claims.json").write_text(json.dumps(rows))
