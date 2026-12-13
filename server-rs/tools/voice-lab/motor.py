"""Harmonic and rising engine challenges independent of the original cabin seeds."""

import argparse
import json
from pathlib import Path

import numpy as np
from fixtures import FRAME, RATE, SWEEP, Synth, band, noise, rms, unit

PHRASES = [
    ("nb", [("nb", "Skru ned volumet litt.")]),
    ("en", [("en-us", "Please pause the answer.")]),
    ("mix", [("nb", "Hei, kan du"), ("en", "check my calendar?")]),
    ("nb", [("nb", "Sjekk når toget går.")]),
    ("en", [("en", "Tell me when it is ready.")]),
    ("mix", [("nb", "Gi meg en kort status"), ("en-us", "in English.")]),
]


VALIDATION_PHRASES = [
    ("nb", [("nb", "Finn veien hjem.")]),
    ("en", [("en", "Is the last ticket still open?")]),
    ("mix", [("en-us", "Leave a reminder"), ("nb", "til klokka sju.")]),
    ("nb", [("nb", "Pause!")]),
    ("en", [("en", "Wait.")]),
    ("mix", [("nb", "Åpne"), ("en", "the last link.")]),
]


def interference(rng, kind, n, synth):
    t = np.arange(n) / RATE
    road = noise("road", n, rng, synth)
    if kind == "idle":
        hz = rng.uniform(55, 115) + rng.uniform(0.2, 3) * np.sin(
            2 * np.pi * t * rng.uniform(0.8, 1.5)
        )
        orders = range(1, 7)
    elif kind == "rev":
        hz = rng.uniform(45, 65) + rng.uniform(45, 110) * (
            0.5 - 0.5 * np.cos(2 * np.pi * t / rng.uniform(1.6, 3.2))
        )
        orders = range(1, 9)
    elif kind == "fan":
        hz = rng.uniform(145, 290) * (1 + 0.006 * np.sin(8 * t))
        orders = range(1, 5)
    else:
        # A mid-clip, two-note transient. It is deliberately inside the
        # speech band and has no playback reference.
        start = rng.uniform(0.3, 1.05)
        duration = rng.uniform(0.12, 0.55)
        hz = rng.uniform(315, 465)
        burst = np.sin(2 * np.pi * t * hz) + 0.7 * np.sin(
            2 * np.pi * t * hz * rng.uniform(1.15, 1.35)
        )
        envelope = np.clip(100 * (t - start), 0, 1) * np.clip(
            100 * (start + duration - t), 0, 1
        )
        return unit(road + rng.uniform(0.8, 2.5) * envelope * burst)
    phase = 2 * np.pi * np.cumsum(hz) / RATE
    slope = rng.uniform(0, 0.65)
    tones = sum(
        rng.uniform(0.75, 1.25)
        * np.sin(k * phase + rng.uniform(-np.pi, np.pi))
        / k**slope
        for k in orders
    )
    if kind == "fan":
        air = unit(band(rng.normal(size=n), 260, 5000))
        return unit(
            road + unit(tones) * rng.uniform(0.7, 2) + air * rng.uniform(0.12, 0.7)
        )
    return unit(road + unit(tones) * rng.uniform(0.7, 1.9))


def generate(root, seeds, phrases=PHRASES):
    root.mkdir()
    synth = Synth()
    with (
        (root / "audio.f32").open("xb") as pcm,
        (root / "cases.jsonl").open("x") as manifest,
    ):
        for seed in seeds:
            for idx, (language, parts) in enumerate(phrases):
                voice = np.random.default_rng([seed, idx, 0])
                speed = int(voice.integers(136, 193))
                pitch = int(voice.integers(32, 63))
                pieces = [
                    synth.speak(lang, words, speed, pitch) for lang, words in parts
                ]
                source = unit(
                    np.concatenate(
                        [pieces[0]] + [np.r_[np.zeros(1600), p] for p in pieces[1:]]
                    )
                )
                start = int(RATE * voice.uniform(0.85, 1.7))
                end = start + len(source)
                n = ((end + 2 * RATE + FRAME - 1) // FRAME) * FRAME
                speech = np.pad(source, (start, n - end))
                level = 10 ** (voice.uniform(-36, -18) / 20)
                for j, kind in enumerate(("idle", "rev", "fan", "horn"), 1):
                    rng = np.random.default_rng([seed, idx, j])
                    control = interference(rng, kind, n, synth)
                    for snr in SWEEP:
                        bg = control * 10 ** (-snr / 20) / rms(control[start:end])
                        gain = min(
                            level, 0.94 / max(abs(speech + bg).max(), abs(bg).max())
                        )
                        for positive in [True, False]:
                            meta = {
                                "seed": seed,
                                "phrase": idx,
                                "language": language,
                                "noise": kind,
                                "start": start,
                                "end": end,
                                "samples": n,
                                "speech": positive,
                                "snr": snr,
                                "gain": float(gain),
                                "offset": pcm.tell(),
                            }
                            print(json.dumps(meta), file=manifest)
                            mic = gain * (speech + bg if positive else bg)
                            np.column_stack((mic, np.zeros_like(mic))).astype(
                                "<f4"
                            ).tofile(pcm)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("--seeds", type=int, nargs="+")
    parser.add_argument(
        "--validation",
        action="store_true",
        help="different prompts and independent engine seeds",
    )
    args = parser.parse_args()
    if args.validation:
        generate(args.root, args.seeds or [3131, 8933], VALIDATION_PHRASES)
    else:
        generate(args.root, args.seeds or [113, 717])
