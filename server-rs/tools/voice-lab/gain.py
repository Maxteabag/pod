"""Measure acoustic decisions with known and feedback-controlled gain changes."""

import argparse
import hashlib
import json
import tempfile
from pathlib import Path

import numpy as np
from score import events, measure, replay, summary
from transport import SCENES, apple_wire, digest, read, require, returned

MODES = (
    "original",
    "minus30",
    "minus18",
    "minus6",
    "plus6",
    "rise1000",
    "fall1000",
    "rise1600",
    "fall1600",
    "shared",
    "independent",
)


def gain_db(signal, mode):
    """One gain per 20 ms packet. Only earlier samples can affect it."""
    x = signal.reshape(-1, 320)
    if mode in {"shared", "independent"}:
        # Smooth power in the logarithmic domain with faster attenuation
        # than recovery. Gain is applied one frame after observation.
        powers = np.mean(np.square(x, dtype=np.float64), axis=1)
        targets = np.clip(-24 - 10 * np.log10(np.maximum(powers, 1e-10)), -18, 15)
        db = np.zeros(len(x))
        for i in range(1, len(db)):
            step = targets[i - 1] - db[i - 1]
            db[i] = db[i - 1] + (0.50 if step < 0 else 0.05) * step
        return db
    if mode.startswith(("rise", "fall")):
        t = np.arange(len(x)) * 20
        change = np.clip((t - int(mode[4:])) / 120, 0, 1)
        return 18 * (change - 1) if mode.startswith("rise") else -18 * change
    value = {"original": 0, "minus30": -30, "minus18": -18, "minus6": -6, "plus6": 6}
    return np.full(len(x), value[mode], dtype=np.float64)


def transform(signal, gains):
    x = signal.reshape(-1, 320) * 10 ** (gains[:, None] / 20)
    clipped = int(np.count_nonzero(np.abs(x) > 1))
    return np.clip(x, -1, 1).astype("<f4").ravel(), clipped


def same_trial(row, reference):
    # A different start label can turn a valid edge into an apparent miss
    # even if the waveform digest and every decision are identical.
    require(
        row.get("sourceOffset", row["offset"]) == reference["sourceOffset"]
        and all(
            row[k] == reference[k]
            for k in (
                "seed",
                "phrase",
                "language",
                "noise",
                "snr",
                "speech",
                "samples",
                "start",
                "end",
            )
        ),
        "source or speech window mismatch",
    )


def compare(records, earlier):
    positive = []
    negative = []
    for now, prior in zip(records, earlier, strict=True):
        same_trial(now, prior)
        (positive if now["speech"] else negative).append((now, prior))
    require(len(positive) == len(negative), "unpaired clip")
    result = summary(records)
    result.update(
        intact=sum(x["intact"] for x, _ in positive),
        lost=sum(y["intact"] and not x["intact"] for x, y in positive),
        gained=sum(x["intact"] and not y["intact"] for x, y in positive),
        newMiss=sum(x["miss"] and not y["miss"] for x, y in positive),
        restored=sum(y["miss"] and not x["miss"] for x, y in positive),
        newFalse=sum(bool(x["triggers"]) and not y["triggers"] for x, y in negative),
        removed=sum(bool(y["triggers"]) and not x["triggers"] for x, y in negative),
        later=sum(
            not x["miss"] and not y["miss"] and x["onset"] > y["onset"]
            for x, y in positive
        ),
        clipped=sum(r["clipped"] for r in records),
        coincident=sum(
            not a["miss"] and [a["onset"] + a["start"] / 16, 1] in b["edges"]
            for (a, _), (b, _) in zip(positive, negative, strict=True)
        ),
    )
    return result


def evaluate(source, captures, rate, baseline, binary, output, modes):
    binary = binary.resolve(strict=True)
    original = json.loads(baseline.read_text())
    cases = [x for x in read(source / "cases.jsonl") if x["noise"] in SCENES]
    require(len(cases) == 624, "expected the six natural scenes")
    for row, prior in zip(cases, original["records"], strict=True):
        same_trial(row, prior)
    stamps = {
        "wireSha": digest(captures / f"{rate}.pcm"),
        "packetsSha": digest(captures / f"{rate}.jsonl"),
        "detectorSha": digest(binary),
    }
    for k, v in stamps.items():
        require(v == original["summary"][k], f"{k} changed")
    output.mkdir()
    for mode in modes:
        rows = []
        with tempfile.TemporaryDirectory(dir=output) as work:
            folder = Path(work)
            packets = apple_wire(captures, rate, cases)
            with (
                (folder / "audio.f32").open("xb") as audio,
                (folder / "cases.jsonl").open("x") as meta,
                (output / f"{mode}.db64").open("xb") as history,
            ):
                trajectory = None
                for row, (pcm, _) in zip(cases, packets, strict=True):
                    x = returned(pcm, False)
                    require(
                        x.size == row["samples"] and np.isfinite(x).all(),
                        "invalid input",
                    )
                    if row["speech"]:
                        require(trajectory is None, "expected control")
                        trajectory = gain_db(x, mode)
                    else:
                        require(
                            trajectory is not None and trajectory.size * 320 == len(x),
                            "unexpected control",
                        )
                        if mode == "independent":
                            trajectory = gain_db(x, mode)
                    y, clipped = transform(x, trajectory)
                    history.write(trajectory.astype("<f8").tobytes())
                    info = dict(
                        row,
                        sourceOffset=row["offset"],
                        offset=audio.tell(),
                        clipped=clipped,
                        gainDigest=hashlib.sha256(trajectory.astype("<f8")).hexdigest(),
                        minDb=float(trajectory.min()),
                        maxDb=float(trajectory.max()),
                    )
                    if not row["speech"]:
                        require(
                            all(
                                info[k] == rows[-1][k]
                                for k in (
                                    "start",
                                    "end",
                                    "noise",
                                    "seed",
                                    "snr",
                                    "phrase",
                                )
                            ),
                            "unpaired conditions",
                        )
                        require(
                            mode == "independent"
                            or info["gainDigest"] == rows[-1]["gainDigest"],
                            "unequal shared gain",
                        )
                        trajectory = None
                    rows.append(info)
                    print(json.dumps(info), file=meta)
                    np.column_stack((y, np.zeros_like(y))).astype("<f4").tofile(audio)
                require(trajectory is None, "unmatched last clip")
            clip_digest = digest(folder / "audio.f32")
            _, traces = replay(folder, binary)
        signature = hashlib.sha256()
        for r, block, prior in zip(rows, traces, original["records"], strict=True):
            sequence = [list(z) for z in events(block)]
            if mode == "original":
                require(
                    prior["edges"] == sequence, "unchanged input gave new decisions"
                )
            r.update(measure(r, sequence))
            r["edges"] = sequence
            r["intact"] = len(sequence) == 2 and r.get("eou") is not None
            r["firstClose"] = next(
                (ms - r["end"] / 16 for ms, sign in sequence if sign < 0), None
            )
            values = block[:, [0, 4]].copy()
            values[:, 1] /= 20
            require(np.array_equal(values, values.astype(np.int8)), "credit overflow")
            signature.update(values.astype(np.int8).tobytes())
            limits = np.arange(r["samples"] // 4096 + 1) * 4096 // 320
            periodic = np.diff(np.cumsum(np.r_[0, block[:, 3] > 0.95])[limits]) >= 3
            signature.update(
                (periodic * values[limits[1:] - 1, 1]).astype(np.int8).tobytes()
            )
        if mode == "original":
            require(
                clip_digest == original["summary"]["inputSha"],
                "PCM differs from baseline",
            )
        result = compare(rows, original["records"])
        print(rate, mode, result, flush=True)
        with (output / f"{mode}.json").open("x") as f:
            json.dump(
                {
                    "source": stamps,
                    "rate": rate,
                    "mode": mode,
                    "records": rows,
                    "inputSha": clip_digest,
                    "traceSha": signature.hexdigest(),
                    "summary": result,
                },
                f,
                separators=(",", ":"),
                allow_nan=False,
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("captures", type=Path)
    parser.add_argument("rate", type=int, choices=(48000, 8000))
    parser.add_argument("baseline", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--modes", nargs="+", choices=MODES, default=MODES)
    evaluate(**vars(parser.parse_args()))
