"""Mix recorded competing voices, road noise and time-varying speaker paths."""

import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
from audit import verify
from fixtures import RATE, band, rms, unit

ROUTES = ("short", "long", "motion", "clock", "switch", "drop", "clipped", "two")
LEVELS = (20, 10, 0, -5)


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def voices(source):
    reference = json.loads((source / "audit.json").read_text())
    raw = source / "audio.f32"
    if digest(raw) != reference["sha256"]:
        raise ValueError("recorded corpus changed")
    audio = np.memmap(raw, mode="r", dtype="<f4").reshape(-1, 2)
    labels = (source / "cases.jsonl").read_text().splitlines()
    groups = {"en": [], "nb": []}
    for line in labels:
        row = json.loads(line)
        if row["noise"] != "clean" or not row["speech"]:
            continue
        n, start, end = row["samples"], row["start"], row["end"]
        offset = row["offset"] // 8
        x = audio[offset : offset + n]
        if (
            not 0 < start < end < n
            or x.shape != (n, 2)
            or x[:, 1].any()
            or x[:start, 0].any()
            or x[end:, 0].any()
            or not rms(x[start:end, 0]) > 0
        ):
            raise ValueError("invalid clean source")
        groups[row["language"]].append((row, x[:, 0].astype(float)))
    if reference["cases"] != len(labels) or any(len(g) != 24 for g in groups.values()):
        raise ValueError("expected the 48 clean sources from the competing speech set")
    return reference["sha256"], groups


def path_audio(row, source, path, seed):
    rng = np.random.default_rng([seed, row["phrase"]])
    n = row["samples"]
    clock = np.arange(n)
    start = row["start"]
    # Repeat a different utterance, with a short pause and tapered joins.
    other = source.copy()
    fade = np.linspace(0, 1, 160)
    other[:160] *= fade
    other[-160:] *= fade[::-1]
    other = np.r_[unit(other), np.zeros(1920)]
    phase = int(rng.integers(len(other)))
    playback = np.take(other, clock + phase, mode="wrap")
    short = rng.uniform(0.056, 0.164) * RATE
    late = rng.uniform(0.224, 0.296) * RATE
    switch = start + int(rng.uniform(-0.27, 0.24) * RATE)
    gap = max(0, start - RATE // 4)
    motion = 11 * np.sin(clock / RATE * 2 * np.pi * 1.1)
    drift = 0.00012 * clock
    rumble = unit(band(rng.standard_normal(n), 40, 250))
    rumble[:1280] *= np.clip((clock[:1280] - 640) / 640, 0, 1)

    def delay(at):
        return np.interp(clock - at, clock, playback, left=0, right=0)

    def room(at):
        return delay(at) + 0.32 * delay(at + 80) - 0.18 * delay(at + 176)

    if path == "short" or path == "drop":
        echo = room(short)
    elif path == "long":
        echo = room(late)
    elif path == "motion":
        echo = room(late + motion)
    elif path == "clock":
        echo = room(late + drift)
    elif path == "switch":
        mix = np.clip((clock - switch) / 384, 0, 1)
        echo = room(short) * (1 - mix) + room(late) * mix
    elif path == "clipped":
        echo = np.tanh(1.75 * (room(late) + 0.51 * delay(late + 410)))
    elif path == "two":
        echo = room(short) + 0.73 * room(late)
    else:
        raise ValueError("unknown route")
    reference = 0.65 * playback / np.max(np.abs(playback))
    if path == "drop":
        reference[gap : gap + RATE // 2] = 0
    noise = unit(band(echo, 250, 3920)) + 0.16 * rumble
    params = {
        "phase": phase,
        "shortMs": short / 16,
        "longMs": late / 16,
        "switchAt": switch if path == "switch" else None,
        "gapAt": gap if path == "drop" else None,
        "noiseHash": hashlib.sha256(noise.astype("<f4").tobytes()).hexdigest(),
        "referenceHash": hashlib.sha256(reference.astype("<f4").tobytes()).hexdigest(),
    }
    return noise, reference, params


def generate(out, source_digest, groups, path, seed):
    out.mkdir()
    with (out / "audio.f32").open("xb") as pcm, (out / "cases.jsonl").open("x") as labels:
        for language in ("en", "nb"):
            opposite = groups["nb" if language == "en" else "en"]
            for index, (row, speech) in enumerate(groups[language]):
                peer, recording = opposite[(7 * index + 5) % len(opposite)]
                take = recording[peer["start"] : peer["end"]]
                noise, far, params = path_audio(row, take, path, seed)
                active = slice(row["start"], row["end"])
                gain = rms(speech[active]) / rms(noise[active])
                for level in LEVELS:
                    bed = noise * gain * 10 ** (-level / 20)
                    mixture = bed + speech
                    high = max(np.max(np.abs(mixture)), np.max(np.abs(bed)))
                    scale = min(1.0, 0.92 / high)
                    base = {
                        "seed": seed,
                        "sourceSeed": row["seed"],
                        "phrase": row["phrase"],
                        "otherPhrase": peer["phrase"],
                        "language": language,
                        "samples": row["samples"],
                        "start": row["start"],
                        "end": row["end"],
                        "noise": "echo",
                        "snr": level,
                        "path": path,
                        "source": source_digest,
                        "micScale": scale,
                        **params,
                    }
                    for present, track in [(True, mixture), (False, bed)]:
                        stamp = dict(base, offset=pcm.tell(), speech=present)
                        labels.write(json.dumps(stamp, separators=(",", ":")) + "\n")
                        np.column_stack((track * scale, far)).astype("<f4").tofile(pcm)
    verify(out, False)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    parser.add_argument("path", choices=ROUTES)
    parser.add_argument("--seed", type=int, default=517145)
    args = parser.parse_args()
    generate(args.destination, *voices(args.source), args.path, args.seed)
