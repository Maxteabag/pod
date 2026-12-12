"""Mix synthetic utterances with unmodified sections of recorded vehicle noise.

Keep the original files outside the repository. Generated audio and isolated
noise are for private evaluation. Only numerical comparisons enter the report.
"""

import argparse
import hashlib
import json
import wave
from pathlib import Path

import numpy as np
from audit import verify
from fixtures import FRAME, RATE, Synth, rms, unit


def read_audio(path, minimum=20 * RATE):
    with wave.open(str(path)) as reader:
        if (reader.getnchannels(), reader.getsampwidth(), reader.getframerate()) != (
            1,
            2,
            RATE,
        ):
            raise ValueError(f"{path} must be mono 16 kHz signed PCM16")
        n = reader.getnframes()
        data = np.frombuffer(reader.readframes(n), dtype="<i2").astype(float) / 32768
        if len(data) != n or n < minimum or not (0 < rms(data) < 1):
            raise ValueError("truncated or empty recording")
    return data


def clean_rows(path):
    pcm = np.memmap(path / "audio.f32", mode="r", dtype="<f4").reshape(-1, 2)
    for s in (path / "cases.jsonl").read_text().splitlines():
        r = json.loads(s)
        if r["noise"] != "clean" or not r["speech"]:
            continue
        pos = r["offset"] // 8
        audio = pcm[pos : pos + r["samples"], 0].astype(float)
        if (
            len(audio) != r["samples"]
            or audio[: r["start"]].any()
            or audio[r["end"] :].any()
        ):
            raise ValueError("invalid clean recording")
        yield r, audio


def put(pcm, log, row, x):
    if (
        not np.isfinite(x).all()
        or len(x) != row["samples"]
        or x.max() >= 1
        or x.min() < -1
    ):
        raise ValueError("invalid level or sample count")
    print(json.dumps({**row, "offset": pcm.tell()}), file=log)
    np.column_stack((x, np.zeros(len(x)))).astype("<f4").tofile(pcm)


PHRASES = [
    [("nb", "Ta til høyre ved den røde bygningen.")],
    [("en", "Could you cancel that timer?")],
    [("nb", "Ring kontoret"), ("en", "when we park.")],
    [("nb", "Vis meg neste avkjøring.")],
    [("en", "Give me a minute.")],
    [("en", "Switch to the playlist"), ("nb", "fra i går.")],
    [("nb", "Ja, gjør det.")],
    [("en", "No, wait.")],
    [("nb", "Hvor er"), ("en", "the nearest café?")],
]


def unseen(voices, seed):
    from natural import Natural

    for j, (style, engine) in enumerate(
        [("formant", Synth()), ("neural", Natural(voices))]
    ):
        for i, parts in enumerate(PHRASES):
            rng = np.random.default_rng([seed, i, j])
            speed = int(rng.integers(139, 193))
            pitch = int(rng.integers(36, 68))
            clips = [engine.speak(lang, text, speed, pitch) for lang, text in parts]
            if len(clips) > 1:
                clips.insert(1, np.zeros(int(rng.integers(1600, 3000))))
            voice = unit(np.concatenate(clips))
            start = int(rng.uniform(0.74, 1.54) * RATE)
            end = start + len(voice)
            n = ((end + 2 * RATE + FRAME - 1) // FRAME) * FRAME
            level = 10 ** (rng.uniform(-35, -20) / 20)
            yield (
                style,
                {
                    "seed": seed + j,
                    "phrase": i,
                    "language": parts[0][0] if len(parts) == 1 else "mix",
                    "start": start,
                    "end": end,
                    "samples": n,
                    "gain": level,
                },
                np.pad(voice * level, (start, n - end)),
            )


def generate(output, recordings, seed, natural=None, tuning=None, voices=None):
    if voices is None:
        if natural is None or tuning is None:
            raise ValueError("provide original speech sets or new voices")
        utterances = (
            (style, row, x)
            for style, path in [("formant", tuning), ("neural", natural)]
            for row, x in clean_rows(path)
        )
        expected = 24
    else:
        if natural is not None or tuning is not None:
            raise ValueError("choose one voice set")
        utterances = unseen(voices, seed)
        expected = 18
    ambient = [(name, read_audio(path)) for name, path in recordings]
    if len({name for name, _ in ambient}) != len(ambient) or not ambient:
        raise ValueError("provide distinct recording names")
    output.mkdir()
    metadata = {"offsetSeed": seed, "recordings": {}}
    for (name, x), (_, path) in zip(ambient, recordings, strict=True):
        metadata["recordings"][name] = {
            "seconds": len(x) / RATE,
            "rms": float(rms(x)),
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        }
    # A second recording is never treated as an additional speaker. Only
    # randomize the starting offset for a given source sentence and route.
    paired = output / "paired"
    paired.mkdir()
    with (
        (paired / "audio.f32").open("xb") as pcm,
        (paired / "cases.jsonl").open("x") as log,
    ):
        for style, row, voice in utterances:
            n = row["samples"]
            active = slice(row["start"], row["end"])
            for index, (name, recording) in enumerate(ambient):
                rng = np.random.default_rng([seed, row["seed"], row["phrase"], index])
                pos = int(rng.integers(0, len(recording) - n + 1))
                reference = recording[pos : pos + n]
                level = rms(reference[active])
                if not level:
                    raise ValueError("empty speech-region background")
                for snr in [20, 15, 10, 5, 0]:
                    bed = reference * rms(voice[active]) * 10 ** (-snr / 20) / level
                    adjustment = min(
                        1.0, 0.92 / max(abs(voice + bed).max(), abs(bed).max())
                    )
                    for present, x in [(True, voice + bed), (False, bed)]:
                        label = {
                            **row,
                            "style": style,
                            "noise": name,
                            "speech": present,
                            "snr": snr,
                            "backgroundStart": pos,
                            "gain": float(row["gain"] * adjustment),
                        }
                        put(pcm, log, label, x * adjustment)
    verify(paired, False)
    metadata["pairs"] = json.loads((paired / "audit.json").read_text())
    if metadata["pairs"]["cases"] != expected * len(ambient) * 10:
        raise ValueError("unexpected number of matched control pairs")

    write_backgrounds(output, ambient, seed, metadata)


def write_backgrounds(output, ambient, seed, metadata):
    # Also run each entire bed at its recorded level, once per recording.
    # Do not inflate exposure by adding the overlapping mixed cases.
    unscaled = output / "unscaled"
    unscaled.mkdir()
    with (
        (unscaled / "audio.f32").open("xb") as pcm,
        (unscaled / "cases.jsonl").open("x") as log,
    ):
        for i, (name, x) in enumerate(ambient):
            x = x.astype(float, copy=False)
            n = (len(x) // 320) * 320
            row = {
                "seed": seed,
                "phrase": i,
                "language": "none",
                "noise": name,
                "speech": False,
                "samples": n,
                "start": 0,
                "end": n,
                "snr": None,
                "gain": 1,
            }
            put(pcm, log, row, x[:n])
    with (unscaled / "audio.f32").open("rb") as stream:
        metadata["unscaledSha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
    (output / "sources.json").write_text(json.dumps(metadata, indent=2))
    print(json.dumps(metadata))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("--natural", type=Path)
    parser.add_argument("--controls-only", action="store_true")
    parser.add_argument("--tuning", type=Path)
    parser.add_argument("--voices", type=Path)
    parser.add_argument("--seed", type=int, default=65131)
    parser.add_argument(
        "--recording", action="append", nargs=2, required=True, metavar=("NAME", "WAV")
    )
    args = parser.parse_args()
    recordings = [(n, Path(w)) for n, w in args.recording]
    if args.controls_only:
        if args.voices or args.natural or args.tuning:
            parser.error("controls-only cannot take speech sets")
        if len({n for n, _ in recordings}) != len(recordings):
            parser.error("provide distinct recording names")
        ambient = [(n, read_audio(p, minimum=FRAME)) for n, p in recordings]
        args.output.mkdir()
        digests = {n: hashlib.sha256(p.read_bytes()).hexdigest() for n, p in recordings}
        write_backgrounds(args.output, ambient, args.seed, {"sha256": digests})
    else:
        generate(
            args.output, recordings, args.seed, args.natural, args.tuning, args.voices
        )
