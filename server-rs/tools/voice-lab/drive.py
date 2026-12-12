"""Replay long drives without resetting the detector between voice requests."""

import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
from fixtures import FRAME, RATE, rms
from recorded import clean_rows, put, read_audio
from score import events, replay

BEDS = (
    "cabin",
    "window",
    "street",
    "highwind",
    "mountain",
    "van",
    "highway",
    "wipers",
    "desert",
    "wetroad",
    "gravel",
    "airflow",
)


def generate(output, sources, natural, tuning, seed):
    clips = []
    for voice, folder in [("neural", natural), ("formant", tuning)]:
        for row, pcm in clean_rows(folder):
            speech = pcm[row["start"] : row["end"]]
            clips.append((voice, row, speech / rms(speech)))
    if len(clips) != 24:
        raise ValueError("expected 12 clean phrases per voice family")
    output.mkdir()
    total = 0
    with (
        (output / "audio.f32").open("xb") as audio,
        (output / "cases.jsonl").open("x") as labels,
    ):
        for index, name in enumerate(BEDS):
            bed = read_audio(sources / f"{name}.wav")
            n = len(bed) // FRAME * FRAME
            background = bed[:n] * (0.02 / rms(bed))
            mixed = background.copy()
            rng = np.random.default_rng([seed, index])
            requests = []
            position = 0
            while True:
                position += int(rng.uniform(2.2, 6.2) * RATE)
                voice, row, speech = clips[int(rng.integers(len(clips)))]
                end = position + len(speech)
                if end + 2 * RATE > n:
                    break
                section = slice(position, end)
                level = rms(background[section])
                if level <= 1e-7:
                    position = end
                    continue
                snr = [0, 5, 10, 15, 20][(index + len(requests)) % 5]
                mixed[section] += speech * level * 10 ** (snr / 20)
                requests.append(
                    {
                        "voice": voice,
                        "phrase": row["phrase"],
                        "seed": row["seed"],
                        "language": row["language"],
                        "start": position,
                        "end": end,
                        "snr": snr,
                    }
                )
                position = end
            if not requests:
                raise ValueError(f"empty drive {name}")
            gain = min(1.0, 0.92 / max(abs(background).max(), abs(mixed).max()))
            label = {
                "noise": name,
                "samples": n,
                "seed": seed,
                "gain": float(gain),
                "requests": requests,
            }
            for present, data in [(True, mixed), (False, background)]:
                put(audio, labels, {**label, "speech": present}, data * gain)
            total += len(requests)
    print("created", total, "requests", flush=True)
    audit(output)


def audit(root):
    pairs = [
        json.loads(line) for line in (root / "cases.jsonl").read_text().splitlines()
    ]
    samples = np.memmap(root / "audio.f32", dtype="<f4", mode="r").reshape(-1, 2)
    cursor = 0
    errors = []
    for key, pos, neg in zip(BEDS, pairs[::2], pairs[1::2], strict=True):
        n = pos["samples"]
        if (
            n % FRAME
            or not pos["speech"]
            or pos["noise"] != key
            or pos["offset"] != cursor * 8
            or dict(pos, offset=(cursor + n) * 8, speech=False) != neg
        ):
            raise ValueError("unpaired recording")
        mix = samples[cursor : cursor + n, 0].astype(float)
        ref = samples[cursor + n : cursor + 2 * n, 0].astype(float)
        if (
            len(ref) != n
            or samples[cursor : cursor + 2 * n, 1].any()
            or max(abs(mix).max(), abs(ref).max()) >= 1
        ):
            raise ValueError("invalid PCM")
        voice = mix - ref
        last = 0
        for req in pos["requests"]:
            start, end = req["start"], req["end"]
            if (
                not last + 2 * RATE <= start < end <= n - 2 * RATE
                or voice[last:start].any()
            ):
                raise ValueError("misaligned or overlapping requests")
            level = 20 * np.log10(rms(voice[start:end]) / rms(ref[start:end]))
            errors.append(float(abs(level - req["snr"])))
            last = end
        if voice[last:].any():
            raise ValueError("unlabelled tail")
        cursor += 2 * n
    if (
        cursor != len(samples)
        or not errors
        or not np.isfinite(errors).all()
        or max(errors) > 0.001
    ):
        raise ValueError("recording length or SNR mismatch")
    with (root / "audio.f32").open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    result = {
        "cases": len(pairs),
        "requests": len(errors),
        "maxErrorDb": max(errors),
        "sha256": digest,
    }
    (root / "audit.json").write_text(json.dumps(result))
    print(result, flush=True)


def assess(row, positive, negative):
    # A recording already open at onset is a false start here. Require a
    # complete fresh span before the next request, including on the last turn.
    seq = events(positive)
    ctrl = events(negative)
    if any(
        sign != (-1) ** i
        for stream in [seq, ctrl]
        for i, (_, sign) in enumerate(stream)
    ):
        raise ValueError("invalid event order")
    total = row["samples"] // 16
    starts = [ms for ms, e in seq if e == 1]
    stops = [ms for ms, e in seq if e == -1]
    silent = {ms for ms, e in ctrl if e == 1}
    results = []
    requests = row["requests"]
    for i, request in enumerate(requests):
        first = request["start"] / 16
        last = request["end"] / 16
        following = (
            requests[i + 1]["start"] / 16 if i + 1 < len(requests) else total + 1
        )
        hits = [t for t in starts if first < t <= last]
        start = hits[0] if hits else None
        stop = next((t for t in stops if start is not None and t > start), None)
        active = sum(e for t, e in seq if t <= first) > 0
        end = stop is not None and last <= stop < following
        results.append(
            {
                **request,
                "miss": not hits,
                "early": active,
                "collision": start in silent,
                "onsetMs": None if start is None else start - first,
                "eouMs": stop - last if end else None,
                "split": start is not None and stop is not None and stop < last,
                "intact": end and not active and len(hits) == 1,
            }
        )
    return {
        "drive": row["noise"],
        "durationMs": total,
        "controlStarts": len(silent),
        "controlActiveMs": sum((total - t) * e for t, e in ctrl),
        "extraStarts": sum(
            not any(r["start"] < t * 16 <= r["end"] for r in requests) for t in starts
        ),
        "requests": results,
    }


def evaluate(root, binary, label):
    rows, parts = replay(root, binary)
    np.save(root / (label + ".npy"), np.concatenate(parts))
    output = []
    for row, positive, negative in zip(rows[::2], parts[::2], parts[1::2], strict=True):
        out = assess(row, positive, negative)
        output.append(out)
        print(
            out["drive"],
            len(out["requests"]),
            sum(t["intact"] for t in out["requests"]),
            "intact, control starts",
            out["controlStarts"],
            flush=True,
        )
    (root / (label + ".json")).write_text(json.dumps(output))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_subparsers(required=True)
    create = mode.add_parser("generate")
    create.add_argument("output", type=Path)
    create.add_argument("sources", type=Path)
    create.add_argument("natural", type=Path)
    create.add_argument("tuning", type=Path)
    create.add_argument("--seed", default=259351, type=int)
    create.set_defaults(func=generate)
    score = mode.add_parser("score")
    score.add_argument("root", type=Path)
    score.add_argument("binary")
    score.add_argument("label")
    score.set_defaults(func=evaluate)
    options = vars(parser.parse_args())
    action = options.pop("func")
    action(**options)
