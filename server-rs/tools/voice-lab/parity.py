"""Compare every decision, including quiet frames, against the native stream."""

import argparse
import json
import subprocess
from pathlib import Path

import numpy as np

parser = argparse.ArgumentParser()
parser.add_argument("root", type=Path)
parser.add_argument("label")
parser.add_argument("binary")
parser.add_argument("--narrowband", action="store_true")
args = parser.parse_args()
root, label, binary = args.root, args.label, args.binary
rows = [json.loads(x) for x in (root / "cases.jsonl").read_text().splitlines()]
lengths = "".join(f"{r['samples']}\n" for r in rows).encode()
out = subprocess.run(
    [
        binary,
        root / "audio.f32",
        "--chunks",
        *(["--narrowband"] if args.narrowband else []),
    ],
    input=lengths,
    stdout=subprocess.PIPE,
    check=True,
)
native = np.frombuffer(out.stdout, dtype=np.int8)
host = np.load(root / (label + ".npy"))
offset = frame = total_chunks = 0
for row in rows:
    frames = row["samples"] // 320
    chunks = row["samples"] // 4096
    trace = host[frame : frame + frames]
    expected = trace[:, [0, 4]]
    expected[:, 1] /= 20
    np.testing.assert_array_equal(
        native[offset : offset + 2 * frames].reshape(-1, 2), expected
    )
    offset += 2 * frames
    # A frame split between neural chunks is observed only when complete.
    limits = np.arange(chunks + 1) * 4096 // 320
    hits = np.cumsum(np.r_[0, trace[:, 3] > 0.95])
    periodic = np.diff(hits[limits]) >= 3
    np.testing.assert_array_equal(
        native[offset : offset + chunks], periodic * expected[limits[1:] - 1, 1]
    )
    offset += chunks
    total_chunks += chunks
    frame += frames
if offset != len(native) or frame != len(host):
    raise ValueError("trailing replay output")
print(
    f"{frame} identical frame decisions and {total_chunks} matching chunk credits, "
    f"{sum(host[:, 0] == 1)} starts and {sum(host[:, 0] == -1)} ends"
)
