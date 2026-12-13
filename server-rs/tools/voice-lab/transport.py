"""Separate wire quantization and microphone rate conversion from speech detection.

Use synthetic natural pairs only. A wire capture is a sequence of complete
signed 24 kHz microphone turns produced by the native converter replay.
The acoustic decision in this experiment is offline. A live provider
chooses its own end of speech.
"""

import argparse
import hashlib
import json
import math
import tempfile
from pathlib import Path

import numpy as np
from score import events, measure, replay, summary

RATES = [8000, 16000, 24000, 44100, 48000]
SCENES = ("clean", "wind", "cabin", "road", "click", "rain")
MIC_TICKS = np.arange(320)
WIRE_TICKS = np.arange(480) * 16000 / 24000


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read(root):
    return [json.loads(s) for s in root.read_text().splitlines()]


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def synthetic_wire(signal):
    # Same 20 ms linear converter used by the Realtime adapter timing test.
    x = np.concatenate(
        [np.interp(WIRE_TICKS, MIC_TICKS, x) for x in signal.reshape(-1, 320)]
    )
    return np.rint(x * 32767).clip(-32768, 32767).astype("<i2")


def returned(pcm, linear):
    if linear:
        return np.concatenate(
            [
                np.interp(MIC_TICKS, WIRE_TICKS, frame) / 32767
                for frame in pcm.reshape(-1, 480)
            ]
        ).astype("<f4")
    # Same positions and normalization as the personal Gemini tail tracker.
    # The left sample and the midpoint of the next two arrive in each triplet.
    x = pcm.astype("<f4") / np.float32(32768)
    return np.column_stack((x[::3], (x[1::3] + x[2::3]) * np.float32(0.5))).ravel()


def apple_wire(root, rate, cases, delay=None, *, tap_ms=40):
    name = str(rate) if delay is None else f"{rate}-done-{delay}"
    metadata = read(root / f"{name}.jsonl")
    wire = np.memmap(root / f"{name}.pcm", mode="r", dtype="<i2")
    cursor = 0
    for label, delivery in zip(cases, metadata, strict=True):
        length = label["samples"]
        require(
            length % 320 == 0
            and delivery["offset"] == label["offset"]
            and delivery["samples"] == length
            and delivery["rate"] == rate,
            "wrong wire order",
        )
        target = length * rate // 16000
        tap = max(480, int(rate * tap_ms / 1000))
        require(delivery.get("doneDelayMs") == delay, "mismatched Done delay")
        if delay is not None:
            require(delay >= 0, "negative button delay")
            numerator = (label["end"] + delay * 16) * rate
            cutoff = math.ceil(numerator / (16000 * tap)) * tap
            require(cutoff <= target, "Done later than the fixture")
            target = cutoff
        sizes = delivery["packets"]
        require(
            target == delivery["sourceFrames"]
            and tap == delivery["tapFrames"]
            and len(sizes) == math.ceil(target / tap)
            and all(type(n) is int and n >= 0 for n in [*sizes, delivery["drain"]]),
            "wrong packet count",
        )
        total = sum(sizes) + delivery["drain"]
        require(
            total * rate == target * 24000 and cursor + total <= len(wire),
            "wrong press length",
        )
        yield wire[cursor : cursor + total], delivery["drain"]
        cursor += total
    require(cursor == len(wire), "extra wire data")


def mix_snr(label, signal, control):
    section = slice(label["start"], label["end"])
    voice = signal[section].astype(float) - control[section]
    base = control[section].astype(float)
    if not np.any(base):
        require(label["noise"] == "clean", "empty interference")
        return None
    if label["noise"] == "clean":
        return None
    value = 10 * math.log10(np.dot(voice, voice) / np.dot(base, base))
    require(math.isfinite(value), "nonfinite SNR")
    return round(value, 4)


def dataset(folder, source, kind, capture, rate, automatic):
    require(
        digest(source / "audio.f32")
        == json.loads((source / "audit.json").read_text())["sha256"],
        "source audio does not match audit",
    )
    signals = np.memmap(source / "audio.f32", mode="r", dtype="<f4").reshape(-1, 2)
    cases = [r for r in read(source / "cases.jsonl") if r["noise"] in SCENES]
    require(cases and len(cases) % 2 == 0, "incomplete pairs")
    entries = []
    prior = None
    baseline = {}
    if automatic is not None:
        require(kind == "linear", "automatic comparisons need the linear channel")
        for r in read(automatic):
            key = tuple(r[k] for k in ("seed", "phrase", "noise", "snr"))
            require(key not in baseline, "duplicate timing record")
            baseline[key] = r
        require(len(baseline) == 64, "expected 64 timing records")
    streamed = (
        apple_wire(capture, rate, cases)
        if kind == "apple"
        else [(None, None)] * len(cases)
    )
    with (folder / "audio.f32").open("xb") as raw:
        for row, (pcm, drain) in zip(cases, streamed, strict=True):
            start = row["offset"] // 8
            x = signals[start : start + row["samples"], 0]
            require(
                len(x) == row["samples"] and len(x) % 320 == 0 and np.isfinite(x).all(),
                "invalid source",
            )
            if kind == "linear" or kind == "tail":
                pcm = synthetic_wire(x)
            if kind == "quantized":
                x = np.rint(x.astype(float) * 32767).clip(-32768, 32767).astype(
                    "<f4"
                ) / np.float32(32768)
            data = x if pcm is None else returned(pcm, kind == "linear")
            require(
                np.isfinite(data).all() and len(data) == len(x),
                "invalid reconstructed input",
            )
            meta = dict(row, sourceOffset=row["offset"], offset=raw.tell(), drain=drain)
            if row["speech"]:
                require(prior is None, "mismatched control")
                prior = data
                key = tuple(row[k] for k in ("seed", "phrase", "noise", "snr"))
                if key in baseline:
                    timed = baseline.pop(key)
                    count = timed["microphonePackets"] * 480
                    require(
                        count <= len(pcm)
                        and hashlib.sha256(pcm[:count]).hexdigest()
                        == timed["microphoneSha"],
                        "wire hash changed",
                    )
                    meta["adapterEnd"] = count // 24
            else:
                left = entries[-1]
                require(
                    prior is not None
                    and all(
                        row[k] == left[k]
                        for k in (
                            "phrase",
                            "seed",
                            "noise",
                            "snr",
                            "start",
                            "end",
                            "samples",
                            "gain",
                        )
                    ),
                    "unmatched pair",
                )
                left["measuredSnr"] = mix_snr(row, prior, data)
                prior = None
            entries.append(meta)
            np.column_stack((data, np.zeros_like(data))).astype("<f4").tofile(raw)
    require(not baseline and prior is None, "missing wire evidence")
    (folder / "cases.jsonl").write_text("".join(json.dumps(x) + "\n" for x in entries))


def timed_edges(folder, detector, rows):
    """The paced timing worker checks one quiet frame before starting its clock.

    Preserve the cold results used for the acoustic comparison. Replay only
    the timing subset a second time with precisely that one-frame preamble.
    """
    raw = np.memmap(folder / "audio.f32", mode="r", dtype="<f4").reshape(-1, 2)
    selected = [
        r
        for r in rows
        if r["speech"] and r["language"] == "en" and r["snr"] in (None, 0, 10, 20)
    ]
    with tempfile.TemporaryDirectory(dir=folder) as temporary:
        probe = Path(temporary)
        with (
            (probe / "audio.f32").open("xb") as audio,
            (probe / "cases.jsonl").open("x") as labels,
        ):
            for r in selected:
                start = r["offset"] // 8
                print(json.dumps({"samples": r["samples"] + 320}), file=labels)
                audio.write(bytes(320 * 8))
                raw[start : start + r["samples"]].tofile(audio)
        _, traces = replay(probe, detector)
        for r, trace in zip(selected, traces, strict=True):
            require(trace[0, 0] == 0, "preamble triggered the detector")
            r["streamEdges"] = events(trace[1:])


def run(source, detector, result, kind, capture, rate, automatic, telephone):
    require(
        (kind == "apple" and rate and capture)
        or (kind != "apple" and rate is None and capture is None),
        "choose rate and capture for Apple PCM",
    )
    require(not telephone or rate == 8000, "telephone comparison requires 8 kHz input")
    require(not result.exists(), "choose a fresh output file")
    with tempfile.TemporaryDirectory(dir=result.parent) as temporary:
        folder = Path(temporary)
        dataset(folder, source, kind, capture, rate, automatic)
        labels, acoustic = replay(folder, detector, telephone)
        if automatic is not None or (capture and not telephone):
            timed_edges(folder, detector, labels)
        for row, segment in zip(labels, acoustic, strict=True):
            edges = events(segment)
            row.update(measure(row, edges))
            row["edges"] = edges
            row["intact"] = bool(
                row["speech"] and len(edges) == 2 and row.get("eou") is not None
            )
            if "adapterEnd" in row:
                require(
                    next(
                        (t for t, e in row["streamEdges"] if e == -1), len(segment) * 20
                    )
                    == row["adapterEnd"],
                    f"adapter boundary changed at {row['sourceOffset']}: {row['streamEdges']} vs {row['adapterEnd']}",
                )
            if row["speech"]:
                row["firstClose"] = next(
                    (t - row["end"] / 16 for t, e in edges if e == -1), None
                )
        info = summary(labels)
        info["intact"] = sum(r["intact"] for r in labels)
        info["primedChanged"] = sum(
            r.get("streamEdges", r["edges"]) != r["edges"] for r in labels
        )
        info["primedCompared"] = sum("streamEdges" in r for r in labels)
        info["inputSha"] = digest(folder / "audio.f32")
        info["detectorSha"] = digest(Path(detector))
        if rate:
            info["wireSha"] = digest(capture / f"{rate}.pcm")
            info["packetsSha"] = digest(capture / f"{rate}.jsonl")
        print(kind, rate, info)
        with result.open("x") as f:
            json.dump({"summary": info, "records": labels}, f)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path)
    p.add_argument("detector")
    p.add_argument("result", type=Path)
    p.add_argument("kind", choices=["original", "quantized", "linear", "tail", "apple"])
    p.add_argument("--capture", type=Path)
    p.add_argument("--rate", type=int, choices=RATES)
    p.add_argument("--automatic", type=Path)
    p.add_argument("--telephone", action="store_true")
    run(**vars(p.parse_args()))
