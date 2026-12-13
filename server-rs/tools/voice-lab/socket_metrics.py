"""Reconstruct the socket microphone and audit every listener and speaker clock."""

import argparse
import json
import re
from pathlib import Path

import numpy as np
from accuracy import aggregate, score
from timing_check import history, packets, verify_input
from transport import read, require


def check_clock(record):
    stamps = record["packetNs"]
    render = record["render"]
    ms = record["periodMs"]
    require(ms in (0, 40), "unknown provider pacing")
    require(
        len(stamps) == record["replyPackets"] == render["packets"]
        and render["framesPlayed"] == record["replyFrames"],
        "missing reply samples or events",
    )
    require(
        re.fullmatch("[0-9a-f]{64}", record["replySha"]) is not None,
        "missing output digest",
    )
    prefix = record.get("silentFrames", 0)
    require(
        prefix in (0, 960)
        and record.get("providerFrames", record["replyFrames"])
        == record["replyFrames"] + prefix,
        "missing source frames",
    )
    require(
        record.get("providerWordFrames", record["wordFrames"])
        == [x + prefix for x in record["wordFrames"]],
        "word shift",
    )
    if not prefix:
        require(
            record.get("providerSha", record["replySha"]) == record["replySha"],
            "changed source hash",
        )
    require(
        len(stamps) >= 6 and record["replyFrames"] >= 5760,
        "the timing study requires a full 240 ms pre-roll",
    )
    require(
        render["lateQuanta"] >= render["maxLagNs"] // 10_000_000,
        "missed render ticks are unaccounted for",
    )
    last = 0
    for index, (made, received) in enumerate(stamps, prefix // 960):
        require(
            last <= made <= received and made >= index * ms * 1000000,
            "packet arrived before it could be sent",
        )
        last = received
    offset = record["originMs"]
    require(
        np.isfinite(offset) and offset >= record["endpointMs"] - 0.1,
        "output started before microphone",
    )
    require(
        0
        <= render["beganNs"]
        <= render["firstPacketNs"]
        <= render["firstNs"]
        <= render["throughNs"]
        <= record["returnedNs"],
        "invalid render chronology",
    )
    require(
        stamps[0][1] <= render["firstPacketNs"]
        and last <= record["quietNs"] <= render["completedNs"] <= record["returnedNs"],
        "drain or first arrival missing",
    )
    require(
        0 <= render["firstBlock"] <= render["throughBlock"]
        and render["maxLagNs"] >= 0
        and render["lateQuanta"] >= 0,
        "invalid renderer accounting",
    )
    require(
        render["throughNs"] - render["firstNs"]
        >= (render["throughBlock"] - render["firstBlock"]) * 10000000,
        "unphysical catch-up during a word",
    )
    for index, timer, value, block in [
        ("first", "firstNs", "firstMs", "firstBlock"),
        ("last", "throughNs", "throughWordMs", "throughBlock"),
    ]:
        source = render[index]
        # A short completed utterance is checked separately. With at
        # least 240 ms of PCM in every reply here, six complete packets
        # have to arrive before the first sample can leave the ring.
        require(
            render[timer] >= stamps[5][1] + (source // 240) * 10_000_000,
            "rendered ahead of the required pre-roll",
        )
        require(
            source == record["wordFrames"][int(index == "last")], "word marker moved"
        )
        require(
            stamps[source // 960][1] <= render[timer]
            and render["beganNs"] + (render[block] + 1) * 10000000 <= render[timer],
            "rendered ahead of packet or clock",
        )
        require(
            abs(record[value] - (offset + render[timer] / 1e6)) < 0.001,
            "time conversion error",
        )
    for field, nanos in (("firstDeliveryMs", stamps[0][1]), ("lastDeliveryMs", last)):
        require(
            abs(record[field] - (offset + nanos / 1e6)) < 0.001, "unverified phone time"
        )


def q(array):
    return np.percentile(array, [50, 95]).round(2).tolist() if array else []


def metrics(arm):
    replies = [x for x in arm if x["timed"]]
    matching = [x for x in replies if x["intentMatch"]]
    fast = [x for x in matching if x["throughWordMs"] < 700]
    return {
        **aggregate([score(x) for x in arm]),
        "coldSetupMs": q([x["setupMs"] for x in arm]),
        "endMs": q([x["endpointMs"] for x in replies]),
        "firstMs": q([x["firstMs"] for x in replies]),
        "wordMs": q([x["throughWordMs"] for x in replies]),
        "matchedWordMs": q([x["throughWordMs"] for x in matching]),
        "under700": len(fast),
        "exactUnder700": sum(score(x)["exact"] for x in fast),
        "firstUnder700": sum(x["firstMs"] < 700 for x in matching),
        "underruns": sum(x["render"]["underruns"] for x in replies),
        "restarts": sum(max(x["render"]["starts"] - 1, 0) for x in replies),
        "lateBlocks": sum(x["render"]["lateQuanta"] for x in replies),
        "maxBlockLagMs": q([x["render"]["maxLagNs"] / 1e6 for x in replies]),
        "maxTapLagMs": q([x["maxTapLagMs"] for x in arm]),
        "frames": sum(x["replyFrames"] for x in replies),
        "latency": {
            k: q(
                [
                    (
                        x[k]
                        if k not in ("firstPacket", "fullWord")
                        else (
                            x["firstDeliveryMs"] - x["originMs"]
                            if k == "firstPacket"
                            else x["throughWordMs"] - x["firstMs"]
                        )
                    )
                    for x in replies
                ]
            )
            for k in [
                "commitMs",
                "asrMs",
                "transcriptMs",
                "synthesisMs",
                "firstPacket",
                "fullWord",
            ]
        },
    }


def compare_modes(a, b):
    require(
        all(
            r["clipSha"] == t["clipSha"]
            and r["dspEndMs"] == t["dspEndMs"]
            and r["validEndpoint"] == t["validEndpoint"]
            for r, t in zip(a, b, strict=True)
        ),
        "different decoder input, eligibility or end",
    )
    pairs = [
        (x, y)
        for x, y in zip(a, b, strict=True)
        if x["intentMatch"] and y["intentMatch"]
    ]
    gain = [x["throughWordMs"] - y["throughWordMs"] for x, y in pairs]
    return {
        "commands": len(pairs),
        "earlier": sum(v > 0 for v in gain),
        "later": sum(v < 0 for v in gain),
        "gain": q(gain),
    }


def analyze(source, capture, detector, results, limit, tap_sweep):
    from transport import digest

    # Reconstruct the treatment order independently of the trial runner.
    if tap_sweep:
        settings = [
            (40, None, 40),
            (40, None, 0),
            (20, None, 40),
            (20, None, 0),
            (10, None, 40),
            (10, None, 0),
        ]
        offsets = [0, 1, 5, 2, 4, 3]
        folders = {t: capture / str(t) for t in [40, 20, 10]}
        require(
            len({digest(p / "48000.pcm") for p in folders.values()}) == 1,
            "unmatched microphone source",
        )
        delays = []
    else:
        settings = [(40, None, 40), (40, None, 0), (40, 80, 40), (40, 80, 0)]
        offsets = [0, 1, 3, 2]
        folders = {40: capture}
        delays = [80]
    groups = {}
    order = []
    for tap, folder in folders.items():
        batch, groups[tap] = packets(source, folder, 48000, delays, tap_ms=tap)
        require(
            len(batch) == 64 and (not order or order == batch),
            "source inventory mismatch",
        )
        order = batch
    n = len(settings)
    if limit is None:
        limit = len(order) * n
    require(0 < limit <= len(order) * n and limit % n == 0, "incomplete crossover")
    schedule = [
        (i, row, settings[(i + offset) % n])
        for i, row in enumerate(order[: limit // n])
        for offset in offsets
    ]
    trials = [x for p in results for x in read(p)]
    require(len(trials) == len(schedule), "missing or duplicate trial")
    # One acoustic verification per distinct waveform. Inputs at the
    # other tap sizes have already matched by full byte digest.
    distinct = [
        (row, delay) for row in order[: limit // n] for delay in [None, *delays]
    ]
    captures = [groups[40][row["offset"], delay] for row, delay in distinct]
    expected = dict(
        zip(
            [(r["offset"], d) for r, d in distinct],
            history(detector, distinct, captures),
            strict=True,
        )
    )
    arms = {k: [] for k in settings}
    for pos, ((i, row, arm), trial) in enumerate(zip(schedule, trials, strict=True)):
        tap, delay, spacing = arm
        require(
            (
                trial["index"],
                trial["attempt"],
                trial.get("tapMs", 40),
                trial["doneDelayMs"],
                trial["periodMs"],
            )
            == (i, pos, *arm),
            "wrong crossover order",
        )
        key = row["offset"], delay
        verify_input(row, delay, trial, *groups[tap][key], expected[key])
        if trial["timed"]:
            check_clock(trial)
        arms[arm].append(trial)
    summary = {}
    for (tap, delay, spacing), rows in arms.items():
        label = str(tap) if tap_sweep else str(delay or "auto")
        summary[label + "-" + str(spacing)] = metrics(rows)
        if tap_sweep:
            summary[label + "-" + str(spacing)]["microphonePackets"] = sum(
                x["microphonePackets"] for x in rows
            )
    comparisons = {}
    for tap, delay, spacing in settings:
        if spacing == 0:
            continue
        paced, fast = arms[tap, delay, 40], arms[tap, delay, 0]
        require(
            all(
                a["microphoneSha"] == b["microphoneSha"]
                and a["clipSha"] == b["clipSha"]
                for a, b in zip(paced, fast, strict=True)
            ),
            "paired inputs differ",
        )
        if tap_sweep and tap != 40:
            for pace in (40, 0):
                comparisons[f"{tap}-{pace}"] = compare_modes(
                    arms[40, None, pace], arms[tap, None, pace]
                )
        elif not tap_sweep:
            comparisons[str(delay)] = compare_modes(paced, fast)
    return {"arms": summary, "paired": comparisons}


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path)
    p.add_argument("capture", type=Path)
    p.add_argument("detector", type=Path)
    p.add_argument("results", type=Path, nargs="+")
    p.add_argument("--limit", type=int)
    p.add_argument("--tap-sweep", action="store_true")
    print(json.dumps(analyze(**vars(p.parse_args())), allow_nan=False))
