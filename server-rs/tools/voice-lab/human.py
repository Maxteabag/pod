"""Mix recorded speech and traffic. Keep source recordings and mixtures private.

The active interval is an energy-based approximation. It is suitable for
paired comparisons and coarse detection rates. It is not a phonetic label.
"""

import argparse
import hashlib
import json
import re
from pathlib import Path

import numpy as np
from audit import verify
from recorded import FRAME, RATE, put, read_audio, rms
from scipy.io import wavfile


def bounds(voice):
    """Use three active 10 ms bins in five to exclude isolated clicks."""
    n = RATE // 100
    bins = np.pad(voice, (0, -len(voice) % n)).reshape(-1, n)
    levels = np.sqrt(np.mean(bins * bins, axis=1))
    quiet, loud = np.percentile(levels, [10, 95])
    threshold = float(np.clip(3 * quiet, 0.02 * loud, 0.10 * loud))
    active = levels > threshold
    voiced = np.convolve(active, np.ones(5), mode="same") >= 3
    indices = np.nonzero(active & voiced)[0]
    if len(indices) < 10 or threshold <= 0:
        raise ValueError("insufficient sustained signal")
    start = max(0, int(indices[0] - 1) * n)
    end = min(len(voice), int(indices[-1] + 2) * n)
    return start, end, threshold


def speech(manifest, seed):
    used = set()
    for i, item in enumerate(json.loads(manifest.read_text())):
        lang, name = item["language"], item["file"]
        if (
            lang not in ("en_us", "nb_no")
            or not re.fullmatch(r"[0-9]+[.]wav", name)
            or (lang, item["prompt"]) in used
        ):
            raise ValueError("invalid manifest or repeated sentence")
        used.add((lang, item["prompt"]))
        path = manifest.parent / lang / name
        rate, data = wavfile.read(path)
        if (
            rate != RATE
            or data.shape != (item["samples"],)
            or data.dtype != np.float32
            or not np.isfinite(data).all()
        ):
            raise ValueError(f"unexpected audio format for {path}")
        original = data.astype(float)
        first, last, threshold = bounds(original)
        x = original[first:last]
        rng = np.random.default_rng([seed, i])
        start = int(rng.uniform(0.78, 1.58) * RATE)
        end = start + len(x)
        n = ((end + 2 * RATE + FRAME - 1) // FRAME) * FRAME
        gain = float(10 ** (rng.uniform(-35, -20) / 20))
        voice = np.pad(x * (gain / rms(x)), (start, n - end))
        metadata = {
            **item,
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "sourceFirst": first,
            "sourceEnd": last,
            "threshold": threshold,
        }
        row = {
            "phrase": i,
            "seed": seed,
            "language": lang[:2],
            "style": "recorded",
            "start": start,
            "end": end,
            "gain": gain,
            "samples": n,
        }
        yield metadata, row, voice


def generate(output, manifest, recordings, seed):
    if not recordings or len({k for k, _ in recordings} | {"clean"}) <= len(recordings):
        raise ValueError("distinct recording names are required")
    ambient = [(key, read_audio(path)) for key, path in recordings]
    inventory = {
        "manifest": hashlib.sha256(manifest.read_bytes()).hexdigest(),
        "seed": seed,
        "sources": [],
        "recordings": {
            k: hashlib.sha256(p.read_bytes()).hexdigest() for k, p in recordings
        },
    }
    output.mkdir()
    with (
        (output / "audio.f32").open("xb") as pcm,
        (output / "cases.jsonl").open("x") as log,
    ):
        for info, row, voice in speech(manifest, seed):
            inventory["sources"].append(info)
            n = row["samples"]
            active = slice(row["start"], row["end"])
            for index, (name, recording) in enumerate([("clean", None), *ambient]):
                if recording is None:
                    pos, reference = 0, np.zeros(n)
                else:
                    rng = np.random.default_rng([seed, row["phrase"], index])
                    pos = int(rng.integers(0, len(recording) - n + 1))
                    reference = recording[pos : pos + n]
                    if rms(reference[active]) == 0:
                        raise ValueError(f"silent bed for {name}")
                    reference = reference * rms(voice[active]) / rms(reference[active])
                for snr in [None] if recording is None else [20, 15, 10, 5, 0]:
                    bed = reference * 10 ** (-(snr or 0) / 20)
                    peak = max(abs(voice + bed).max(), abs(bed).max())
                    adjustment = min(1.0, 0.92 / peak)
                    for present, mix in [(True, voice + bed), (False, bed)]:
                        label = {
                            **row,
                            "noise": name,
                            "speech": present,
                            "snr": snr,
                            "backgroundStart": pos,
                            "gain": float(row["gain"] * adjustment),
                        }
                        put(pcm, log, label, mix * adjustment)
    verify(output, False)
    inventory["audit"] = json.loads((output / "audit.json").read_text())
    expected = 2 * len(inventory["sources"]) * (1 + 5 * len(recordings))
    if inventory["audit"]["cases"] != expected:
        raise ValueError("wrong number of recordings")
    (output / "sources.json").write_text(json.dumps(inventory, indent=2))
    print("verified", len(inventory["sources"]), "sources and", expected // 2, "pairs")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--seed", type=int, default=381143)
    parser.add_argument(
        "--recording", action="append", nargs=2, required=True, metavar=("NAME", "WAV")
    )
    args = parser.parse_args()
    generate(
        args.output, args.manifest, [(n, Path(p)) for n, p in args.recording], args.seed
    )
