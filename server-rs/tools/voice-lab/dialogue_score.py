"""Check turn boundaries, including interruptions that a later retraction can hide."""

import argparse
import json
from pathlib import Path

import numpy as np
from compare import read_traces
from score import events, replay


def boundaries(seq):
    spans = []
    current = None
    previous = 0
    for t, edge in seq:
        if t <= previous or edge != (1 if current is None else -1):
            raise ValueError("overlapping or unordered detector events")
        if edge == 1:
            current = t
        else:
            spans.append((current, t, t))
            current = None
        previous = t
    return spans, current is not None


def releases(row):
    # Capture resumes with all held or retracted audio. An eager deadline is
    # speculative. Pair the original onset and the latest captured stop with
    # both the eager eligibility time and the eventual final commitment.
    events = sorted(
        (ms, rank, name)
        for rank, name in enumerate(
            ["retractions", "starts", "stops", "eager", "commits"]
        )
        for ms in row[name]
    )
    onset = stop = pending = None
    eager = []
    settled = []
    retracted = []
    for t, _, name in events:
        if name == "starts":
            if pending is not None:
                raise ValueError("new speech before retraction")
            if onset is None:
                onset = t
            stop = None
        elif name == "stops":
            if onset is None or stop is not None:
                raise ValueError("stop without active capture")
            stop = t
        elif name == "eager":
            if onset is None or stop is None or pending is not None:
                raise ValueError("eager turn without a held recording")
            pending = t
            eager.append((onset, stop, t))
        elif name == "retractions":
            if pending is None or t not in row["starts"]:
                raise ValueError("retraction without an eager turn and resumed speech")
            retracted.append(t - pending)
            pending = None
        elif name == "commits":
            if pending is None:
                raise ValueError("commit without an eager turn")
            settled.append((onset, stop, t))
            onset = stop = pending = None
    return (
        (eager, onset is not None and pending is None),
        (settled, onset is not None),
        retracted,
    )


def assess(r, spans, pending, *, detect=False):
    # A late start in just the second clause of one utterance is a miss.
    # A detector-only close and a policy release have separate clocks.
    result = {"pending": pending, "count": len(spans), "delays": []}
    if not r["speech"]:
        result["false"] = bool(spans) or (detect and pending)
        return result
    targets = r["turns"]
    ok = len(spans) == len(targets) and not pending
    for i, (start, end) in enumerate(targets):
        next_start = (
            targets[i + 1][0] if i + 1 < len(targets) else r["samples"] + 1
        ) / 16
        if i >= len(spans):
            break
        onset, stop, release = spans[i]
        first_part = (r["firstEnd"] if i == 0 else end) / 16
        if not (start / 16 < onset <= first_part and end / 16 <= stop < next_start):
            ok = False
        if release < stop:
            raise ValueError("release predates recorded stop")
    if ok:
        result["delays"] = [
            release - end / 16
            for (_, end), (_, _, release) in zip(targets, spans, strict=True)
        ]
    result.update(
        {
            "intact": ok,
            "premature": any(
                s / 16 < stop < e / 16 for s, e in targets for _, stop, _ in spans
            ),
            "joined": len(targets) > 1
            and any(
                onset <= r["firstEnd"] / 16 and stop >= r["end"] / 16
                for onset, stop, _ in spans
            ),
        }
    )
    return result


def summarize(rows, field):
    visible = [r[field] for r in rows if r["speech"]]
    controls = [r[field] for r in rows if not r["speech"]]
    delays = [d for r in visible for d in r["delays"]]
    return {
        "positive": len(visible),
        "controls": len(controls),
        "intact": sum(x["intact"] for x in visible),
        "premature": sum(x["premature"] for x in visible),
        "joined": sum(x["joined"] for x in visible),
        "pending": sum(x["pending"] for x in visible),
        "false": sum(x["false"] for x in controls),
        "openControls": sum(x["pending"] for x in controls),
        "observed": len(delays),
        "delayMs": np.percentile(delays, [50, 95]).round(1).tolist() if delays else [],
        "under700": sum(x < 700 for x in delays),
    }


def score(labels, acoustic, apple, tail_chunks=0):
    results = []
    floor = None
    for label, seq, trace in zip(labels, acoustic, apple, strict=True):
        if label["offset"] != trace["offset"] or label["offset"] != seq["offset"]:
            raise ValueError("mismatched traces")
        if floor is None:
            floor = trace["silenceFloorMs"]
        if "turns" not in label:
            label = dict(
                label,
                firstEnd=label["end"],
                mode="single",
                turns=[[label["start"], label["end"]]],
            )
        # Optional appended silence observes the actual close. It never
        # changes the labelled word or the duration of the background mix.
        observed = dict(label, samples=label["samples"] + tail_chunks * 4096)
        frames = observed["samples"] // 4096
        if floor != trace["silenceFloorMs"] or len(trace["probability"]) != frames:
            raise ValueError("mismatched policy or truncated trace")
        if any(not 0 <= value <= 1 for value in trace["probability"]):
            raise ValueError("bad speech probability")
        for key in ("starts", "stops", "eager", "commits", "retractions"):
            times = trace[key]
            if times != sorted(set(times)) or any(
                ms % 256 or not 0 < ms <= frames * 256 for ms in times
            ):
                raise ValueError("unordered or off-clock event")
        sequence = sorted(
            [(t, 1) for t in trace["starts"]] + [(t, -1) for t in trace["stops"]]
        )
        if any(
            ms % 20 or not 0 < ms <= label["samples"] / 16 for ms, _ in seq["events"]
        ):
            raise ValueError("off-clock detector event")
        eager, settled, retracted = releases(trace)
        results.append(
            {
                **label,
                "silenceFloorMs": floor,
                "acoustic": assess(label, *boundaries(seq["events"]), detect=True),
                "neural": assess(observed, *boundaries(sequence), detect=True),
                "eager": assess(observed, *eager),
                "settled": assess(observed, *settled),
                "retractedAfterMs": retracted,
            }
        )
        if tail_chunks:
            results[-1]["tailChunks"] = tail_chunks
            results[-1]["afterEOF"] = {
                key: sum(ms > label["samples"] / 16 for ms in trace[key])
                for key in ("starts", "stops", "eager", "commits", "retractions")
            }
    if not results:
        raise ValueError("empty test")
    return results


def lines(path):
    return [json.loads(s) for s in path.read_text().splitlines()]


def main(root, files, binary, acoustic, trace, tail_chunks, output):
    labels = lines(root / "cases.jsonl")
    if binary or trace:
        if binary:
            rows, blocks = replay(root, binary)
        else:
            rows = labels
            (waveform,) = read_traces(root, [trace], labels)
            cuts = np.cumsum([r["samples"] // 320 for r in labels])[:-1]
            blocks = np.split(waveform, cuts)
        signals = [
            {"offset": r["offset"], "events": events(b)}
            for r, b in zip(rows, blocks, strict=True)
        ]
    else:
        signals = lines(acoustic)
    apple = [r for f in files for r in lines(f)]
    results = score(labels, signals, apple, tail_chunks)
    with output.open("x") as out:
        for row in results:
            print(json.dumps(row), file=out)
    for mode in ("all", "pause", "two", "fade", "single"):
        subset = [r for r in results if mode == "all" or r["mode"] == mode]
        if not subset or (mode == "single" and len(subset) == len(results)):
            continue
        print(
            mode,
            json.dumps(
                {
                    f: summarize(subset, f)
                    for f in ("acoustic", "neural", "eager", "settled")
                }
            ),
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("root", type=Path)
    p.add_argument("files", type=Path, nargs="+")
    source = p.add_mutually_exclusive_group(required=True)
    source.add_argument("--binary")
    source.add_argument("--acoustic", type=Path)
    source.add_argument(
        "--trace", help="label of a previously scored detector array in root"
    )
    p.add_argument(
        "--tail-chunks",
        type=int,
        choices=(0, 12),
        default=0,
        help="12 only when the native replay included --silence-tail",
    )
    p.add_argument("--output", type=Path, required=True)
    main(**vars(p.parse_args()))
