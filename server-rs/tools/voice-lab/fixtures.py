"""Deterministic mono speech with isolated interference stems and sample labels."""

import ctypes as c
import json
from functools import lru_cache
from pathlib import Path

import numpy as np
from scipy import signal
from scipy.io import wavfile

RATE = 16000
FRAME = 320
PHRASES = [
    ("nb", [("nb", "Kan du lese den siste meldingen en gang til?")]),
    ("en", [("en-us", "Please read the next message out loud.")]),
    ("mix", [("nb", "Kan du sjekke"), ("en-us", "the build status"), ("nb", "igjen?")]),
    ("nb", [("nb", "Vent litt, jeg er ikke ferdig ennå.")]),
    ("en", [("en", "Stop.")]),
    ("mix", [("en", "Open the file"), ("nb", "og les den for meg.")]),
    ("nb", [("nb", "Stopp!")]),
    ("en", [("en-us", "Is it still raining outside the station?")]),
    ("mix", [("nb", "Ja"), ("en", "that's the right one.")]),
]
NOISES = ("road", "wind", "click", "rain", "radio", "cabin", "echo")
SWEEP = (20, 15, 10, 5, 0)


class Synth:
    def __init__(self):
        self.speak = lru_cache(None)(self._speak)
        import espeakng_loader

        self.engine = espeakng_loader.load_library()
        self.rate = self.engine.espeak_Initialize(
            2, 0, str(Path(espeakng_loader.get_data_path()).parent).encode(), 0
        )
        if self.rate < 1:
            raise RuntimeError("speech synthesis initialization failed")
        callback = c.CFUNCTYPE(c.c_int, c.POINTER(c.c_short), c.c_int, c.c_void_p)
        self.capture = callback(self.collect)
        self.engine.espeak_SetSynthCallback(self.capture)

    def collect(self, data, n, _):
        if data and n:
            self.parts.append(np.ctypeslib.as_array(data, shape=(n,)).copy())
        return 0

    def native_pcm(self, voice, text, speed, pitch):
        if self.engine.espeak_SetVoiceByName(voice.encode()):
            raise ValueError(voice)
        self.engine.espeak_SetParameter(1, speed, 0)
        self.engine.espeak_SetParameter(3, pitch, 0)
        self.parts = []
        raw = text.encode()
        if self.engine.espeak_Synth(raw, len(raw) + 1, 0, 1, 0, 1, None, None):
            raise RuntimeError(text)
        return np.concatenate(self.parts).astype(float)

    def _speak(self, voice, text, speed, pitch):
        source = self.native_pcm(voice, text, speed, pitch)
        audio = signal.resample_poly(source, RATE, self.rate)
        return trim(audio)


def trim(audio):
    active = np.flatnonzero(np.abs(audio) > np.max(np.abs(audio)) * 0.012)
    return unit(audio[active[0] : active[-1] + 1])


def rms(x):
    return np.sqrt(np.mean(x * x))


def unit(x):
    return x / max(rms(x), 1e-12)


def band(x, low, high):
    return signal.sosfilt(
        signal.butter(4, [low, high], btype="bandpass", fs=RATE, output="sos"), x
    )


def loop(x, n, rng):
    return np.take(x, np.arange(n) + rng.integers(len(x)), mode="wrap")


def noise(kind, n, rng, synth):
    t = np.arange(n) / RATE
    white = lambda: rng.normal(size=n)

    def road():
        f = rng.uniform(46, 66)
        motor = np.sin(2 * np.pi * f * t + 3 * np.sin(3 * t))
        return unit(
            (unit(band(white(), 40, 250)) + 0.5 * motor) * (1 + 0.18 * np.sin(4 * t))
            + 0.055 * unit(band(white(), 250, 2200))
        )

    def wind():
        turbulence = unit(band(white(), 30, 360)) + 0.42 * white()
        env = 0.05 + np.zeros(n)
        for center in rng.uniform(0.1, t[-1], int(t[-1] * 2)):
            env += rng.uniform(0.2, 1) * np.exp(
                -(((t - center) / rng.uniform(0.02, 0.31)) ** 2)
            )
        return unit(turbulence * env)

    def clicks():
        x = np.zeros(n)
        for start in np.arange(rng.uniform(0, 0.3), t[-1], rng.uniform(0.35, 0.52)):
            age = t[t >= start] - start
            x[t >= start] += np.sin(age * rng.uniform(4100, 9900)) * np.exp(-age * 240)
        return unit(x)

    def rain():
        impacts = (rng.random(n) < 0.009) * rng.normal(size=n)
        return unit(band(white(), 500, 6800) + 5 * band(impacts, 1300, 5200))

    def radio():
        a = synth.speak(
            "en", "The weather on the coast will improve this afternoon.", 192, 38
        )
        b = synth.speak(
            "nb", "Det blir kø på veien inn til byen i ettermiddag.", 168, 56
        )
        return unit(band(loop(a, n, rng) + 0.6 * loop(b, n, rng), 300, 3300))

    if kind == "cabin":
        return unit(road() + 0.6 * wind() + 0.09 * clicks() + 0.24 * rain())
    if kind == "echo":
        ref = synth.speak(
            "en-us", "I have checked your messages. There are no new updates.", 158, 44
        )
        # Delayed and reflected far end. The isolated reference remains pre-room.
        far = loop(ref, n, rng)
        delay = int(rng.uniform(0.035, 0.16) * RATE)

        def delayed(extra):
            return np.pad(far, (delay + extra, 0))[:n]

        room = band(delayed(0) + 0.32 * delayed(113) + 0.2 * delayed(226), 220, 4100)
        if np.any(room[:delay]):
            raise ValueError("echo before physical arrival")
        return unit(room), far
    return {"road": road, "wind": wind, "click": clicks, "rain": rain, "radio": radio}[
        kind
    ]()


def cases(seed, synth, group):
    """Each matched negative has the same gain, interference and length as its positive."""
    for idx in group:
        language, parts = PHRASES[idx]
        rng = np.random.default_rng([seed, idx])
        speed, pitch = int(rng.integers(143, 194)), int(rng.integers(32, 68))
        gap = np.zeros(int(rng.uniform(0.05, 0.21) * RATE))
        words = [synth.speak(v, s, speed, pitch) for v, s in parts]
        speech = unit(np.concatenate([words[0]] + [np.r_[gap, w] for w in words[1:]]))
        start = int(rng.uniform(0.65, 1.35) * RATE)
        end = start + len(speech)
        n = ((end + 2 * RATE + FRAME - 1) // FRAME) * FRAME
        clean = np.pad(speech, (start, n - end))
        level = 10 ** (rng.uniform(-35, -22) / 20)
        for k, kind in enumerate(("clean",) + NOISES):
            rng = np.random.default_rng([seed, idx, k])
            ref = np.zeros(n)
            background = np.zeros(n) if not k else noise(kind, n, rng, synth)
            if kind == "echo":
                background, ref = background
            for snr in SWEEP if k else [None]:
                interference = (
                    background
                    if not k
                    else background * 10 ** (-snr / 20) / rms(background[start:end])
                )
                mixture = clean + interference
                gain = min(
                    level, 0.97 / max(abs(mixture).max(), abs(interference).max())
                )
                for speech_present in (True, False):
                    data = mixture if speech_present else interference
                    meta = {
                        "seed": seed,
                        "phrase": idx,
                        "language": language,
                        "noise": kind,
                        "snr": snr,
                        "speech": speech_present,
                        "start": start,
                        "end": end,
                        "samples": n,
                        "gain": float(gain),
                    }
                    yield meta, np.column_stack((gain * data, ref * 0.05)).astype("<f4")


def write(out, seeds, group, synth=None):
    out.mkdir(exist_ok=True, parents=True)
    synth = synth or Synth()
    with (out / "cases.jsonl").open("w") as f, (out / "audio.f32").open("wb") as raw:
        for seed in seeds:
            for meta, data in cases(seed, synth, group):
                meta["offset"] = raw.tell()
                data.tofile(raw)
                print(json.dumps(meta), file=f)
                if (
                    seed == seeds[0]
                    and meta["phrase"] == group[0]
                    and meta["snr"] in (None, 0, 10)
                    and meta["speech"]
                ):
                    wavfile.write(
                        out / f"{meta['noise']}-{meta['snr']}.wav",
                        RATE,
                        (data[:, 0] * 32767).astype("<i2"),
                    )


if __name__ == "__main__":
    import argparse

    p = argparse.ArgumentParser()
    p.add_argument("out", type=Path)
    p.add_argument("--seeds", type=int, nargs="+", default=[17])
    p.add_argument("--phrases", type=int, nargs="+", default=[0, 1, 2])
    args = p.parse_args()
    write(args.out, args.seeds, args.phrases)
