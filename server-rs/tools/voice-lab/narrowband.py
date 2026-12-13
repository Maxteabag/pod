"""An 8 kHz round trip and a weakly nonlinear companding stressor. No hardware claims."""

import json
from pathlib import Path

import numpy as np
from fixtures import FRAME, RATE, Synth, band, noise, rms, unit
from scipy import signal

PHRASES = [
    [("en", "Give me directions to the station.")],
    [("nb", "Hvor langt er det igjen til Bergen?")],
    [("nb", "Send svaret"), ("en", "when the tests finish.")],
    [("nb", "Vent!")],
    [("en-us", "Read that again.")],
    [("en", "Release notes"), ("nb", "på norsk, takk.")],
]


def path(x, low, high):
    return signal.resample_poly(band(x, low, high), 1, 2)


def receiver(x, c):
    if c:
        x = np.sign(x) * np.log1p(255 * abs(x)) / np.log(256)
        x = np.round(x * 127) / 127
        x = np.sign(x) * np.expm1(abs(x) * np.log(256)) / 255
    return signal.resample_poly(x, 2, 1)


def main():
    out = Path("hfp")
    out.mkdir()
    synth = Synth()
    with (
        (out / "cases.jsonl").open("x") as log,
        (out / "audio.f32").open("xb") as stream,
    ):
        for seed in (922, 953):
            for idx, parts in enumerate(PHRASES):
                rng = np.random.default_rng([seed, idx])
                speed, pitch = int(rng.integers(135, 199)), int(rng.integers(32, 70))
                a = [synth.speak(v, t, speed, pitch) for v, t in parts]
                x = np.concatenate(
                    [a[0]] + [np.r_[np.zeros(int(RATE * 0.12)), w] for w in a[1:]]
                )
                speech = unit(x)
                start = int(rng.uniform(0.75, 1.5) * RATE)
                end = start + len(x)
                n = ((end + RATE * 2 + FRAME - 1) // FRAME) * FRAME
                low = rng.uniform(190, 320)
                high = rng.uniform(3110, 3540)
                speech = path(np.pad(speech, (start, n - end)), low, high)
                for kind in ["cabin", "wind", "road", "rain", "click"]:
                    ground = path(noise(kind, n, rng, synth), low, high)
                    part = slice(start // 2, end // 2)
                    for snr in (20, 10, 0):
                        y = (
                            ground
                            * (rms(speech[part]) / rms(ground[part]))
                            * 10 ** (-snr / 20)
                        )
                        gain = min(
                            10 ** (rng.uniform(-38, -19) / 20),
                            0.7 / max(abs(y).max(), abs(speech + y).max()),
                        )
                        for compand in (False, True):
                            for pos in (True, False):
                                meta = {
                                    "seed": seed,
                                    "phrase": idx,
                                    "language": "mix"
                                    if len(parts) > 1
                                    else parts[0][0][:2],
                                    "noise": kind,
                                    "snr": snr,
                                    "speech": pos,
                                    "start": start,
                                    "end": end,
                                    "samples": n,
                                    "offset": stream.tell(),
                                    "gain": float(gain),
                                    "low": float(low),
                                    "high": float(high),
                                    "compand": compand,
                                }
                                data = receiver(
                                    (speech + y if pos else y) * gain, compand
                                )
                                assert len(data) == n and np.isfinite(data).all()
                                np.column_stack([data, np.zeros_like(data)]).astype(
                                    "<f4"
                                ).tofile(stream)
                                print(json.dumps(meta), file=log)


if __name__ == "__main__":
    main()
