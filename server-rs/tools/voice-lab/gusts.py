"""One hour of paired detector exposure on independent gust and road controls."""

import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
from fixtures import FRAME, RATE, band, noise, unit

SCENES = ("wind", "airflow", "window")
DURATION = 20


def generate(name, index, seed, n):
    rng = np.random.default_rng([seed, index, SCENES.index(name)])
    if name == "wind":
        raw = noise("wind", n, rng, None)
    else:
        # Vary low-frequency turbulence and broadband air pressure
        # independently. Mix the noise before simulating a microphone roll-off.
        t = np.arange(n) / RATE
        road = noise("road", n, rng, None)
        low = unit(
            band(rng.standard_normal(n), rng.uniform(25, 80), rng.uniform(270, 470))
        )
        high = unit(band(rng.standard_normal(n), 220, 7200))
        breath = low + rng.uniform(0.25, 0.6) * high
        env = np.full(n, 0.09)
        for k in range(int(n / RATE * 1.4)):
            center = rng.uniform(0, n / RATE)
            width = rng.uniform(0.012, 0.34)
            env += rng.uniform(0.1, 1.3) * np.exp(-(((t - center) / width) ** 2))
        raw = road * rng.uniform(0.12, 0.4) + breath * env
        if name == "window":
            raw = band(raw, rng.uniform(65, 180), rng.uniform(4550, 6500))
    wave = unit(raw)
    gain = min(10 ** (rng.uniform(-38, -17) / 20), 0.91 / max(abs(wave)))
    return wave * gain, float(gain)


def write(root, seed):
    root.mkdir()
    n = RATE * DURATION
    total = 0
    with (
        (root / "audio.f32").open("xb") as pcm,
        (root / "cases.jsonl").open("x") as meta,
    ):
        for name in SCENES:
            for i in range(60):
                x, gain = generate(name, i, seed, n)
                if (
                    n % FRAME
                    or len(x) != n
                    or not np.isfinite(x).all()
                    or abs(x).max() >= 1
                ):
                    raise ValueError("invalid noise-only stream")
                row = {
                    "seed": seed,
                    "phrase": i,
                    "language": "none",
                    "speech": False,
                    "noise": name,
                    "snr": None,
                    "start": 0,
                    "end": n,
                    "samples": n,
                    "gain": gain,
                    "offset": pcm.tell(),
                }
                print(json.dumps(row), file=meta)
                np.column_stack((x, np.zeros(n))).astype("<f4").tofile(pcm)
                total += n
    if total != 3600 * RATE:
        raise ValueError("incomplete control hour")
    with (root / "audio.f32").open("rb") as stream:
        sha = hashlib.file_digest(stream, "sha256").hexdigest()
    stats = {
        "sha256": sha,
        "frames": total // FRAME,
        "cases": total // n,
        "seconds": total // RATE,
    }
    (root / "audit.json").write_text(json.dumps(stats))
    print(json.dumps(stats), flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("root", type=Path)
    p.add_argument("--seed", type=int, default=20401)
    write(**vars(p.parse_args()))
