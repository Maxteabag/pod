"""Compare constant language hints on already timed synthetic microphone turns.

Run from the same offline lab working directory as conversation.py. Use the
same detector binary, natural fixtures, response JSONL and English paired
JSONL. The additional arms measure text accuracy only.
"""

import argparse
import hashlib
import json
import subprocess
import sys
from pathlib import Path


def worker():
    import numpy as np
    from faster_whisper import WhisperModel

    model = WhisperModel(
        "tiny",
        device="cpu",
        compute_type="int8",
        cpu_threads=1,
        download_root="asr",
        local_files_only=True,
    )
    print("ready", flush=True)
    while header := sys.stdin.buffer.readline():
        size, hint = header.decode().split()
        data = sys.stdin.buffer.read(int(size))
        if len(data) != int(size) or hint not in ("no", "en"):
            raise ValueError("invalid clip or hint")
        segments, _ = model.transcribe(
            np.frombuffer(data, dtype="<f4"),
            language=hint,
            beam_size=1,
            temperature=0.0,
            condition_on_previous_text=False,
            without_timestamps=True,
            max_new_tokens=48,
        )
        print(json.dumps(" ".join(s.text.strip() for s in segments)), flush=True)


def identity(row):
    return tuple(row[k] for k in ("seed", "phrase", "noise", "snr"))


def clip(detector, row, samples):
    from fixtures import FRAME, RATE

    # The paced run primed the stream with one silent frame. The detector
    # has no wall-clock input. Preserve identical sample boundaries.
    buf = bytes(4 * FRAME) + samples.tobytes()
    result = subprocess.run(
        [detector, "--stream"], input=buf, stdout=subprocess.PIPE, check=True
    )
    edges = result.stdout
    if (
        len(edges) != 1 + len(samples) // FRAME
        or edges[0]
        or not set(edges) <= {0, 1, 2}
    ):
        raise ValueError("bad detector stream")
    onset = edges.find(b"\1")
    stop = edges.find(b"\2")
    if not row["start"] < onset * FRAME <= row["end"] <= stop * FRAME:
        return None
    return samples[max(0, onset * FRAME - RATE) : stop * FRAME].tobytes()


def run(root, detector, recognizer, unhinted, paired, output):
    from accuracy import aggregate, score
    from conversation import answer, inputs

    data, rows = inputs(root)
    attempts = [json.loads(line) for line in unhinted.read_text().splitlines()]
    by_key = {identity(row): row for row in attempts}
    # Failed turns need the same expected response class as timed siblings.
    expected = {}
    for row in attempts:
        if (
            "expected" in row
            and expected.setdefault(row["phrase"], row["expected"]) != row["expected"]
        ):
            raise ValueError("inconsistent command class")
    if set(expected) != {r["phrase"] for r in rows}:
        raise ValueError("missing command class")
    english = {}
    for line in paired.read_text().splitlines():
        a, b = json.loads(line)
        if a["clipSha"] != b["clipSha"] or identity(a) != identity(b):
            raise ValueError("unequal English replay")
        english[identity(a)] = a["clipSha"]
    if len(rows) != len(attempts) or len(rows) != len(by_key) or len(english) != 64:
        raise ValueError("incomplete primary run")
    records = []
    existing = []
    if output.exists():
        existing = [json.loads(x) for x in output.read_text().splitlines()]
        if len(existing) > len(rows):
            raise ValueError("too many saved rows")
    with (
        subprocess.Popen(
            [recognizer, __file__, "worker"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        ) as child,
        output.open("a") as log,
    ):
        if child.stdout.readline().strip() != b"ready":
            raise ValueError("worker unavailable")
        for i, row in enumerate(rows):
            key = identity(row)
            case = by_key[key]
            offset = row["offset"] // 8
            data_bytes = clip(detector, row, data[offset : offset + row["samples"], 0])
            if case["validEndpoint"] != (data_bytes is not None):
                raise ValueError("primary boundary disagreement")
            digest = hashlib.sha256(data_bytes or b"").hexdigest()
            if row["language"] == "en" and digest != english[key]:
                raise ValueError("different recognition input")
            record = {
                "case": list(key),
                "valid": data_bytes is not None,
                "sha256": digest,
                "auto": score(case),
            }
            if i < len(existing):
                if any(record[k] != existing[i][k] for k in record):
                    raise ValueError("incompatible replay")
                records.append(existing[i])
                continue
            for hint in ("en", "no") if i % 2 else ("no", "en"):
                text = ""
                if data_bytes:
                    child.stdin.write(
                        f"{len(data_bytes)} {hint}\n".encode() + data_bytes
                    )
                    child.stdin.flush()
                    text = json.loads(child.stdout.readline())
                reply = answer(text, hint)
                intent = {
                    "Stopped.": "stop",
                    "Stoppet.": "stop",
                    "No new messages.": "read",
                    "Ingen nye meldinger.": "read",
                    "I cannot check the weather offline.": "weather",
                    "Jeg er frakoblet.": "weather",
                }.get(reply, "repeat")
                record[hint] = score(
                    dict(
                        case,
                        recognized=text,
                        timed=bool(text),
                        intentMatch=bool(text and expected[row["phrase"]] == intent),
                    )
                )
            print(json.dumps(record, separators=(",", ":")), file=log, flush=True)
            records.append(record)
        child.stdin.close()
        if child.wait():
            raise RuntimeError("decoder failed")
    for lang in ("nb", "en", "mix", "all"):
        subset = [r for r in records if lang == "all" or r["auto"]["language"] == lang]
        for hint in ("auto", "no", "en"):
            counts = aggregate([r[hint] for r in subset])
            changes = [r[hint]["errors"] - r["auto"]["errors"] for r in subset]
            counts.update(
                better=sum(x < 0 for x in changes), worse=sum(x > 0 for x in changes)
            )
            print(lang, hint, json.dumps(counts), flush=True)


if __name__ == "__main__":
    if sys.argv[1:] == ["worker"]:
        worker()
    else:
        p = argparse.ArgumentParser()
        p.add_argument("root", type=Path)
        p.add_argument("detector")
        p.add_argument("recognizer")
        p.add_argument("unhinted", type=Path)
        p.add_argument("paired", type=Path)
        p.add_argument("output", type=Path)
        run(**vars(p.parse_args()))
