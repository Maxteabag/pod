"""Pauses within a sentence, separate requests and a quiet ending with time labels."""

import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
from fixtures import FRAME, RATE, Synth, noise, rms
from natural import Natural

WORDS = {
    "nb": {
        "pause": (("nb", "Når vi kommer hjem,"), ("nb", "minn meg på å lade bilen.")),
        "two": (("nb", "Les den nye meldingen."), ("nb", "Når åpner butikken?")),
    },
    "en": {
        "pause": (("en", "When we get home,"), ("en", "remind me to plug in the car.")),
        "two": (("en", "Read the new message."), ("en", "When does the shop open?")),
    },
    "mix": {
        "pause": (
            ("nb", "Når vi kommer hjem,"),
            ("en", "remind me to plug in the car."),
        ),
        "two": (("en", "Read the new message."), ("nb", "Når åpner butikken?")),
    },
}
SCENARIOS = [("pause", ms) for ms in [300, 600, 1000, 1500]] + [
    ("two", 2100),
    ("two", 3600),
    ("fade", 180),
]


def phrases(synth, language, seed, index):
    rng = np.random.default_rng([seed, index])
    speed = int(rng.integers(142, 187))
    pitch = int(rng.integers(38, 64))
    start = int(rng.uniform(0.92, 1.44) * RATE)
    for k, (mode, gap) in enumerate(SCENARIOS):
        parts = WORDS[language]["two" if mode == "two" else "pause"]
        a, b = (synth.speak(code, text, speed, pitch) for code, text in parts)
        if mode == "fade":
            # Preserve the labelled end even when the last word is very quiet.
            fade = min(len(b), int(0.83 * RATE))
            b = b.copy()
            b[-fade:] *= np.geomspace(1.0, 0.075, fade)
        first_end = start + len(a)
        second = first_end + gap * 16
        end = second + len(b)
        # Continue real interference through the gate's longest ordinary wait.
        n = ((end + RATE * 5 + FRAME - 1) // FRAME) * FRAME
        voice = np.zeros(n)
        voice[start:first_end] = a
        voice[second:end] = b
        active = np.zeros(n, dtype=bool)
        active[start:first_end] = True
        active[second:end] = True
        voice /= rms(voice[active])
        for j, (kind, snr) in enumerate([("clean", None), ("cabin", 10), ("wind", 0)]):
            rng = np.random.default_rng([seed, index, j])
            bed = np.zeros(n)
            if snr is not None:
                bed = noise(kind, n, rng, None)
                bed *= 10 ** (-snr / 20) / rms(bed[active])
            gain = min(0.074, 0.87 / max(abs(voice + bed).max(), abs(bed).max()))
            row = {
                "seed": seed,
                "phrase": k,
                "language": language,
                "noise": kind,
                "snr": snr,
                "samples": n,
                "start": start,
                "end": end,
                "firstEnd": first_end,
                "second": second,
                "mode": mode,
                "gapMs": gap,
                "gain": float(gain),
                "parts": parts,
                "turns": [[start, first_end], [second, end]]
                if mode == "two"
                else [[start, end]],
            }
            yield row, gain * (voice + bed), gain * bed


def generate(root, voices, seed):
    root.mkdir()
    engines = {"formant": Synth(), "neural": Natural(voices)}
    with (
        (root / "audio.f32").open("xb") as stream,
        (root / "cases.jsonl").open("x") as log,
    ):
        for j, (style, engine) in enumerate(engines.items()):
            for i, language in enumerate(WORDS):
                for row, mix, negative in phrases(engine, language, seed, 3 * j + i):
                    for positive, x in [(True, mix), (False, negative)]:
                        record = {
                            **row,
                            "style": style,
                            "speech": positive,
                            "offset": stream.tell(),
                        }
                        print(json.dumps(record, ensure_ascii=False), file=log)
                        np.column_stack((x, np.zeros(len(x)))).astype("<f4").tofile(
                            stream
                        )


def audit(root):
    label = [json.loads(s) for s in (root / "cases.jsonl").read_text().splitlines()]
    pcm = np.memmap(root / "audio.f32", dtype="<f4", mode="r").reshape(-1, 2)
    cursor = 0
    errors = []
    for a, b in zip(label[::2], label[1::2], strict=True):
        n = a["samples"]
        if (
            not a["speech"]
            or b["speech"]
            or dict(a, offset=b["offset"], speech=False) != b
            or a["offset"] != cursor * 8
            or b["offset"] != (cursor + n) * 8
            or n % FRAME
        ):
            raise ValueError("invalid paired metadata")
        part = pcm[cursor : cursor + 2 * n]
        if (
            len(part) != 2 * n
            or not np.isfinite(part).all()
            or abs(part).max() >= 1
            or part[:, 1].any()
        ):
            raise ValueError("invalid PCM")
        mix = part[:n, 0].astype(float)
        bed = part[n:, 0].astype(float)
        voice = mix - bed
        start, mid, second, end = (a[k] for k in ["start", "firstEnd", "second", "end"])
        if (
            not 0 < start < mid < second < end <= n - 5 * RATE
            or second - mid != 16 * a["gapMs"]
        ):
            raise ValueError("misaligned gap or speech labels")
        if len(a["turns"]) != (2 if a["mode"] == "two" else 1):
            raise ValueError("wrong turn count")
        active = np.zeros(n, dtype=bool)
        active[start:mid] = True
        active[second:end] = True
        if (
            voice[~active].any()
            or not voice[start:mid].any()
            or not voice[second:end].any()
        ):
            raise ValueError("invalid speech placement")
        if a["snr"] is None:
            if bed.any():
                raise ValueError("non-silent clean control")
        else:
            errors.append(
                abs(
                    float(20 * np.log10(rms(voice[active]) / rms(bed[active])))
                    - a["snr"]
                )
            )
        cursor += 2 * n
    if (
        cursor != len(pcm)
        or not errors
        or not np.isfinite(errors).all()
        or max(errors) > 0.001
    ):
        raise ValueError("SNR or length mismatch")
    with (root / "audio.f32").open("rb") as f:
        sha = hashlib.file_digest(f, "sha256").hexdigest()
    result = {
        "cases": len(label),
        "frames": cursor // FRAME,
        "maxErrorDb": max(errors),
        "sha256": sha,
    }
    (root / "audit.json").write_text(json.dumps(result))
    print(json.dumps(result))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("--voices", type=Path, default=Path("voices"))
    parser.add_argument("--seed", type=int, default=28663)
    args = parser.parse_args()
    generate(**vars(args))
    audit(args.root)
