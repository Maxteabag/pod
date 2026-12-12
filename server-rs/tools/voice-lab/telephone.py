"""Hold out low vowels, moving harmonics and double-tone horns on 8 kHz input."""

import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
from fixtures import FRAME, RATE, Synth, noise, rms, trim
from narrowband import path, receiver
from natural import Natural
from traffic import scene

PROMPTS = [
    [("nb", "Hvor er nærmeste tunnel?")],
    [("en", "Who is on the call?")],
    [("nb", "Oppdater lista"), ("en", "and send me a copy.")],
    [("nb", "Avbryt den siste kommandoen.")],
    [("en", "Move the appointment to Friday.")],
    [("en", "One more time"), ("nb", "litt saktere.")],
    [("nb", "Om ti minutter.")],
    [("en", "Are we there yet?")],
    [("nb", "Vi er fremme"), ("en", "please stop now.")],
]
SCENES = ("road", "wind", "passing", "horns", "overtone")


def interference(kind, n, rng):
    if kind in ("road", "wind"):
        return noise(kind, n, rng, None)
    if kind != "overtone":
        return scene(kind, rng, n)
    # Vary the interval, overtones, attack and pitch. Include two bursts
    # so the ordinary pause between them can itself become a trigger.
    t = np.arange(n) / RATE
    root = rng.uniform(295, 480)
    ratio = rng.uniform(1.12, 1.31)
    center = rng.uniform(0.82, 1.48)
    harmonics = rng.uniform(0.015, 0.22)
    signal = np.zeros(n)
    for onset in [center, center + rng.uniform(0.3, 0.65)]:
        width = rng.uniform(0.13, 0.27)
        gain = (np.tanh((t - onset) / 0.008) - np.tanh((t - onset - width) / 0.012)) / 2
        phase = 2 * np.pi * (root * t + rng.uniform(-1.5, 1.5) * (t - onset) ** 2)
        for weight, tone in [(1, phase), (0.6, ratio * phase)]:
            signal += gain * weight * (np.sin(tone) + harmonics * np.sin(2 * tone))
    return noise("road", n, rng, None) + rng.uniform(0.8, 2.5) * signal


def generate(root, voices, seeds):
    root.mkdir()
    engines = {"formant": Synth(), "neural": Natural(voices)}
    with (
        (root / "audio.f32").open("xb") as stream,
        (root / "cases.jsonl").open("x") as manifest,
    ):
        for seed in seeds:
            for style, synth in engines.items():
                for i, parts in enumerate(PROMPTS):
                    # Vary channel and clock independently for each voice.
                    rng = np.random.default_rng([seed, i, int(style == "neural")])
                    speed = int(rng.integers(135, 196))
                    pitch = int(rng.integers(32, 67))
                    audio = [synth.speak(v, text, speed, pitch) for v, text in parts]
                    if len(parts) == 2:
                        audio.insert(1, np.zeros(int(rng.uniform(0.06, 0.17) * RATE)))
                    low, high = rng.uniform(170, 320), rng.uniform(2980, 3540)
                    # Filter and trim before placement. The positive and control
                    # mixers then have exactly the same time line at 8 kHz.
                    clean = trim(
                        path(np.pad(np.concatenate(audio), (0, 1600)), low, high)
                    )
                    start = int(rng.uniform(0.92, 1.55) * RATE / 2)
                    end = start + len(clean)
                    n = (2 * end + 2 * RATE + FRAME - 1) // FRAME * FRAME
                    voice = np.pad(clean, (start, n // 2 - end))
                    base = 10 ** (rng.uniform(-36, -20) / 20)
                    for kind in SCENES:
                        env = path(interference(kind, n, rng), low, high)
                        compand = bool(rng.integers(0, 2))
                        for snr in (20, 10, 0):
                            bed = env * (10 ** (-snr / 20) / rms(env[start:end]))
                            gain = min(
                                base, 0.68 / max(abs(voice + bed).max(), abs(bed).max())
                            )
                            for speech in (True, False):
                                wave = receiver(
                                    (voice + bed if speech else bed) * gain, compand
                                )
                                if (
                                    len(wave) != n
                                    or not np.isfinite(wave).all()
                                    or abs(wave).max() >= 1
                                ):
                                    raise ValueError(
                                        "clipped or invalid narrowband speech"
                                    )
                                row = {
                                    "seed": seed,
                                    "phrase": i,
                                    "language": "mix"
                                    if len(parts) > 1
                                    else parts[0][0],
                                    "style": style,
                                    "noise": kind,
                                    "snr": snr,
                                    "speech": speech,
                                    "start": 2 * start,
                                    "end": 2 * end,
                                    "samples": n,
                                    "offset": stream.tell(),
                                    "gain": float(gain),
                                    "low": float(low),
                                    "high": float(high),
                                    "compand": compand,
                                }
                                print(json.dumps(row), file=manifest)
                                np.column_stack((wave, np.zeros(n))).astype(
                                    "<f4"
                                ).tofile(stream)


def audit(root):
    rows = [json.loads(x) for x in (root / "cases.jsonl").read_text().splitlines()]
    pcm = np.memmap(root / "audio.f32", mode="r", dtype="<f4").reshape(-1, 2)
    cursor = 0
    errors = []
    for a, b in zip(rows[::2], rows[1::2], strict=True):
        n = a["samples"]
        if (
            not a["speech"]
            or b["speech"]
            or not n
            or n % FRAME
            or dict(a, offset=b["offset"], speech=False) != b
            or a["offset"] != cursor * 8
            or b["offset"] != (cursor + n) * 8
        ):
            raise ValueError("mismatched or incomplete negative control")
        p = pcm[cursor : cursor + 2 * n]
        if (
            len(p) != 2 * n
            or not np.isfinite(p).all()
            or abs(p).max() >= 1
            or p[:, 1].any()
        ):
            raise ValueError("invalid channel pair")
        mix = p[:n, 0].astype(float)
        bed = p[n:, 0].astype(float)
        clean = mix - bed
        start, end = a["start"], a["end"]
        # Polyphase interpolation has ten input samples of support on each side.
        if (
            not 20 <= start < end <= n - 20
            or clean[: start - 20].any()
            or clean[end + 20 :].any()
            or not clean[start:end].any()
        ):
            raise ValueError("speech outside filtered labels")
        errors.append(
            float(20 * np.log10(rms(clean[start:end]) / rms(bed[start:end])) - a["snr"])
        )
        cursor += 2 * n
    if cursor != len(pcm) or not errors or not np.isfinite(errors).all():
        raise ValueError("invalid PCM length or measured SNR")
    with (root / "audio.f32").open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    report = {
        "cases": len(rows),
        "frames": cursor // FRAME,
        "sha256": digest,
        "snrErrorDb": np.percentile(errors, [0, 50, 100]).tolist(),
    }
    (root / "audit.json").write_text(json.dumps(report))
    print(report, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("--voices", type=Path, default=Path("voices"))
    parser.add_argument("--seeds", type=int, nargs="+", default=[14603, 14609])
    args = parser.parse_args()
    generate(**vars(args))
    audit(args.root)
