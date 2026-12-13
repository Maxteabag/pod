"""Independent voices, engine loads and moving noise sources for validation."""

import argparse
import json
from pathlib import Path

import numpy as np
from fixtures import FRAME, RATE, band, noise, rms, unit
from natural import Natural

PROMPTS = [
    ("nb", [("nb", "Stopp her.")]),
    ("en", [("en", "Hold on.")]),
    ("mix", [("nb", "Det stemmer,"), ("en", "please go ahead.")]),
    ("nb", [("nb", "Kan du lese den siste setningen en gang til?")]),
    ("en", [("en", "Take the next exit and find a place to park.")]),
    ("mix", [("en", "Please call me back"), ("nb", "etter middagen.")]),
    ("nb", [("nb", "Nei.")]),
    ("en", [("en", "Wait for me.")]),
    ("mix", [("nb", "Legg til"), ("en", "a new reminder.")]),
]
SCENES = ("gear", "vent", "passing", "compressor", "horns")


CHECK_PROMPTS = [
    ("en", [("en", "Pause there.")]),
    ("nb", [("nb", "Vent litt.")]),
    ("mix", [("nb", "Nei, dropp det."), ("en", "Send a draft instead.")]),
    ("nb", [("nb", "Hva var det siste ordet du sa?")]),
    ("en", [("en", "Read the first paragraph again, slowly.")]),
    ("mix", [("en", "Find the office"), ("nb", "ved siden av rådhuset.")]),
]

CHECK_SCENES = ("downshift", "heater", "idle-stop", "converter", "blower", "turn")


def scene(name, rng, n):
    t = np.arange(n) / RATE
    road = noise("road", n, rng, None)
    center = rng.uniform(0.6, 1.5)
    air = unit(band(rng.normal(size=n), 300, 4500))

    def stack(hz, count, decay):
        phase = np.cumsum(hz) * 2 * np.pi / RATE
        return unit(
            sum(
                np.sin(k * phase + rng.uniform(0, 2 * np.pi)) / k**decay
                for k in range(1, count + 1)
            )
        )

    def ramp(time, width):
        return (1 + np.tanh((t - time) / width)) / 2

    if name == "downshift":
        rpm = rng.uniform(60, 98) + 74 * ramp(center, 0.12)
        hz = rpm - 47 * ramp(center + 0.6, 0.44)
        source = stack(hz, 9, 0.27) + 0.23 * air
    elif name == "heater":
        hz = rng.uniform(115, 194) * (1 + 0.008 * np.sin(2 * np.pi * t))
        source = stack(hz, 6, 0.15) + 0.4 * stack(2.1 * hz, 3, 0.1)
        source += 0.12 * air
    elif name == "idle-stop":
        hz = rng.uniform(69, 132) + rng.uniform(2, 7) * np.sin(10 * t)
        idle = 1 - ramp(center, 0.11) + ramp(center + 1.5, 0.07)
        source = stack(hz, 6, 0.43) * idle
    elif name == "converter":
        hz = rng.uniform(410, 870) * (1 - 0.24 * ramp(center, 0.67))
        source = 0.34 * stack(hz, 2, 0.9) + stack(hz / 6, 7, 0.31)
    elif name == "blower":
        hz = rng.uniform(162, 231) + 16 * np.sin(t * 3)
        source = stack(hz, 4, 0.4)
        source += noise("wind", n, rng, None) * ramp(center, 0.025)
    elif name == "turn":
        hz = rng.uniform(42, 91) * (1 + 0.65 * ramp(center, 0.29))
        source = stack(hz, 7, 0.25)
        source += 0.22 * noise("click", n, rng, None)
        source += 0.18 * noise("rain", n, rng, None)
    elif name == "gear":
        # The engine rises, changes gear, then rises again.
        hz = rng.uniform(42, 72) + 75 * ramp(center - 0.35, 0.4)
        hz += -40 * ramp(center, 0.05) + 45 * ramp(center + 0.5, 0.45)
        source = stack(hz, 9, rng.uniform(0.05, 0.6)) * (
            1 - 0.5 * np.exp(-(((t - center) / 0.12) ** 2))
        )
    elif name == "vent":
        # Blade pitch ramps when the fan speed changes. Turbulence follows.
        hz = rng.uniform(145, 265) * (1 + 0.24 * ramp(center, 0.25))
        source = stack(hz, 5, rng.uniform(0.1, 0.45))
        source += air * (0.15 + 0.25 * ramp(center, 0.4))
    elif name == "passing":
        # Change the relative pitch and loudness of an approaching vehicle.
        x = (t - center) / rng.uniform(0.35, 0.85)
        hz = rng.uniform(85, 155) * (1 - 0.09 * np.tanh(x))
        source = (stack(hz, 8, 0.25) + 0.3 * air) / np.sqrt(1 + x * x)
    elif name == "compressor":
        hz = rng.uniform(71, 98) * (1 + 0.01 * np.sin(18 * t))
        source = stack(hz, 6, 0.15) + 0.6 * stack(1.27 * hz, 7, 0.2)
        source *= 0.55 + 0.45 * ramp(center, 0.02)
    elif name == "horns":
        pitch = rng.uniform(325, 470)
        source = np.zeros(n)
        for begin in [center, center + rng.uniform(0.35, 0.7)]:
            envelope = ramp(begin, 0.007) - ramp(begin + rng.uniform(0.1, 0.25), 0.015)
            source += envelope * (
                np.sin(2 * np.pi * t * pitch)
                + 0.6 * np.sin(2 * np.pi * t * 1.2 * pitch)
            )
    else:
        raise ValueError(name)
    return road + rng.uniform(0.7, 2.2) * source


def generate(root, voices, seeds, check=False):
    prompts, scenes = (CHECK_PROMPTS, CHECK_SCENES) if check else (PROMPTS, SCENES)
    levels = (20, 15, 10, 5, 0) if check else (20, 10, 0)
    root.mkdir()
    synth = Natural(voices)
    with (
        (root / "audio.f32").open("xb") as pcm,
        (root / "cases.jsonl").open("x") as manifest,
    ):
        for seed in seeds:
            for idx, (language, parts) in enumerate(prompts):
                rng = np.random.default_rng([seed, idx])
                speed = int(rng.integers(135, 195))
                chunks = [synth.speak(voice, text, speed, 50) for voice, text in parts]
                gap = int(rng.integers(1200, 3600))
                clean = unit(
                    np.concatenate(
                        [chunks[0], *[np.r_[np.zeros(gap), c] for c in chunks[1:]]]
                    )
                )
                start = int(RATE * rng.uniform(0.85, 1.7))
                end = start + len(clean)
                n = (end + 2 * RATE + FRAME - 1) // FRAME * FRAME
                speech = np.pad(clean, (start, n - end))
                level = 10 ** (rng.uniform(-36, -18) / 20)
                for k, name in enumerate(scenes):
                    raw = scene(name, np.random.default_rng([seed, idx, k + 11]), n)
                    for snr in levels:
                        bg = raw * 10 ** (-snr / 20) / rms(raw[start:end])
                        peak = max(abs(speech + bg).max(), abs(bg).max())
                        gain = min(level, 0.94 / peak)
                        for positive in (True, False):
                            row = {
                                "seed": seed,
                                "phrase": idx,
                                "language": language,
                                "noise": name,
                                "start": start,
                                "end": end,
                                "speech": positive,
                                "snr": snr,
                                "gain": float(gain),
                                "samples": n,
                                "offset": pcm.tell(),
                            }
                            print(json.dumps(row), file=manifest)
                            mic = gain * (speech + bg if positive else bg)
                            np.column_stack((mic, np.zeros(n))).astype("<f4").tofile(
                                pcm
                            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("--voices", type=Path, default=Path("voices"))
    parser.add_argument("--seeds", nargs="+", type=int)
    parser.add_argument(
        "--check", action="store_true", help="six additional motor and fan scenes"
    )
    args = parser.parse_args()
    seeds = args.seeds or ([82629, 73037] if args.check else [8273, 9421])
    generate(args.root, args.voices, seeds, args.check)
