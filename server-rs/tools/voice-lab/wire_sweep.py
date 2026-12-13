"""Replay a 24 kHz microphone without a 16 kHz limit before mixing.

Use the nine pinned CC0 MP3 files in the lab sources directory.
All outputs are local. Scoring uses the ordinary wideband profile.
"""

import argparse
import hashlib
import json
import subprocess
from contextlib import nullcontext
from pathlib import Path

import numpy as np
from scipy.signal import butter, resample_poly, sosfilt
from fixtures import SWEEP, Synth, rms, trim, unit
from recordings import SOURCES, acquire, check
from transport import digest, require, returned

WIRE_RATE = 24000
SEED = 1937741
REQUESTS = [
    ("nb", [("nb", "Senk farten litt.")]),
    ("nb", [("nb", "Si fra hvis trafikken stanser.")]),
    ("nb", [("nb", "Sjekk første avkjøring til venstre.")]),
    ("nb", [("nb", "Forsiktig, det er glatt på veien.")]),
    ("en", [("en-us", "Switch seats.")]),
    ("en", [("en-us", "Show the shortest route first.")]),
    ("en", [("en-us", "Find a safe place to stop.")]),
    ("en", [("en-us", "Finish the sentence, then pause.")]),
    ("mix", [("nb", "Sjekk"), ("en-us", "flight status"), ("nb", "nå.")]),
    ("mix", [("en-us", "Show me"), ("nb", "første melding fra Fredrik.")]),
    ("mix", [("nb", "Stopp ved"), ("en-us", "the next station.")]),
    ("mix", [("en-us", "Finish this"), ("nb", "før vi svinger av til høyre.")]),
]

BEDS = (
    "cooling",
    "secondwindow",
    "windscreen",
    "highwind",
    "wipers",
    "indicator",
    "raincity",
    "airflow",
    "wetroad",
)


def carrier(root, name, ref, fetch):
    p = root / (name + ".mp3")
    require(ref.get("license") == "CC0", "expected a public-domain recording")
    acquire(p, ref["source"], ref["sha256"], offline=not fetch)
    data = subprocess.check_output(
        [
            "ffmpeg",
            "-nostdin",
            "-v",
            "error",
            "-threads",
            "1",
            "-i",
            str(p),
            "-t",
            "45",
            "-ac",
            "1",
            "-ar",
            str(WIRE_RATE),
            "-f",
            "f32le",
            "pipe:1",
        ]
    )
    x = np.frombuffer(data, dtype="<f4").astype(float)
    require(
        len(x) >= 20 * WIRE_RATE and np.isfinite(x).all() and rms(x) > 0,
        "short or empty recording",
    )
    return x


def voice(synth, parts, speed, pitch):
    main = []
    for language, text in parts:
        samples = synth.native_pcm(language, text, speed, pitch)
        if main:
            main.append(np.zeros(2400))
        main.append(trim(resample_poly(samples, WIRE_RATE, synth.rate)))
    utterance = unit(np.concatenate(main))
    # Both edges must land on the 24 and 16 kHz sample grids.
    return np.pad(utterance, (0, (-len(utterance)) % 3))


def gust(n, rng):
    t = np.arange(n) / WIRE_RATE

    def filtered(a, b):
        return unit(
            sosfilt(
                butter(3, [a, b], btype="bandpass", fs=WIRE_RATE, output="sos"),
                rng.normal(size=n),
            )
        )

    high = filtered(280, 10600)
    bass = filtered(40, 250)
    energy = np.zeros(n)
    for _ in range(4):
        center = rng.uniform(0, t[-1])
        energy += np.exp(-np.square((t - center) / rng.uniform(0.075, 0.37)))
    return (0.14 + energy) * (0.74 * bass + 0.52 * high) + 0.04 * rng.normal(size=n)


def cases(raw, synth):
    rng = np.random.default_rng(SEED)
    for source, (lang, parts) in enumerate(REQUESTS):
        for tone, (speed, pitch) in enumerate([(150, 39), (202, 67)]):
            mic = voice(synth, parts, speed, pitch)
            start = int(rng.integers(5200, 12000)) * 3
            end = start + len(mic)
            n = ((end + 2 * WIRE_RATE + 959) // 960) * 960
            positive = np.zeros(n)
            positive[start:end] = mic
            for scene in ["clean", "gust", *BEDS]:
                cut = None
                if scene == "clean":
                    base = np.zeros(n)
                elif scene == "gust":
                    base = gust(n, rng)
                else:
                    cut = int(rng.integers(len(raw[scene]) - n))
                    base = raw[scene][cut : cut + n]
                if scene != "clean":
                    level = rms(base[start:end])
                    require(level > 1e-7, "empty noise interval")
                    base = base / level
                for snr in (None,) if scene == "clean" else SWEEP:
                    negative = base if snr is None else base * 10 ** (-snr / 20)
                    mix = negative + positive
                    factor = min(
                        0.064, 0.84 / max(np.abs(negative).max(), np.abs(mix).max())
                    )
                    pcm = [
                        np.rint(x * (factor * 32767)).astype("<i2")
                        for x in (mix, negative)
                    ]
                    require(
                        np.array_equal(pcm[0][:start], pcm[1][:start])
                        and np.array_equal(pcm[0][end:], pcm[1][end:]),
                        "control does not match the speech mix",
                    )
                    converted = [returned(x, False) for x in pcm]
                    left, right = start * 2 // 3, end * 2 // 3
                    yield (
                        dict(
                            seed=SEED,
                            phrase=2 * source + tone,
                            noise=scene,
                            start=left,
                            end=right,
                            samples=n * 2 // 3,
                            language=lang,
                            snr=snr,
                            gain=factor,
                            bedStart=cut,
                            wireSnr=measured(pcm, start, end),
                            detectorSnr=measured(converted, left, right),
                        ),
                        pcm,
                        converted,
                    )


def measured(pair, start, end):
    mix, control = [x[start:end].astype(float) for x in pair]
    if not control.any():
        return None
    return float(20 * np.log10(rms(mix - control) / rms(control)))


def generate(root, out, keep_wire, fetch=False):
    require(not out.exists(), "choose a new output directory")
    if fetch:
        root.mkdir(parents=True, exist_ok=True)
    refs = {**SOURCES["ambient"], **SOURCES["transferAmbient"]}
    raw = {k: carrier(root, k, refs[k], fetch) for k in BEDS}
    synth = Synth()
    require(synth.rate == 22050, "unexpected speech synthesis rate")
    out.mkdir()
    wire_hash = hashlib.sha256()
    input_hash = hashlib.sha256()
    errors = []
    count = 0
    with (
        (out / "cases.jsonl").open("x") as cases_file,
        (out / "audio.f32").open("xb") as audio,
        (out / "wire.pcm").open("xb") if keep_wire else nullcontext() as wire,
    ):
        for meta, encoded, converted in cases(raw, synth):
            if meta["snr"] is not None:
                errors.append(abs(meta["wireSnr"] - meta["snr"]))
            for i, (pcm, signal) in enumerate(zip(encoded, converted, strict=True)):
                require(
                    len(signal) == meta["samples"] and np.isfinite(signal).all(),
                    "invalid reduction",
                )
                info = dict(
                    meta,
                    speech=i == 0,
                    offset=audio.tell(),
                    wireOffset=audio.tell() // 8 * 3,
                )
                print(
                    json.dumps(info, allow_nan=False, separators=(",", ":")),
                    file=cases_file,
                )
                wire_hash.update(pcm)
                if wire is not None:
                    wire.write(pcm.tobytes())
                packed = np.column_stack([signal, np.zeros_like(signal)]).astype("<f4")
                input_hash.update(packed)
                audio.write(packed.tobytes())
                count += 1
    require(
        count == 2448 and len(errors) == 1200 and max(errors) < 0.01,
        "unverified level sweep",
    )
    audit = dict(
        seed=SEED,
        records=count,
        wireRate=WIRE_RATE,
        synthesisRate=synth.rate,
        maximumWireErrorDb=max(errors),
        casesSha=digest(out / "cases.jsonl"),
        savedWire=keep_wire,
        wireSha=wire_hash.hexdigest(),
        sha256=input_hash.hexdigest(),
        decoded={
            name: hashlib.sha256(samples.astype("<f8")).hexdigest()
            for name, samples in raw.items()
        },
    )
    (out / "audit.json").write_text(json.dumps(audit, indent=2, allow_nan=False))
    print(json.dumps(audit))


def verify_reference(out):
    """Check the scoring labels separately from the two audio streams."""
    ref = json.loads(Path(__file__).with_suffix(".json").read_text())
    audit = json.loads((out / "audit.json").read_text())
    # A shifted start or end can change a miss without changing the samples.
    check(out / "cases.jsonl", ref["casesSha"])
    check(out / "audio.f32", ref["sha256"])
    for key in (
        "seed",
        "records",
        "wireRate",
        "synthesisRate",
        "casesSha",
        "sha256",
        "wireSha",
        "decoded",
    ):
        require(audit[key] == ref[key], f"{key} does not match the reference")
    require(0 <= audit["maximumWireErrorDb"] < 0.01, "invalid calibration")
    saved = out / "wire.pcm"
    if audit["savedWire"] or saved.exists():
        check(saved, ref["wireSha"])
    print(f"Verified {audit['records']} labels and detector input")
    print(
        "Rechecked saved wire" if saved.exists() else "Wire digest from generation only"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    cmd = parser.add_subparsers(dest="command", required=True)
    create = cmd.add_parser("generate")
    create.add_argument("sources", type=Path)
    create.add_argument("output", type=Path)
    create.add_argument(
        "--keep-wire",
        action="store_true",
        help="Also write the paired 24 kHz PCM16 wire",
    )
    create.add_argument(
        "--fetch",
        action="store_true",
        help="Download only missing, checksum-pinned CC0 MP3 files",
    )
    verify = cmd.add_parser("verify")
    verify.add_argument("output", type=Path)
    opts = parser.parse_args()
    if opts.command == "verify":
        verify_reference(opts.output)
    else:
        generate(opts.sources, opts.output, opts.keep_wire, opts.fetch)
