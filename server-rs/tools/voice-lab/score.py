"""Sample-clock scoring. No credit for pre-triggered or unfinished turns."""

import argparse
import json
import subprocess
import time
from pathlib import Path

import numpy as np


def replay(root, binary, narrowband=False):
    rows = [
        json.loads(line) for line in (root / "cases.jsonl").read_text().splitlines()
    ]
    sizes = "".join(f"{r['samples']}\n" for r in rows).encode()
    before = time.perf_counter()
    data = subprocess.run(
        [binary, root / "audio.f32", *(["--narrowband"] if narrowband else [])],
        input=sizes,
        stdout=subprocess.PIPE,
        check=True,
    )
    features = np.frombuffer(data.stdout, dtype="<f4").reshape(-1, 5)
    print(
        f"{len(features)} frames, {(time.perf_counter() - before) * 1e6 / len(features):.2f} us/frame including I/O"
    )
    frames = [r["samples"] // 320 for r in rows]
    if sum(frames) != len(features) or not np.isfinite(features).all():
        raise ValueError("bad replay output")
    return rows, np.split(features, np.cumsum(frames)[:-1])


def neural(scores, silence_ms=800):
    # The portable model emits every 32 ms. Preserve the app's 256 ms
    # decision cadence, using the last posterior of each group as a proxy.
    active = False
    since = None
    for t, p in enumerate(scores[7::8], 1):
        if p >= 0.55:
            since = None
            if not active:
                yield t * 256, 1
                active = True
        elif p < 0.4 and active:
            if since is None:
                since = t
            elif (t - since) * 256 >= silence_ms:
                yield t * 256, -1
                active = False
                since = None


def events(features):
    return [
        (int(i + 1) * 20, int(features[i, 0])) for i in np.flatnonzero(features[:, 0])
    ]


def measure(row, seq):
    start, end = row["start"] / 16, row["end"] / 16
    starts = [t for t, e in seq if e == 1]
    ends = [t for t, e in seq if e == -1]
    if not row["speech"]:
        return {"triggers": len(starts)}
    hits = [t for t in starts if start < t <= end]
    early = any(t <= start for t in starts)
    if not hits:
        return {"miss": True, "early": early}
    stops = [t for t in ends if t > hits[-1]]
    complete = bool(stops and stops[0] >= end)
    return {
        "miss": False,
        "early": early,
        "onset": hits[0] - start,
        "split": any(hits[0] < t < end for t in ends),
        "eou": stops[0] - end if complete else None,
        "open": not stops,
    }


def summary(rows):
    pos = [r for r in rows if r["speech"]]
    neg = [r for r in rows if not r["speech"]]

    def quantile(key):
        vals = [r[key] for r in pos if r.get(key) is not None]
        return (
            [round(float(v), 1) for v in np.percentile(vals, [50, 95])] if vals else []
        )

    return {
        "n": len(pos),
        "neg": len(neg),
        "false": sum(r["triggers"] > 0 for r in neg),
        "triggers": sum(r["triggers"] for r in neg),
        "negativeSeconds": round(sum(r["samples"] for r in neg) / 16000, 3),
        "missed": sum(r["miss"] for r in pos),
        "early": sum(r["early"] for r in pos),
        "splits": sum(bool(r.get("split")) for r in pos),
        "complete": sum(r.get("eou") is not None for r in pos),
        "open": sum(bool(r.get("open")) for r in pos),
        "onset": quantile("onset"),
        "eou": quantile("eou"),
    }


def groups(rows):
    # A late voice is still a competing source, even in road noise. Never
    # count it in the aggregate used to compare vehicle-noise rejection.
    competitors = {"radio", "echo", "late-radio", "late-echo", "broadcast", "echo-leak"}
    vehicle = [r for r in rows if r["noise"] not in competitors]
    if vehicle:
        yield "vehicle", vehicle
    for name in sorted({r["noise"] for r in rows}):
        yield name, [r for r in rows if r["noise"] == name]


def report(name, rows):
    print(name)
    for kind, group in groups(rows):
        print(kind, json.dumps(summary(group)))


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("root", type=Path)
    p.add_argument("binary")
    p.add_argument("label")
    p.add_argument("--narrowband", action="store_true")
    args = p.parse_args()
    rows, features = replay(args.root, args.binary, args.narrowband)
    result = [
        dict(r, **measure(r, events(f))) for r, f in zip(rows, features, strict=True)
    ]
    report(args.label, result)
    (args.root / (args.label + ".json")).write_text(json.dumps(result))
    np.save(args.root / (args.label + ".npy"), np.concatenate(features))
    if (args.root / "neural.jsonl").exists():
        scores = [
            json.loads(x) for x in (args.root / "neural.jsonl").read_text().splitlines()
        ]
        proxy = [
            dict(r, **measure(r, list(neural(f))))
            for r, f in zip(rows, scores, strict=True)
        ]
        report("neural", proxy)
        (args.root / "neural.json").write_text(json.dumps(proxy))
