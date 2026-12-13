"""Combine independent recorded requests with actual ambient and competing speech."""

import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
from audit import verify
from fixtures import noise, rms
from human import speech
from recorded import put, read_audio


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def other_voice(bank, length, rng):
    # Vary the opening position. Join two unrelated segments with a
    # 160 ms pause and taper both edges before repeating the programme.
    picks = rng.choice(len(bank), 2, replace=False)
    parts = []
    for pick in picks:
        x = bank[int(pick)].copy()
        fade = np.linspace(0, 1, 160)
        x[:160] *= fade
        x[-160:] *= fade[::-1]
        parts.extend([x / rms(x), np.zeros(2560)])
    playlist = np.concatenate(parts)
    start = int(rng.integers(len(playlist)))
    return (
        np.take(playlist, start + np.arange(length), mode="wrap"),
        start,
        picks.tolist(),
    )


def generate(out, manifest, interference, ambient, seed):
    pool = {"en": [], "nb": []}
    old = set()
    for item, r, x in speech(interference, seed):
        old.add(item["prompt"])
        pool[r["language"]].append(x[r["start"] : r["end"]])
    if len(old) != 48 or any(len(v) != 24 for v in pool.values()):
        raise ValueError("unexpected competing voice pool")
    names = ("cooling", "wipers", "underpass")
    beds = {k: read_audio(ambient / f"{k}.wav") for k in names}
    sources = []
    out.mkdir()
    with (
        (out / "audio.f32").open("xb") as pcm,
        (out / "cases.jsonl").open("x") as labels,
    ):
        for info, r, voice in speech(manifest, seed):
            if info["prompt"] in old:
                raise ValueError("foreground and background share a prompt")
            sources.append(info)
            n = len(voice)
            active = slice(r["start"], r["end"])
            for j, scene in enumerate(("clean", "wind", *names, "radio")):
                rng = np.random.default_rng([seed, r["phrase"], 88, j])
                chosen = []
                pos = 0
                if scene == "clean":
                    ref = np.zeros(n)
                elif scene == "wind":
                    ref = noise(scene, n, rng, None)
                elif scene == "radio":
                    other = "nb" if r["language"] == "en" else "en"
                    ref, pos, chosen = other_voice(pool[other], n, rng)
                else:
                    track = beds[scene]
                    pos = int(rng.integers(0, len(track) - n + 1))
                    ref = track[pos : pos + n]
                if scene != "clean":
                    if rms(ref[active]) <= 1e-12:
                        raise ValueError("silent interference")
                    ref = ref * rms(voice[active]) / rms(ref[active])
                for db in [None] if scene == "clean" else [20, 10, 0]:
                    hit = ref * 10 ** (-(db or 0) / 20)
                    adjust = min(
                        1.0, 0.92 / max(np.abs(voice + hit).max(), np.abs(hit).max())
                    )
                    for present, signal in [(True, voice + hit), (False, hit)]:
                        label = {
                            **r,
                            "noise": scene,
                            "speech": present,
                            "snr": db,
                            "backgroundStart": pos,
                            "otherRows": chosen,
                            "gain": float(r["gain"] * adjust),
                        }
                        put(pcm, labels, label, signal * adjust)
    verify(out, False)
    audit = json.loads((out / "audit.json").read_text())
    if (
        len(sources) != 48
        or len({x["prompt"] for x in sources}) != 48
        or audit["cases"] != 1536
    ):
        raise ValueError("unexpected transfer group")
    (out / "sources.json").write_text(
        json.dumps(
            {
                "sources": sources,
                "seed": seed,
                "audit": audit,
                "manifest": sha(manifest),
                "interference": sha(interference),
                "beds": {name: sha(ambient / f"{name}.wav") for name in names},
            },
            indent=1,
        )
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "manifest", "interference", "ambient"):
        p.add_argument(name, type=Path)
    p.add_argument("--seed", type=int, default=1270261)
    generate(**vars(p.parse_args()))
