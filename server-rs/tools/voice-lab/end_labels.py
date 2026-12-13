"""Audit end labels on the isolated recorded speech, with no detector feedback.

Re-score exactly the same mixes after shortening only the labelled end.
The original primary outcome is always retained.
"""

import argparse
import csv
import hashlib
import json
import re
import subprocess
from contextlib import nullcontext
from pathlib import Path

import numpy as np
from compare import assess, read_traces
from drive import assess as drive_score
from drive import changes
from human import bounds
from scipy.io import wavfile
from scipy.signal import butter, sosfiltfilt


def read(path):
    return json.loads(path.read_text())


def lines(path):
    return [json.loads(line) for line in path.read_text().splitlines()]


def suffixes(directory, split):
    out = {}
    for locale in ("nb_no", "en_us"):
        with (directory / f"{locale}-{split}.tsv").open(newline="") as file:
            for row in csv.reader(file, delimiter="\t", quoting=csv.QUOTE_NONE):
                tokens = re.findall(r"\w+", row[2].casefold())
                out[locale, row[1]] = hashlib.sha256(
                    " ".join(tokens[-2:]).encode()
                ).hexdigest()
    return out


def markers(source, split, recognizer):
    import sys

    import onnxruntime as ort

    (path,) = Path(sys.prefix).glob(
        "lib/python*/site-packages/silero_vad/data/silero_vad.onnx"
    )
    opts = ort.SessionOptions()
    opts.intra_op_num_threads = opts.inter_op_num_threads = 1
    model = ort.InferenceSession(str(path), opts, providers=["CPUExecutionProvider"])
    reference = suffixes(source.parent, split) if recognizer else {}
    process = (
        subprocess.Popen(
            [recognizer, Path(__file__).with_name("word_end.py")],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        )
        if recognizer
        else nullcontext()
    )
    with process as worker:
        if worker and worker.stdout.readline().strip() != b"ready":
            raise RuntimeError("word alignment worker failed")
        for index, row in enumerate(read(source)):
            language, name = row["language"], row["file"]
            if language not in ("en_us", "nb_no") or not re.fullmatch(
                r"[0-9]+[.]wav", name
            ):
                raise ValueError("unexpected recording name")
            wav = source.parent / language / name
            rate, signal = wavfile.read(wav)
            if (
                rate != 16_000
                or signal.dtype != np.float32
                or signal.shape != (row["samples"],)
            ):
                raise ValueError("unexpected source format")
            first, end, _ = bounds(signal.astype(float))
            data = {
                "i": index,
                "language": language,
                "file": name,
                "start": first,
                "end": end,
                "sha256": hashlib.sha256(wav.read_bytes()).hexdigest(),
            }
            for hz in (100, 150, 300):
                high = butter(4, hz, btype="highpass", fs=rate, output="sos")
                _, last, _ = bounds(sosfiltfilt(high, signal.astype(float)))
                data[f"end{hz}"] = last
            padded = np.pad(signal, (64, -len(signal) % 512))
            state = np.zeros((2, 1, 128), dtype="f")
            data["onnx"] = None
            for i in range(0, len(padded) - 575, 512):
                probability, state = model.run(
                    None,
                    {
                        "input": padded[None, i : i + 576],
                        "state": state,
                        "sr": np.array(rate, dtype=np.int64),
                    },
                )
                if probability.item() >= 0.55:
                    data["onnx"] = i + 512
            if worker:
                header = {
                    "samples": len(signal),
                    "language": "no" if language == "nb_no" else "en",
                    "suffix": reference[language, name],
                }
                worker.stdin.write((json.dumps(header) + "\n").encode())
                worker.stdin.write(signal.tobytes())
                worker.stdin.flush()
                data.update(json.loads(worker.stdout.readline()))
            print(json.dumps(data), flush=True)
        if worker:
            worker.stdin.close()
            if worker.wait():
                raise RuntimeError("word alignment failed")


def difference(label, key):
    value = label.get(key)
    if key == "modelEnd" and (
        not label.get("matched") or (label.get("prob") or 0) < 0.6
    ):
        return None
    if value is None or value <= label["start"]:
        return None
    return label["end"] - value


def retime(request, labels, key):
    src = labels[request["phrase"]]
    if request["end"] - request["start"] != src["end"] - src["start"]:
        raise ValueError("different source interval")
    delta = max(0, difference(src, key) or 0)
    return dict(request, end=request["end"] - delta)


def score(root, before, after, markers):
    cases = lines(root / "cases.jsonl")
    labels = lines(markers)
    drives = "requests" in cases[0]
    originals = (
        read(root / "speech.json") if drives else read(root / "sources.json")["sources"]
    )
    for i, (src, label) in enumerate(zip(originals, labels, strict=True)):
        if (
            label["i"] != i
            or src["file"] != label["file"]
            or src["language"] != label["language"]
            or src["sha256"] != label["sha256"]
            or src["sourceFirst"] != label["start"]
            or src["sourceEnd"] != label["end"]
        ):
            raise ValueError("recording or original label mismatch")
    traces = read_traces(root, (before, after), cases)
    report = {}
    for key in ("end100", "end150", "end300", "onnx", "modelEnd"):
        differences = [x for row in labels if (x := difference(row, key)) is not None]
        report[key] = {
            "valid": len(differences),
            "earlier250": sum(d >= 4000 for d in differences),
            "later250": sum(d <= -4000 for d in differences),
            "medianMs": float(np.median(differences)) / 16 if differences else None,
        }
    for key in ("end", "end100", "end150", "end300"):
        outputs = [[], []]
        for row, control in zip(cases[::2], cases[1::2], strict=True):
            start = row["offset"] // 2560
            n = row["samples"] // 320
            if (
                not row["speech"]
                or dict(row, offset=(start + n) * 2560, speech=False) != control
            ):
                raise ValueError("unpaired data")
            for trace, out in zip(traces, outputs, strict=True):
                pos = trace[start : start + n]
                if drives:
                    requests = [retime(x, labels, key) for x in row["requests"]]
                    out.append(
                        drive_score(
                            dict(row, requests=requests),
                            pos,
                            trace[start + n : start + 2 * n],
                        )
                    )
                else:
                    result, starts = assess(retime(row, labels, key), pos)
                    out.append(len(starts) == 1 and result.get("eou") is not None)
        if drives:
            stats = changes(*outputs)
        else:
            stats = {
                "before": sum(outputs[0]),
                "after": sum(outputs[1]),
                "lost": sum(a and not b for a, b in zip(*outputs, strict=True)),
            }
        report.setdefault("scores", {})[key] = stats
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    mode = cli.add_subparsers(required=True)
    generate = mode.add_parser("markers")
    generate.add_argument("source", type=Path)
    generate.add_argument("--split", choices=["test", "dev", "train"], required=True)
    generate.add_argument("--recognizer")
    generate.set_defaults(run=markers)
    measure = mode.add_parser("score")
    measure.add_argument("root", type=Path)
    measure.add_argument("before")
    measure.add_argument("after")
    measure.add_argument("markers", type=Path)
    measure.set_defaults(run=score)
    options = vars(cli.parse_args())
    options.pop("run")(**options)
