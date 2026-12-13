"""How early could the first close fire with a shorter silence requirement?

A change after that close cannot change its timing. Keep the first in-window
start fixed, then test each shorter threshold on the observed weak frames.
Do not use a later second start to erase a premature cut.
"""

import argparse
import json
import subprocess
from pathlib import Path

import numpy as np


def first_close(row, trace):
    at = np.arange(1, len(trace) + 1) * 320
    starts = trace[:, 0] > 0
    hits = np.flatnonzero(starts & (at > row["start"]) & (at <= row["end"]))
    result = [None] * 24
    early = bool(np.any(starts & (at <= row["start"])))
    if hits.size and not early:
        quiet = 0
        for index in range(int(hits[0]) + 1, len(trace)):
            edge, _, _, _, voiced = trace[index]
            quiet = quiet + 1 if voiced == 0 else 0
            if quiet > 24 or (edge < 0) != (quiet == 24):
                raise ValueError(f"inconsistent release timing at {row['offset']}")
            if quiet and result[quiet - 1] is None:
                result[quiet - 1] = (index + 1) * 20 - row["end"] / 16
            if edge < 0:
                break
    return {
        "offset": row["offset"],
        "miss": not bool(hits.size),
        "early": early,
        "delay": result,
    }


def sweep(root, binary, narrowband):
    rows = [
        json.loads(line) for line in (root / "cases.jsonl").read_text().splitlines()
    ]
    sizes = "".join(f"{r['samples']}\n" for r in rows).encode()
    command = [binary, root / "audio.f32", "--continuous"]
    if narrowband:
        command.append("--narrowband")
    raw = subprocess.check_output(command, input=sizes)
    trace = np.frombuffer(raw, "<f4").reshape(-1, 5)
    cursor = 0
    positive = []
    for r in rows:
        n = r["samples"] // 320
        if r["offset"] != cursor * 320 * 8 or n * 320 != r["samples"]:
            raise ValueError("invalid fixture offsets")
        if r["speech"]:
            positive.append(first_close(r, trace[cursor : cursor + n]))
        cursor += n
    if len(trace) != cursor or not np.isfinite(trace).all():
        raise ValueError("invalid evidence stream")
    return {"silenceMs": list(range(20, 481, 20)), "cases": positive}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("binary")
    parser.add_argument("--narrowband", action="store_true")
    print(json.dumps(sweep(**vars(parser.parse_args()))))
