"""Check an idealized prior speaker measurement against a fixed mic track.

This experiment simulates a calibration. Never play a calibration signal on a
live call. The fit only sees independent probe audio. The signal subsequently
supplied as an echo reference is a causal transform of the speaker samples.
"""

import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
from audit import verify
from echo_paths import echo, inputs
from fixtures import RATE, unit
from scipy import signal


def fit(probe, pickup):
    # A noise pulse train estimates the impulse response of a static path.
    # Keep a 40 ms neighborhood around its dominant path and zero weak taps.
    correlation = signal.correlate(pickup, probe, mode="full", method="fft")
    h = correlation[len(probe) - 1 :] / np.dot(probe, probe)
    peak = int(np.argmax(abs(h[: int(RATE * 0.35)])))
    begin = max(0, peak - 40)
    response = h[begin : peak + 600].copy()
    response[abs(response) < 0.06 * abs(h[peak])] = 0
    size = abs(response).sum()
    if size <= 1e-9:
        raise ValueError("no calibration response")
    response /= size
    return max(0, peak - RATE // 10), response, peak - begin


def calibration(index, seed, kind, speaker_count):
    # Only this source simulator gets the known path settings. Consume
    # the playback rotation draw as in the original scene generator.
    path = np.random.default_rng([seed, index])
    path.integers(speaker_count)
    rng = np.random.default_rng([485733, seed, index])
    stimulus = unit(rng.normal(size=2 * RATE))
    mic, _, delay = echo(stimulus, kind, path)
    noisy = mic + 0.1 * unit(rng.normal(size=len(mic)))
    return fit(stimulus, noisy), delay


def transform(reference, mode, estimate):
    shift, kernel, lead = estimate
    if mode == "delay":
        signal_out = reference
    else:
        shift = max(0, shift - lead)
        signal_out = signal.lfilter(kernel, [1.0], reference)
    return np.pad(signal_out, (shift, 0))[: len(reference)]


def generate(output, source, scenes, mode):
    voices = inputs(source)
    raw = scenes / "audio.f32"
    with raw.open("rb") as stream:
        if (
            hashlib.file_digest(stream, "sha256").hexdigest()
            != json.loads((scenes / "audit.json").read_text())["sha256"]
        ):
            raise ValueError("the recorded microphone input changed")
    labels = [json.loads(s) for s in (scenes / "cases.jsonl").read_text().splitlines()]
    mapping = {}
    for index, (row, _) in enumerate(voices):
        other = voices[(index + 1) % len(voices)][0]
        mapping[row["seed"], row["phrase"]] = (index, other["end"] - other["start"])
    if len(mapping) != len(voices):
        raise ValueError("ambiguous input")
    prepared = {}
    pcm = np.memmap(raw, mode="r", dtype="<f4").reshape(-1, 2)
    output.mkdir()
    with (output / "audio.f32").open("xb") as stream:
        for label in labels:
            index, n = mapping[label["sourceSeed"], label["phrase"]]
            kind = label["path"]
            if mode == "stale":
                kind = "steady" if kind == "late" else "late"
            key = (index, label["seed"], kind)
            if key not in prepared:
                prepared[key] = calibration(*key, n)
            estimate, delay = prepared[key]
            if mode != "stale" and abs(delay - label["delayMs"]) > 1e-7:
                raise ValueError("unmatched room simulation")
            if label["offset"] != stream.tell():
                raise ValueError("unaligned input")
            a = label["offset"] // 8
            piece = pcm[a : a + label["samples"]].copy()
            piece[:, 1] = transform(piece[:, 1], mode, estimate)
            if not np.isfinite(piece).all() or abs(piece).max() > 1:
                raise ValueError("bad level")
            piece.tofile(stream)
    (output / "cases.jsonl").write_bytes((scenes / "cases.jsonl").read_bytes())
    changed = np.memmap(output / "audio.f32", mode="r", dtype="<f4").reshape(-1, 2)
    if not np.array_equal(pcm[:, 0], changed[:, 0]):
        raise ValueError("the microphone must stay fixed")
    verify(output, False)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("output", type=Path)
    p.add_argument("source", type=Path)
    p.add_argument("scenes", type=Path)
    p.add_argument("mode", choices=["delay", "filter", "stale"])
    generate(**vars(p.parse_args()))
