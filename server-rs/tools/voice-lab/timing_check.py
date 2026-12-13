"""Verify a complete, paced English replay of Apple packets before scoring."""

import argparse
import hashlib
import itertools
import json
import math
import tempfile
from pathlib import Path

import numpy as np
from accuracy import aggregate, score
from conversation import answer
from score import events, replay
from transport import RATES, SCENES, apple_wire, read, require, returned


def packets(root, folder, rate, delays, *, tap_ms=40, multilingual=False):
    """Match source identifiers and ensure no earlier press changed the stream."""
    all_rows = [row for row in read(root / "cases.jsonl") if row["noise"] in SCENES]
    groups = {}
    timed = [
        r
        for r in all_rows
        if r["speech"] and r["language"] == "en" and r["snr"] in (None, 0, 10, 20)
    ]
    require(len(timed) == 64, "expected a full natural corpus")
    for delay in [None, *delays]:
        name = str(rate) if delay is None else f"{rate}-done-{delay}"
        labels = all_rows if delay is None else timed
        rows = read(folder / (name + ".jsonl"))
        for row, info, (pcm, drain) in zip(
            labels,
            rows,
            apple_wire(folder, rate, labels, delay, tap_ms=tap_ms),
            strict=True,
        ):
            if not row["speech"]:
                continue
            key = row["offset"], delay
            require(key not in groups, "duplicate recording")
            if delay is not None:
                full, continuous = groups[row["offset"], None]
                require(
                    full["packets"][: len(info["packets"])] == info["packets"]
                    and np.array_equal(
                        pcm[: len(pcm) - drain], continuous[: len(pcm) - drain]
                    ),
                    "changed samples before Done",
                )
            groups[key] = (info, pcm)
    # Apply exactly the source permutation used by the microphone worker.
    order = [r for r in all_rows if r["speech"] and r["snr"] in (None, 0, 10, 20)]
    np.random.default_rng(71).shuffle(order)
    if multilingual:
        require(
            not delays and len(order) == 192, "expected automatic multilingual input"
        )
        return order, groups
    return [r for r in order if r["language"] == "en"], groups


def history(detector, rows, captures):
    """Run the whole signal, independently of any first reply or reported end."""
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        with (
            (folder / "audio.f32").open("wb") as raw,
            (folder / "cases.jsonl").open("w") as metadata,
        ):
            for _, (_, pcm) in zip(rows, captures, strict=True):
                data = returned(pcm, False)
                # The paced worker probes readiness with one silent frame.
                raw.write(bytes(320 * 8))
                np.column_stack((data, np.zeros_like(data))).astype("<f4").tofile(raw)
                print(json.dumps({"samples": len(data) + 320}), file=metadata)
        _, traces = replay(folder, detector)
        for block in traces:
            require(block[0, 0] == 0, "triggered on initial silence")
            yield events(block[1:])


def verify_input(row, delay, trial, info, wire, edges, *, multilingual=False):
    rate = info["rate"]
    require(
        trial["captureRate"] == rate
        and all(
            row[k] == trial[k] for k in ("seed", "phrase", "noise", "snr", "language")
        ),
        "wrong trial order",
    )
    onset = next((ms for ms, event in edges if event == 1), None)
    stop = next((ms for ms, event in edges if event == -1), None)
    if stop is None and delay is not None:
        stop = len(wire) // 24
        require(
            trial["boundary"] == ("Done" if onset else "no speech"),
            "expected a manual close",
        )
    elif delay is not None:
        require(trial["boundary"] == "automatic", "missed earlier automatic close")
    elif "boundary" in trial:
        require(
            trial["boundary"] == ("automatic" if stop else None),
            "unexpected automatic boundary",
        )
    stamp = stop or row["samples"] // 16
    require(trial["dspEndMs"] == stamp, "changed acoustic endpoint")
    frames = count = 0
    for i, size in enumerate([*info["packets"], info["drain"]], 1):
        count += int(size > 0)
        frames += size
        if frames >= stamp * 24:
            break
    due = min(i * info["tapFrames"], info["sourceFrames"]) * 1000 / rate
    require(
        frames == trial["wireFrames"]
        and count == trial["microphonePackets"]
        and due == trial["latestTapMs"]
        and due >= stamp,
        "invalid tap or packet timing",
    )
    require(
        hashlib.sha256(wire[:frames]).hexdigest() == trial["microphoneSha"],
        "different wire bytes",
    )
    endpoint = trial["endpointMs"]
    if stop is None:
        require(endpoint is None, "invented close clock")
    else:
        require(
            endpoint is not None
            and math.isfinite(endpoint)
            and endpoint >= due - row["end"] / 16 - 0.1,
            "close clock disagrees with input delivery",
        )
    audio = (
        returned(wire[: stamp * 24], False)[max(0, onset - 1000) * 16 :]
        if onset
        else b""
    )
    require(
        hashlib.sha256(audio).hexdigest() == trial["clipSha"], "different decoder input"
    )
    valid = (
        onset is not None
        and row["start"] / 16 < onset <= row["end"] / 16
        and stop is not None
        and stop >= row["end"] / 16
    )
    require(valid == trial["validEndpoint"], "mistaken endpoint eligibility")
    require(
        trial["timed"] == bool(valid and trial.get("recognized", "").strip()),
        "mistaken reply eligibility",
    )
    if not trial["timed"]:
        require(
            not trial["intentMatch"]
            and not trial["replyPackets"]
            and not trial.get("recognized")
            and not trial.get("reply"),
            "untimed input received credit",
        )
        return
    detected = trial["decodedLanguage"] if multilingual else "en"
    require(isinstance(detected, str) and detected, "missing decoder language")
    reply = answer(trial["recognized"], detected)
    intent = {
        "No new messages.": "read",
        "I cannot check the weather offline.": "weather",
        "Stopped.": "stop",
        "Please repeat that.": "repeat",
        "Stoppet.": "stop",
        "Ingen nye meldinger.": "read",
        "Jeg er frakoblet.": "weather",
        "Kan du gjenta det?": "repeat",
    }[reply]
    commands = {1: "read", 4: "stop", 7: "weather"}
    if multilingual:
        commands.update({0: "read", 6: "stop", 2: None, 8: None})
    expected = commands[row["phrase"]]
    require(
        trial["reply"] == reply
        and trial["intent"] == intent
        and trial["expected"] == expected
        and trial["intentMatch"] == (intent == expected),
        "reply or command score disagrees with transcript",
    )
    first, last = trial["wordFrames"]
    require(0 <= first <= last < trial["replyFrames"], "word marker outside reply")
    require(
        trial["replyFrames"] >= 5760
        and trial["replyPackets"] == (trial["replyFrames"] + 959) // 960,
        "unexpected packetization",
    )


def verify(row, delay, trial, info, wire, edges):
    verify_input(row, delay, trial, info, wire, edges)
    if not trial["timed"]:
        return
    for mode, hold in [("burst", 0), ("paced", 20)]:
        observed = trial[mode]
        require(
            math.isfinite(observed["throughWordMs"])
            and observed["throughWordMs"] >= observed["firstMs"] >= trial["endpointMs"],
            "reply time precedes delivered input",
        )
        require(
            observed["firstBlock"] == trial["wordFrames"][0] // 240 + hold
            and observed["throughBlock"] == trial["wordFrames"][1] // 240 + hold,
            "rendered word marker mismatch",
        )


def analyze(source, capture, rate, detector, results, delays):
    order, groups = packets(source, capture, rate, delays)
    orders = list(itertools.permutations((None, *delays)))
    schedule = [
        (row, delay) for i, row in enumerate(order) for delay in orders[i % len(orders)]
    ]
    trials = [r for file in results for r in read(file)]
    require(len(trials) == len(schedule), "missing or repeated trial")
    arms = {k: [] for k in orders[0]}
    deliveries = [groups[row["offset"], delay] for row, delay in schedule]
    for (row, delay), trial, (info, wire), edges in zip(
        schedule,
        trials,
        deliveries,
        history(detector, schedule, deliveries),
        strict=True,
    ):
        require(trial.get("doneDelayMs") == delay, "wrong button order")
        verify(row, delay, trial, info, wire, edges)
        arms[delay].append(trial)
    metrics = {}
    for delay, items in arms.items():
        timed = [r for r in items if r["timed"]]
        stats = aggregate([score(r) for r in items])
        for profile in ("burst", "paced"):
            values = [t[profile]["throughWordMs"] for t in timed]
            hits = [
                t
                for t in timed
                if t["intentMatch"] and t[profile]["throughWordMs"] < 700
            ]
            stats[profile] = {
                "medianAndP95": np.percentile(values, [50, 95]).round(1).tolist()
                if values
                else [],
                "classUnder700": len(hits),
                "exactAndClassUnder700": sum(score(t)["exact"] for t in hits),
            }
        metrics["automatic" if delay is None else str(delay)] = stats
    return metrics


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path)
    p.add_argument("capture", type=Path)
    p.add_argument("rate", type=int, choices=RATES)
    p.add_argument("detector")
    p.add_argument("results", type=Path, nargs="+")
    p.add_argument("--delays", type=int, nargs=2, default=[])
    args = p.parse_args()
    require(
        len(set(args.delays)) == len(args.delays)
        and all(ms >= 0 for ms in args.delays),
        "invalid delays",
    )
    print(json.dumps(analyze(**vars(args)), sort_keys=True))
