"""Score native endpoint traces on the same sample clock as the portable lab."""

import argparse
import json
from pathlib import Path

import numpy as np
from claims import describe
from score import groups, measure, neural, summary


def verify(meta, trace):
    chunks = meta["samples"] // 4096
    scores = trace["probability"]
    if len(scores) - chunks not in (0, 12):
        raise ValueError("unexpected amount of recorded or appended audio")
    for key in ("probability", "completion", "acousticCompletion"):
        if not all(0 <= p <= 1 for p in trace[key]):
            raise ValueError("invalid model posterior")
    for key in ("starts", "stops", "eager", "commits", "retractions"):
        if not all(t % 256 == 0 and 0 < t <= len(scores) * 256 for t in trace[key]):
            raise ValueError("event outside the neural sample clock")
    for start, credit, pause in zip(
        trace["starts"], trace["confirmedMs"], trace["claimMs"], strict=True
    ):
        if not (
            0 <= credit <= 200 and credit % 20 == 0 and pause == start + 405 - credit
        ):
            raise ValueError("inconsistent onset credit")
    events = sorted(
        [(t, 1) for t in trace["starts"]] + [(t, -1) for t in trace["stops"]]
    )
    if events != list(neural(np.repeat(scores, 8))):
        raise ValueError("streaming edges and recorded posteriors disagree")
    if len(trace["completion"]) != len(trace["stops"]) or len(
        trace["acousticStops"]
    ) != len(trace["acousticCompletion"]):
        raise ValueError("missing semantic verdict")
    original = chunks * 256
    measured = measure(meta, [(t, kind) for t, kind in events if t <= original])
    pauses = [
        (t + 405, new)
        for t, new in zip(trace["starts"], trace["claimMs"], strict=True)
        if t + 405 <= meta["samples"] / 16
    ]
    return {
        **meta,
        **measured,
        "old": [a for a, _ in pauses],
        "new": [b for _, b in pauses],
        "censored": sum(
            t <= original and t + 405 > meta["samples"] / 16 for t in trace["starts"]
        ),
        "originalMs": original,
        "tailMs": (len(scores) - chunks) * 256,
        "stops": trace["stops"],
        "eager": trace["eager"],
        "commits": trace["commits"],
        "retractions": trace["retractions"],
        "acousticStops": trace["acousticStops"],
        "acousticCompletion": trace["acousticCompletion"],
    }


def timing(rows, key, include_tail):
    latencies = []
    premature = 0
    controls = 0
    for row in rows:
        events = [t for t in row[key] if include_tail or t <= row["originalMs"]]
        if not row["speech"]:
            controls += bool(events)
            continue
        end = row["end"] / 16
        premature += any(t < end for t in events)
        if row["miss"] or row["early"]:
            continue
        stop = next((t for t in events if t >= end), None)
        if stop is not None:
            latencies.append(stop - end)
    pct = np.round(np.percentile(latencies, [50, 95]), 1).tolist() if latencies else []
    return {
        "observed": len(latencies),
        "delayMs": pct,
        "early": premature,
        "controls": controls,
    }


def aggregate(rows):
    gates = [
        p
        for r in rows
        if r["speech"]
        for t, p in zip(r["acousticStops"], r["acousticCompletion"], strict=True)
        if r["start"] / 16 < t < r["end"] / 16
    ]
    return {
        "events": summary(rows),
        "pause": describe(rows),
        "acousticStopsDuringPhrase": len(gates),
        "acceptedPrematureStops": sum(p >= 0.6 for p in gates),
        "retracted": sum(t <= r["originalMs"] for r in rows for t in r["retractions"]),
        "original": {k: timing(rows, k, False) for k in ("stops", "eager", "commits")},
        "extended": {k: timing(rows, k, True) for k in ("stops", "eager", "commits")},
    }


def main(root, files):
    manifest = [json.loads(s) for s in (root / "cases.jsonl").read_text().splitlines()]
    remaining = {r["offset"]: r for r in manifest}
    if len(remaining) != len(manifest) or not remaining:
        raise ValueError("empty or duplicate source offsets")
    rows = []
    for file in files:
        for line in file.read_text().splitlines():
            trace = json.loads(line)
            meta = remaining.pop(trace["offset"], None)
            if meta is None:
                raise ValueError(f"duplicate or unknown offset in {file}")
            rows.append(verify(meta, trace))
    if remaining:
        raise ValueError(f"missing {len(remaining)} clips")
    lengths = {r["tailMs"] for r in rows}
    if len(lengths) != 1:
        raise ValueError("inconsistent continuation across chunks")
    print(
        json.dumps(
            {
                "clips": len(rows),
                "tailMs": lengths.pop(),
                "groups": {key: aggregate(subset) for key, subset in groups(rows)},
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("files", type=Path, nargs="+")
    main(**vars(parser.parse_args()))
