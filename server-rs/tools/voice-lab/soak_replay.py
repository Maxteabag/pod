"""Reproduce the waveform and compare every decision from a paced soak.

The second pass is unpaced. CPU scheduling, memory and wall-clock delivery
measurements belong exclusively to the original run.
"""

import argparse
import hashlib
import json
import subprocess
from pathlib import Path

import numpy as np
from score import measure, summary
from soak import open_inputs


def decisions(detector, pcm):
    events = []
    for start in range(0, len(pcm), 256):
        # Output is one byte per frame. Keep the outstanding output smaller
        # than a pipe so a long recording cannot deadlock the writer.
        block = pcm[start : start + 256]
        detector.stdin.write(block.tobytes())
        detector.stdin.flush()
        result = detector.stdout.read(len(block))
        if len(result) != len(block) or any(v > 2 for v in result):
            raise RuntimeError("missing or invalid frame decision")
        events.extend(
            [
                [i * 20, 1 if value == 1 else -1]
                for i, value in enumerate(result, start + 1)
                if value
            ]
        )
    return events


def replay(binary, roots, trace, seed):
    takes = open_inputs(roots)
    if not takes:
        raise ValueError("no vehicle inputs")
    source_hash = hashlib.sha256()
    pcm_hash = hashlib.sha256()
    rng = np.random.default_rng(seed)
    order = []
    old, new = [], []
    frames = changed = 0
    examples = []
    active = [False, False]
    carries = [0, 0]
    with (
        trace.open("rb") as stream,
        subprocess.Popen(
            [binary, "--stream"], stdin=subprocess.PIPE, stdout=subprocess.PIPE
        ) as detector,
    ):
        for number, line in enumerate(stream, 1):
            if not line.endswith(b"\n"):
                raise ValueError(f"unfinished trace at record {number}")
            source_hash.update(line)
            row = json.loads(line)
            if not order:
                order = rng.permutation(len(takes)).tolist()
            source, label, mic = takes[order.pop()]
            gain = rng.uniform(-9, 4)
            if (
                row["source"] != source
                or any(row[k] != v for k, v in label.items())
                or row["gainDb"] != round(gain, 4)
                or row["carried"] != active[0]
            ):
                raise ValueError(
                    f"wrong source, order, gain or carry at record {number}"
                )
            pcm = np.clip(mic * 10 ** (gain / 20), -1, 1).astype("<f4").reshape(-1, 320)
            pcm_hash.update(pcm)
            frames += len(pcm)
            previous = row["events"]
            current = decisions(detector, pcm)
            for index, edges in enumerate([previous, current]):
                carries[index] += int(active[index])
                last = 0
                for ms, edge in edges:
                    expected = -1 if active[index] else 1
                    if edge != expected or not last < ms <= len(pcm) * 20 or ms % 20:
                        raise ValueError(f"invalid transition at record {number}")
                    active[index] = not active[index]
                    last = ms
            if previous != current:
                changed += 1
                if len(examples) < 5:
                    examples.append(
                        {"line": number, "before": previous, "after": current}
                    )
            existing = measure(label, previous)
            if any(row[k] != v for k, v in existing.items()):
                raise ValueError(f"original scores disagree at record {number}")
            old.append({**label, **existing})
            new.append({**label, **measure(label, current)})
        detector.stdin.close()
        if detector.stdout.read(1) or detector.wait():
            raise RuntimeError("extra decisions or failed detector")
    if not frames:
        raise ValueError("empty trace")
    return {
        "traceSha256": source_hash.hexdigest(),
        "pcmSha256": pcm_hash.hexdigest(),
        "binarySha256": hashlib.sha256(Path(binary).read_bytes()).hexdigest(),
        "seed": seed,
        "cases": len(old),
        "frames": frames,
        "carryIn": carries,
        "changedCases": changed,
        "examples": examples,
        "before": summary(old),
        "after": summary(new),
    }


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("binary")
    p.add_argument("trace", type=Path)
    p.add_argument("roots", type=Path, nargs="+")
    p.add_argument("--seed", type=int, default=732)
    print(json.dumps(replay(**vars(p.parse_args()))))
