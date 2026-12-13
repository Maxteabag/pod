"""Check float PCM labels independently of the mixer and export listening examples."""

import argparse
import hashlib
import json
import subprocess
from pathlib import Path

import numpy as np


def verify(root, export, controls=False):
    rows = [json.loads(x) for x in (root / "cases.jsonl").read_text().splitlines()]
    x = np.memmap(root / "audio.f32", mode="r", dtype="<f4").reshape(-1, 2)
    offset = 0
    errors = []
    examples = set()
    if len(rows) % 2 or not rows:
        raise ValueError("missing paired case")
    for a, b in zip(rows[::2], rows[1::2], strict=True):
        n = a["samples"]
        if a["offset"] != offset * 8 or b["offset"] != (offset + n) * 8 or n % 320:
            raise ValueError("PCM and metadata are misaligned")
        if (
            not a["speech"]
            or b["speech"]
            or dict(a, speech=False, offset=b["offset"]) != b
        ):
            raise ValueError("unmatched negative")
        positive = x[offset : offset + n]
        negative = x[offset + n : offset + 2 * n]
        if (
            len(negative) != n
            or not np.isfinite(positive).all()
            or np.max(np.abs(positive[:, 0])) >= 1
        ):
            raise ValueError("bad PCM")
        np.testing.assert_array_equal(positive[:, 1], negative[:, 1])
        if bool(positive[:, 1].any()) != (a["noise"] == "echo"):
            raise ValueError("reference mismatch")
        offset += 2 * n
        mix = positive[:, 0].astype(float)
        noise = negative[:, 0].astype(float)
        if a["noise"] == "echo" and noise[: int(0.035 * 16000)].any():
            raise ValueError("noncausal echo")
        clean = mix - noise
        start, end = a["start"], a["end"]
        if (
            not (0 <= start < end <= n)
            or clean[:start].any()
            or clean[end:].any()
            or not clean[start:end].any()
        ):
            raise ValueError("speech outside label")
        if a["snr"] is not None:
            snr = 10 * np.log10(
                np.sum(clean[start:end] ** 2) / np.sum(noise[start:end] ** 2)
            )
            errors.append(abs(float(snr) - a["snr"]))
        elif noise.any():
            raise ValueError("non-silent clean control")
        key = f"{a['language']}-{a['noise']}-{a['snr']}"
        if export and a["snr"] in (None, 0, 10, 20) and key not in examples:
            examples.add(key)
            path = root / ("controls" if controls else "listen")
            path.mkdir(exist_ok=True)
            subprocess.run(
                [
                    "ffmpeg",
                    "-loglevel",
                    "error",
                    "-f",
                    "f32le",
                    "-ar",
                    "16000",
                    "-ac",
                    "1",
                    "-i",
                    "-",
                    "-af",
                    "volume=5dB,alimiter=limit=0.92:latency=1",
                    "-b:a",
                    "24k",
                    "-y",
                    str(path / (key + ".mp3")),
                ],
                input=(negative if controls else positive)[:, 0].tobytes(),
                check=True,
            )
    if offset != len(x) or not errors or max(errors) > 0.001:
        raise ValueError("incorrect size or SNR")
    with (root / "audio.f32").open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    result = {"cases": len(rows), "maxErrorDb": max(errors), "sha256": digest}
    (root / "audit.json").write_text(json.dumps(result))
    print(root, result, flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("roots", type=Path, nargs="+")
    p.add_argument("--export", action="store_true")
    p.add_argument(
        "--controls",
        action="store_true",
        help="export matched negatives in place of the speech mix",
    )
    args = p.parse_args()
    for root in args.roots:
        verify(root, args.export or args.controls, args.controls)
