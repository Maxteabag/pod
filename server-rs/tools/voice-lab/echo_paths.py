"""Synthetic speaker paths over matched driver and playback controls."""

import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
from audit import verify
from fixtures import RATE, band, rms, unit

PATHS = ("steady", "moving", "clipped", "reflection", "drop", "late")


def inputs(root):
    raw = root / "audio.f32"
    expected = json.loads((root / "audit.json").read_text())["sha256"]
    with raw.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != expected:
            raise ValueError("input changed after audit")
    audio = np.memmap(raw, mode="r", dtype="<f4").reshape(-1, 2)
    out = []
    for line in (root / "cases.jsonl").read_text().splitlines():
        row = json.loads(line)
        if row["noise"] != "clean" or not row["speech"]:
            continue
        start = row["offset"] // 8
        mic = audio[start : start + row["samples"], 0].astype(float)
        if len(mic) != row["samples"] or not rms(mic) > 0:
            raise ValueError("invalid voice")
        out.append((row, mic))
    if len(out) != 12:
        raise ValueError("expected the twelve paired clean source utterances")
    return out


def echo(far, kind, rng):
    clock = np.arange(len(far))
    delay = rng.uniform(0.060, 0.147) * RATE
    motion = 0
    if kind == "moving":
        # Approximately 20 cm of additional path length either side.
        motion = 9.2 * np.sin(2 * np.pi * clock / RATE * 1.4)
    elif kind == "late":
        delay = rng.uniform(0.236, 0.308) * RATE
    read = clock - delay - motion

    def tapped(extra):
        return np.interp(read - extra, clock, far, left=0, right=0)

    received = tapped(0) + 0.30 * tapped(92) + 0.24 * tapped(174)
    if kind == "reflection":
        received += 0.76 * tapped(357) - 0.45 * tapped(511)
    if kind == "clipped":
        received = np.tanh(1.6 * received)
    reference = far.copy()
    if kind == "drop":
        begin = int(rng.uniform(0.4, 1.2) * RATE)
        reference[begin : begin + int(0.60 * RATE)] = 0
    return unit(band(received, 220, 4100)), reference, delay / 16


def generate(output, source):
    voices = inputs(source)
    output.mkdir()
    with (
        (output / "audio.f32").open("xb") as stream,
        (output / "cases.jsonl").open("x") as table,
    ):
        for seed in [52817, 90359]:
            for index, (r, driver) in enumerate(voices):
                n = len(driver)
                gate = slice(r["start"], r["end"])
                prior = voices[(index + 1) % len(voices)]
                if prior[0]["phrase"] == r["phrase"]:
                    raise ValueError("playback repeats the driver's words")
                ref = unit(prior[1][prior[0]["start"] : prior[0]["end"]])
                for kind in PATHS:
                    # Identical timing, source and propagation delay across
                    # the four complete paths for a given driver and seed.
                    rng = np.random.default_rng([seed, index])
                    far = np.resize(np.roll(ref, int(rng.integers(len(ref)))), n)
                    bed, reference, delay = echo(far, kind, rng)
                    level = rms(driver[gate]) / rms(bed[gate])
                    reference = 0.6 * reference / max(abs(reference))
                    for snr in [20, 10, 0]:
                        other = bed * level * 10 ** (-snr / 20)
                        mixed = driver + other
                        scale = min(1.0, 0.92 / max(abs(mixed).max(), abs(other).max()))
                        for present, x in [(True, mixed), (False, other)]:
                            row = {
                                "noise": "echo",
                                "path": kind,
                                "delayMs": delay,
                                "seed": seed,
                                "sourceSeed": r["seed"],
                                "language": r["language"],
                                "phrase": r["phrase"],
                                "speakerPhrase": prior[0]["phrase"],
                                "snr": snr,
                                "start": r["start"],
                                "end": r["end"],
                                "samples": n,
                                "speech": present,
                                "gain": r["gain"] * scale,
                                "offset": stream.tell(),
                            }
                            print(json.dumps(row), file=table)
                            np.column_stack((x * scale, reference)).astype(
                                "<f4"
                            ).tofile(stream)
    verify(output, False)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("output", type=Path)
    p.add_argument("source", type=Path)
    generate(**vars(p.parse_args()))
