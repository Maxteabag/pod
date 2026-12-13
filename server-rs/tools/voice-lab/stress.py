"""Additional held-out stressors for motion, narrow inputs and competing speech.

Generate each group in a fresh process, preserving the order of calls into the
formant synthesizer. Source speech comes from the independent synthesis set.
No control or microphone in this file supplies a far-end reference.
"""

import argparse
import json
from pathlib import Path

import numpy as np
from fixtures import FRAME, RATE, Synth, band, noise, rms, unit
from scipy import signal


def voices(root):
    audio = np.memmap(root / "audio.f32", mode="r", dtype="<f4").reshape(-1, 2)
    for line in (root / "cases.jsonl").read_text().splitlines():
        row = json.loads(line)
        if row["noise"] != "clean" or not row["speech"]:
            continue
        offset = row["offset"] // 8
        yield (
            row,
            unit(audio[offset + row["start"] : offset + row["end"], 0].astype(float)),
        )


def challenge(source, synth, manifest, raw):
    """Paired utterances under rapid changes, impacts, harmonics or a second voice."""
    for original, voice in voices(source):
        for k, scene in enumerate(
            [
                "late-radio",
                "late-echo",
                "stationary",
                "tunnel",
                "hfp",
                "resonance",
                "doors",
                "whisper-level",
            ]
        ):
            rng = np.random.default_rng([1199, original["phrase"], original["seed"], k])
            start = int(RATE * rng.uniform(1.9, 2.7))
            end = start + len(voice)
            n = ((end + RATE * 2 + FRAME - 1) // FRAME) * FRAME
            t = np.arange(n) / RATE
            intro = int(rng.uniform(0.95, 1.55) * RATE)
            road = noise("road", n, rng, synth)
            x = voice.copy()
            level = 0.04
            if scene == "late-radio":
                bg = noise("radio", n, rng, synth)
                bg[:intro] = 0
                bg += 0.05 * road
            elif scene == "late-echo":
                bg, _ = noise("echo", n - intro, rng, synth)
                bg = np.pad(bg, (intro, 0)) + 0.025 * road
                # Intentionally no reference. Measures isolated-route policy
                # when an output thought to be isolated leaks into the mic.
            elif scene == "stationary":
                bg = road
            elif scene == "tunnel":
                env = 1 + 4 / (1 + np.exp(-18 * (t - intro / RATE)))
                bg = road * env + noise("wind", n, rng, synth) * 0.3
            elif scene == "hfp":

                def phone(y):
                    return signal.resample_poly(
                        signal.resample_poly(band(y, 250, 3350), 1, 2), 2, 1
                    )[: len(y)]

                bg = phone(noise("cabin", n, rng, synth))
                x = unit(phone(x))
            elif scene == "resonance":
                # Low engine order and its strong harmonics above 300 Hz.
                ph = 2 * np.pi * rng.uniform(65, 110) * t + 6 * np.sin(t * 2 * np.pi)
                bg = road + 0.4 * sum(np.sin(ph * j) for j in range(1, 7))
            elif scene == "doors":
                bg = 0.1 * road
                for center in (
                    intro,
                    int(start + 0.25 * len(x)),
                    min(n - 2000, end + 3000),
                ):
                    age = np.arange(2000) / RATE
                    bg[center : center + 2000] += np.exp(-age * 65) * (
                        rng.normal(size=2000) + 2 * np.sin(2 * np.pi * 185 * age)
                    )
            else:
                level = 10 ** (-48 / 20)
                bg = noise("cabin", n, rng, synth)
            for snr in (20, 10, 0):
                clean = np.pad(x, (start, n - end))
                interference = bg / rms(bg[start:end]) * 10 ** (-snr / 20)
                gain = min(
                    level,
                    0.95
                    / max(abs(clean + interference).max(), abs(interference).max()),
                )
                for positive in (True, False):
                    meta = {
                        "seed": original["seed"],
                        "phrase": original["phrase"],
                        "language": original["language"],
                        "noise": scene,
                        "snr": snr,
                        "speech": positive,
                        "start": start,
                        "end": end,
                        "samples": n,
                        "gain": float(gain),
                        "offset": raw.tell(),
                        "noiseStart": intro,
                    }
                    mic = gain * (interference + clean if positive else interference)
                    raw.write(
                        np.column_stack([mic, np.zeros(n)]).astype("<f4").tobytes()
                    )
                    print(json.dumps(meta), file=manifest)


def late(_source, synth, manifest, raw):
    """Negative controls for non-stationary interference after a quiet preamble."""
    for seed in [1117, 1123, 1999, 2027]:
        for shift in ["radio", "echo"]:
            for kind in ["road", "cabin", "rain"]:
                for snr in [0, 5, 10, 15, 20]:
                    j = 1 if shift == "radio" else 2
                    rng = np.random.default_rng([seed, j, len(kind), snr])
                    n = 250 * FRAME
                    start = int(rng.uniform(1.15, 2.5) * RATE)
                    other = noise(shift, n - start, rng, synth)
                    if shift == "echo":
                        other = other[0]
                    ambient = noise(kind, n, rng, synth)
                    ambient *= 10 ** (-snr / 20) / rms(ambient[start:])
                    mix = ambient + np.pad(other, (start, 0))
                    gain = min(0.9 / max(abs(mix)), 10 ** (rng.uniform(-32, -18) / 20))
                    row = {
                        "seed": seed,
                        "phrase": 0,
                        "language": "mix",
                        "noise": "late-" + shift,
                        "ambient": kind,
                        "snr": snr,
                        "speech": False,
                        "start": start,
                        "end": n,
                        "samples": n,
                        "gain": float(gain),
                        "offset": raw.tell(),
                    }
                    raw.write(
                        np.column_stack((mix * gain, np.zeros(n)))
                        .astype("<f4")
                        .tobytes()
                    )
                    print(json.dumps(row), file=manifest)


def extra(source, synth, manifest, raw):
    """Use the same words as near speech and as a filtered, unwanted competitor."""
    for r, words in voices(source):
        for j, kind in enumerate(("near", "broadcast", "echo-leak")):
            for snr in (20, 10, 5, 0):
                rng = np.random.default_rng([909, r["seed"], j, r["phrase"], snr])
                n = 325 * FRAME
                start = int(rng.uniform(1.2, 2.5) * RATE)
                end = start + len(words)
                y = np.pad(words, (start, n - end))
                if kind == "broadcast":
                    y = unit(band(y, 300, 3300))
                    y = np.tanh(y * 0.68)
                elif kind == "echo-leak":
                    y = band(
                        y
                        + 0.33 * np.pad(y, (95, 0))[:n]
                        + 0.25 * np.pad(y, (294, 0))[:n],
                        230,
                        4150,
                    )
                bg = noise(rng.choice(["cabin", "wind", "rain", "road"]), n, rng, synth)
                y /= rms(y[start:end])
                y += bg * 10 ** (-snr / 20) / rms(bg[start:end])
                level = min(0.95 / max(abs(y)), 10 ** (rng.uniform(-35, -16) / 20))
                data = np.column_stack([level * y, np.zeros(n)]).astype("<f4")
                print(
                    json.dumps(
                        {
                            "seed": r["seed"],
                            "phrase": r["phrase"],
                            "language": r["language"],
                            "noise": kind,
                            "snr": snr,
                            "speech": kind == "near",
                            "start": start,
                            "end": end,
                            "samples": n,
                            "gain": level,
                            "offset": raw.tell(),
                        }
                    ),
                    file=manifest,
                )
                raw.write(data.tobytes())


def cold(source, _synth, manifest, raw):
    """Start just before the first word instead of learning the ambient level."""
    audio = np.memmap(source / "audio.f32", mode="r", dtype="<f4").reshape(-1, 2)
    for line in (source / "cases.jsonl").read_text().splitlines():
        case = json.loads(line)
        if case["noise"] in ("radio", "echo") or case["snr"] not in (None, 0, 10):
            continue
        skip = case["start"] // FRAME * FRAME
        first = case["offset"] // 8
        row = dict(
            case,
            start=case["start"] - skip,
            end=case["end"] - skip,
            offset=raw.tell(),
            samples=case["samples"] - skip,
        )
        audio[first + skip : first + case["samples"]].tofile(raw)
        print(json.dumps(row), file=manifest)


if __name__ == "__main__":
    modes = {"challenge": challenge, "late": late, "extra": extra, "cold": cold}
    parser = argparse.ArgumentParser()
    parser.add_argument("group", choices=modes)
    parser.add_argument("--natural", type=Path, default=Path("natural"))
    args = parser.parse_args()
    root = Path(args.group)
    root.mkdir()
    with (
        (root / "cases.jsonl").open("x") as manifest,
        (root / "audio.f32").open("xb") as raw,
    ):
        modes[args.group](args.natural, Synth(), manifest, raw)
