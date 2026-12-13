"""Test a cold microphone just before a phrase and inside sustained sound."""

import argparse
from pathlib import Path

import numpy as np
from audit import verify
from fixtures import RATE, band, noise, rms, unit
from human import speech
from recorded import put


def fan(rng, size, speed):
    slow, fast = {"low": (155, 195), "high": (225, 270)}[speed]
    spin = rng.uniform(slow, fast)
    t = np.arange(size) / RATE
    phase = (
        2
        * np.pi
        * np.cumsum(spin * (1 + rng.uniform(0.001, 0.008) * np.sin(7 * t)))
        / RATE
    )
    blades = sum(
        np.sin(order * phase + rng.uniform(-np.pi, np.pi)) / order**0.3
        for order in range(1, 6)
    )
    air = band(rng.normal(size=size), 280, 5300)
    return noise("road", size, rng, None) + 1.3 * unit(blades) + 0.21 * unit(air)


def generate(output, manifests, seed):
    # The start window includes any uncertainty of the original energy label.
    # The interior cut maximizes the quietest 10 ms bin within 80 ms.
    width = 640 * 16
    tail = 800 * 16
    output.mkdir()
    with (
        (output / "audio.f32").open("xb") as pcm,
        (output / "cases.jsonl").open("x") as log,
    ):
        for cohort, path in enumerate(manifests):
            for source, info, data in speech(path, seed):
                voice = data[info["start"] : info["end"]]
                if len(voice) < width + 20 * 160:
                    raise ValueError("need at least 840 ms of source audio")
                n = min(80, (len(voice) - width) // 160 + 8)
                energy = np.mean(voice[: n * 160].reshape(n, 160) ** 2, axis=1)
                floors = np.lib.stride_tricks.sliding_window_view(energy, 8).min(axis=1)
                inside = 160 * (10 + int(np.argmax(floors[10:])))
                for cut in (0, inside):
                    x = voice[cut : cut + width]
                    normalized = np.pad(unit(x) * info["gain"], (0, tail))
                    rng = np.random.default_rng([seed, cohort, info["phrase"], cut])
                    for kind in ("clean", "low", "high"):
                        if kind == "clean":
                            source_noise = np.zeros_like(normalized)
                        else:
                            y = fan(rng, len(normalized), kind)
                            source_noise = y * rms(normalized[:width]) / rms(y[:width])
                        for snr in [None] if kind == "clean" else [20, 10, 0]:
                            bed = source_noise * 10 ** (-(snr or 0) / 20)
                            mixed = normalized + bed
                            scale = min(
                                1.0, 0.92 / max(abs(bed).max(), abs(mixed).max())
                            )
                            for present, signal in [(True, mixed), (False, bed)]:
                                row = {
                                    "start": 0,
                                    "end": width,
                                    "cut": "inside" if cut else "beginning",
                                    "sourceSample": source["sourceFirst"] + cut,
                                    "sourceSha": source["sha256"],
                                    "cohort": cohort,
                                    "phrase": info["phrase"],
                                    "seed": seed,
                                    "language": info["language"],
                                    "noise": kind,
                                    "snr": snr,
                                    "speech": present,
                                    "samples": len(mixed),
                                    "gain": info["gain"] * scale,
                                }
                                put(pcm, log, row, signal * scale)
    verify(output, False)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("output", type=Path)
    p.add_argument("manifests", nargs="+", type=Path)
    p.add_argument("--seed", type=int, default=1124753)
    generate(**vars(p.parse_args()))
