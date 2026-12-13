"""Score native endpoint traces on the same sample clock as the portable lab."""

import argparse
import json
from pathlib import Path

import numpy as np
from claims import claim, describe
from compare import read_traces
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
        if trace[key] != sorted(set(trace[key])) or not all(
            t % 256 == 0 and 0 < t <= len(scores) * 256 for t in trace[key]
        ):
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
    floor = trace.get("silenceFloorMs", 800)
    if type(floor) is not int or not 1 <= floor <= 1800:
        raise ValueError("invalid silence duration")
    if events != list(neural(np.repeat(scores, 8), floor)):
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


def replay_credit(row, trace, features):
    """Compare only deadlines contained in the original microphone recording."""
    first = row["offset"] // 2560
    last = first + row["samples"] // 320
    events = sorted(
        (t, sign)
        for key, sign in [("starts", 1), ("stops", -1)]
        for t in trace[key]
        if t <= row["originalMs"]
    )
    scores = np.repeat(trace["probability"], 8)
    segment = features[first:last]
    edges, credit = segment[:, 0], segment[:, 4]
    active = np.cumsum(edges)
    if (
        not np.isin(edges, [-1, 0, 1]).all()
        or not np.isin(active, [0, 1]).all()
        or np.any((active == 0) & (credit != 0))
        or not np.isin(credit, np.arange(0, 201, 20)).all()
    ):
        raise ValueError(f"invalid acoustic trace at {row['offset']}")
    old, new, censored = claim(events, segment, scores)
    if old != row["old"] or censored != row["censored"]:
        raise ValueError(f"unmatched pause deadlines at {row['offset']}")
    return new


def credit_summary(rows):
    paired = [
        (r["new"][0], r["projected"][0])
        for r in rows
        if r["speech"]
        and r["old"]
        and r["start"] / 16 < r["old"][0] - 405 <= r["end"] / 16
    ]
    return {
        "projected": describe([dict(r, new=r["projected"]) for r in rows]),
        "verifiedDeadlines": sum(len(r["old"]) for r in rows),
        "firstHitsEarlier": sum(b < a for a, b in paired),
        "firstHitsLater": sum(b > a for a, b in paired),
        "changed": [
            {
                "offset": r["offset"],
                "speech": r["speech"],
                "measuredMs": r["new"],
                "projectedMs": r["projected"],
            }
            for r in rows
            if r["projected"] != r["new"]
        ],
    }


def main(root, files, compare_credit=None):
    manifest = [json.loads(s) for s in (root / "cases.jsonl").read_text().splitlines()]
    remaining = {r["offset"]: r for r in manifest}
    if len(remaining) != len(manifest) or not remaining:
        raise ValueError("empty or duplicate source offsets")
    versions = None
    if compare_credit:
        cursor = 0
        for meta in manifest:
            if (
                meta["offset"] != cursor
                or meta["samples"] <= 0
                or meta["samples"] % 320
            ):
                raise ValueError("invalid frame boundaries")
            cursor += meta["samples"] * 8
        versions = read_traces(root, compare_credit, manifest)
        if not np.array_equal(versions[0][:, 1:4], versions[1][:, 1:4]):
            raise ValueError("detector inputs or measured acoustic features differ")
    rows = []
    floors = set()
    for file in files:
        for line in file.read_text().splitlines():
            trace = json.loads(line)
            meta = remaining.pop(trace["offset"], None)
            if meta is None:
                raise ValueError(f"duplicate or unknown offset in {file}")
            row = verify(meta, trace)
            floors.add(trace.get("silenceFloorMs", 800))
            # The Apple replay listens to the microphone alone. The echo
            # cases in the portable trace also have a playback reference.
            if versions and row["noise"] != "echo":
                prior, candidate = versions
                if replay_credit(row, trace, prior) != row["new"]:
                    raise ValueError(f"baseline credit mismatch at {row['offset']}")
                row["projected"] = replay_credit(row, trace, candidate)
            rows.append(row)
    if remaining:
        raise ValueError(f"missing {len(remaining)} clips")
    lengths = {r["tailMs"] for r in rows}
    if len(lengths) != 1 or len(floors) != 1:
        raise ValueError("inconsistent continuation or silence duration")
    result = {
        "clips": len(rows),
        "tailMs": lengths.pop(),
        "silenceFloorMs": floors.pop(),
        "groups": {key: aggregate(subset) for key, subset in groups(rows)},
    }
    if versions:
        result["creditComparison"] = {
            key: credit_summary(subset)
            for key, subset in groups([r for r in rows if "projected" in r])
        }
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("files", type=Path, nargs="+")
    parser.add_argument(
        "--compare-credit",
        nargs=2,
        metavar=("MEASURED", "CANDIDATE"),
        help="compare acoustic .npy traces against unchanged native speech decisions",
    )
    main(**vars(parser.parse_args()))
