"""Match recorded English and Norwegian speech to new synthetic wind and rain."""

import argparse
import json
from pathlib import Path

import numpy as np
from audit import verify
from fixtures import SWEEP, noise, rms
from human import speech
from recorded import put


def generate(folder, manifest, seed):
    folder.mkdir()
    sources = []
    with (
        (folder / "audio.f32").open("xb") as out,
        (folder / "cases.jsonl").open("x") as labels,
    ):
        for info, row, voice in speech(manifest, seed):
            sources.append(info)
            active = slice(row["start"], row["end"])
            for index, scene in enumerate(("wind", "rain", "cabin")):
                rng = np.random.default_rng([seed, row["phrase"], 41, index])
                bed = noise(scene, len(voice), rng, None)
                reference = bed * rms(voice[active]) / rms(bed[active])
                for snr in SWEEP if scene == "wind" else (10, 0):
                    interference = reference * 10 ** (-snr / 20)
                    combined = voice + interference
                    gain = min(
                        1.0, 0.92 / max(abs(combined).max(), abs(interference).max())
                    )
                    for present, samples in [(True, combined), (False, interference)]:
                        item = {
                            **row,
                            "speech": present,
                            "noise": scene,
                            "snr": snr,
                            "gain": float(row["gain"] * gain),
                        }
                        put(out, labels, item, samples * gain)
    verify(folder, False)
    audit = json.loads((folder / "audit.json").read_text())
    if audit["cases"] != len(sources) * 18 or len(
        {s["prompt"] for s in sources}
    ) != len(sources):
        raise ValueError("expected nine pairs per distinct prompt")
    (folder / "sources.json").write_text(
        json.dumps({"seed": seed, "sources": sources, "audit": audit}, indent=2)
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("folder", type=Path)
    p.add_argument("manifest", type=Path)
    p.add_argument("--seed", type=int, default=661307)
    generate(**vars(p.parse_args()))
