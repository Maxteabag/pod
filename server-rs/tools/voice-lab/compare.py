"""Compare two diagnostic traces on one manifest, retaining paired regressions."""

import argparse
import json
from pathlib import Path

import numpy as np
from score import events, measure, summary


def read_traces(root, labels, rows):
    total = sum(r["samples"] // 320 for r in rows)
    traces = []
    for label in labels:
        trace = np.load(root / f"{label}.npy", mmap_mode="r")
        if trace.shape != (total, 5) or not np.isfinite(trace).all():
            raise ValueError(f"invalid {label} trace")
        traces.append(trace)
    return traces


def assess(row, segment):
    seq = events(segment)
    if any(value != (-1) ** i for i, (_, value) in enumerate(seq)):
        raise ValueError(f"bad edge order at {row['offset']}")
    onset = [ms for ms, edge in seq if edge == 1]
    result = measure(row, seq)
    if not row["speech"]:
        # An edge is available at the end of a frame. Count only the time
        # after that decision, up to the next edge or the end of the input.
        result["activeMs"] = sum(
            (len(segment) * 20 - ms) * direction for ms, direction in seq
        )
    return result, onset


def compare(root, before, after):
    rows = [
        json.loads(line) for line in (root / "cases.jsonl").read_text().splitlines()
    ]
    traces = read_traces(root, (before, after), rows)
    scored = [[], []]
    cursor = 0
    changes = []
    collisions = [0, 0]
    paired = 0
    previous = None
    for row in rows:
        n = row["samples"] // 320
        if n * 320 != row["samples"] or row["offset"] != cursor * 320 * 8:
            raise ValueError("invalid frame length or offset")
        values = [assess(row, x[cursor : cursor + n]) for x in traces]
        cursor += n
        for group, (result, _) in zip(scored, values, strict=True):
            group.append({"speech": row["speech"], "samples": row["samples"], **result})
        a, b = [v[0] for v in values]
        differences = []
        if row["speech"]:
            if a["miss"] != b["miss"]:
                differences.append("recovered" if a["miss"] else "lost")
            if a["early"] != b["early"]:
                differences.append("newEarly" if b["early"] else "fixedEarly")
            if "onset" in a and "onset" in b:
                for name, label in [("onset", "Onset"), ("eou", "Endpoint")]:
                    x, y = a.get(name), b.get(name)
                    if x is not None and y is not None and x != y:
                        differences.append(("later" if x < y else "earlier") + label)
                if a["split"] != b["split"]:
                    differences.append("newSplit" if b["split"] else "fixedSplit")
            if (a.get("eou") is None) != (b.get("eou") is None):
                differences.append(
                    "lostEndpoint" if b.get("eou") is None else "recoveredEndpoint"
                )
        elif a["triggers"] != b["triggers"]:
            if not a["triggers"]:
                differences.append("newFalse")
            elif not b["triggers"]:
                differences.append("fixedFalse")
            else:
                differences.append("changedCount")
        elif a["activeMs"] != b["activeMs"]:
            differences.append("changedDuration")
        change = {}
        if differences:
            change = {
                "offset": row["offset"],
                "noise": row["noise"],
                "changes": differences,
                "before": a,
                "after": b,
            }
            changes.append(change)
        if row["speech"]:
            previous = row, change, values
        elif previous:
            parent, positive_change, positive_values = previous
            # Some stress groups contain stand-alone negatives or unrelated
            # speech prompts. Only exact control pairs support this comparison.
            if dict(parent, speech=False, offset=row["offset"]) == row:
                paired += 1
                for j, ((hit, _), (_, control)) in enumerate(
                    zip(positive_values, values, strict=True)
                ):
                    if (
                        "onset" in hit
                        and hit["onset"] + parent["start"] / 16 in control
                    ):
                        collisions[j] += 1
                        if positive_change:
                            positive_change[
                                "sameControlStart" + ("Before" if j == 0 else "After")
                            ] = True
            previous = None
    return {
        "before": summary(scored[0]),
        "after": summary(scored[1]),
        "negativeActiveSeconds": [
            sum(r["activeMs"] for r in group if not r["speech"]) / 1000
            for group in scored
        ],
        "matchedPairs": paired,
        "sameFrameAsControl": collisions,
        "changes": changes,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("before")
    parser.add_argument("after")
    args = parser.parse_args()
    print(json.dumps(compare(**vars(args)), indent=2))
