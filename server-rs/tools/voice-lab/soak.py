"""One continuous detector, real-time pacing, variable gain.

Keep every early, late, missed or split case. Cadence does not depend on
inference speed. A scheduling stall is counted and never becomes speech time.
"""

import argparse
import hashlib
import json
import subprocess
import time
from collections import Counter
from pathlib import Path

import numpy as np
from score import measure


def open_inputs(roots):
    takes = []
    for path in roots:
        pcm = np.memmap(path / "audio.f32", dtype="<f4", mode="r").reshape(-1, 2)
        for line in (path / "cases.jsonl").read_text().splitlines():
            row = json.loads(line)
            if row["noise"] in ("radio", "echo"):
                continue
            i = row["offset"] // 8
            takes.append((path.name, row, pcm[i : i + row["samples"], 0]))
    return takes


def play(binary, takes, until, seed, out):
    rng = np.random.default_rng(seed)
    stats = Counter()
    start = time.monotonic()
    next_report = start
    due = start
    active = False
    order = []
    digest = hashlib.sha256(Path(binary).read_bytes()).hexdigest()
    print(
        json.dumps(
            {"binary": digest, "start": time.time(), "until": until, "seed": seed}
        ),
        flush=True,
    )
    with subprocess.Popen(
        [binary, "--stream"], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as child:
        while time.time() < until:
            if not order:
                order = rng.permutation(len(takes)).tolist()
            source, row, mic = takes[order.pop()]
            gain = rng.uniform(-9, 4)
            y = np.clip(mic * 10 ** (gain / 20), -1, 1).astype("<f4").reshape(-1, 320)
            # The input contains two seconds of trailing interference. There
            # is deliberately no reset when the next noise or gain takes over.
            began_active = active
            events = []
            late = 0
            worst = 0
            for i, frame in enumerate(y, 1):
                due += 0.020
                wait = due - time.monotonic()
                if wait > 0:
                    time.sleep(wait)
                child.stdin.write(frame.tobytes())
                child.stdin.flush()
                signal = child.stdout.read(1)
                if signal not in (b"\0", b"\1", b"\2"):
                    raise RuntimeError("incomplete detector result")
                lag = time.monotonic() - due
                if lag > 0.02:
                    late += 1
                worst = max(worst, lag)
                if signal[0]:
                    if (signal[0] == 1) == active:
                        raise RuntimeError("invalid edge sequence")
                    active = not active
                    events.append((i * 20, 1 if active else -1))
            result = measure(row, events)
            stats.update(
                cases=1,
                frames=len(y),
                late=late,
                carries=int(began_active),
                misses=int(result.get("miss", False)),
                false=int(result.get("triggers", 0) > 0),
            )
            rss = int(Path(f"/proc/{child.pid}/statm").read_text().split()[1])
            record = dict(
                t=time.time(),
                source=source,
                **row,
                gainDb=round(gain, 4),
                carried=began_active,
                late=late,
                lagMs=round(worst * 1000, 2),
                rssPages=rss,
                events=events,
                **result,
            )
            print(json.dumps(record, separators=(",", ":")), file=out, flush=True)
            if time.monotonic() >= next_report:
                print(
                    json.dumps(
                        dict(
                            wall=time.time(),
                            elapsed=round(time.monotonic() - start),
                            rssPages=rss,
                            **stats,
                        )
                    ),
                    flush=True,
                )
                next_report = time.monotonic() + 300
        child.stdin.close()
        if child.wait():
            raise RuntimeError("detector failed")
    print(
        json.dumps(
            dict(end=time.time(), elapsed=round(time.monotonic() - start), **stats)
        ),
        flush=True,
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("binary")
    p.add_argument("out", type=Path)
    p.add_argument("roots", type=Path, nargs="+")
    p.add_argument("--until", type=int, required=True, help="UTC Unix seconds")
    p.add_argument("--seed", type=int, default=732)
    args = p.parse_args()
    with args.out.open("x") as output:
        play(args.binary, open_inputs(args.roots), args.until, args.seed, output)
