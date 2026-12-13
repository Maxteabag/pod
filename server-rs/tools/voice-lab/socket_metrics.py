"""Reconstruct the socket microphone and audit every listener and speaker clock."""

import argparse
import json
import re
from pathlib import Path

import numpy as np
from accuracy import aggregate, score
from timing_check import history, packets, verify_input
from transport import read, require


def has_provider_receipt(record, *, allow_receiver_only=False):
    fields = {"providerSha", "providerFrames", "providerWordFrames", "silentFrames"}
    present = fields.intersection(record)
    if not present and allow_receiver_only:
        return False
    require(present == fields, "incomplete provider receipt")
    require(
        isinstance(record["providerSha"], str)
        and re.fullmatch("[0-9a-f]{64}", record["providerSha"]) is not None,
        "invalid provider digest",
    )
    return True


def check_clock(record, *, allow_receiver_only=False):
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
    require(
        type(render.get("starts")) is int
        and render["starts"] >= 1
        and type(render.get("underruns")) is int
        and render["underruns"] >= 0,
        "invalid playback counters",
    )
    prefix = 0
    if has_provider_receipt(record, allow_receiver_only=allow_receiver_only):
        prefix = record["silentFrames"]
        require(
            type(prefix) is int
            and prefix in (0, 960)
            and type(record["providerFrames"]) is int
            and record["providerFrames"] == record["replyFrames"] + prefix,
            "missing source frames",
        )
        require(
            record["providerWordFrames"] == [x + prefix for x in record["wordFrames"]],
            "word shift",
        )
        if not prefix:
            require(record["providerSha"] == record["replySha"], "changed source hash")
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
    require(
        len(stamps) == (record["replyFrames"] + 959) // 960,
        "packet count does not cover the reply",
    )
    require(
        0 <= render["first"] <= render["last"] < record["replyFrames"],
        "word outside the reply",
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

    # The Swift clock returns only after pulling the entire reply. Check
    # the tail even when the first word would fit in a much shorter trace.
    # A partial pull or an empty quantum can only make completion later.
    quantum = 10_000_000
    frames = record["replyFrames"]

    def remaining(sample):
        return (frames - 1 - sample) // 240

    finish = record["returnedNs"]
    require(
        finish >= stamps[5][1] + remaining(0) * quantum
        and all(
            finish >= received + remaining(i * 960) * quantum
            for i, (_, received) in enumerate(stamps)
        ),
        "reply drained before the remaining packets could play",
    )
    blocks = (frames + 239) // 240
    for marker, time, block in [
        ("first", "firstNs", "firstBlock"),
        ("last", "throughNs", "throughBlock"),
    ]:
        later = remaining(render[marker])
        require(
            finish >= render[time] + later * quantum,
            "reply drained too soon after a word marker",
        )
        blocks = max(blocks, render[block] + 1 + later)
    require(
        finish >= render["beganNs"] + (blocks + render["lateQuanta"]) * quantum,
        "elapsed playback omits render stalls",
    )


def q(array):
    return np.percentile(array, [50, 95]).round(2).tolist() if array else []


def metrics(arm):
    replies = [x for x in arm if x["timed"]]
    matching = [x for x in replies if x["intentMatch"]]
    fast = [x for x in matching if x["throughWordMs"] < 700]
    return {
        **aggregate([score(x) for x in arm]),
        "receiverOnly": sum("providerSha" not in x for x in replies),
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


def analyze(
    source,
    capture,
    detector,
    results,
    limit,
    tap_sweep,
    provider_sweep,
    allow_receiver_only=False,
):
    from transport import digest

    detector = Path(detector).resolve(strict=True)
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
    if provider_sweep:
        settings = [
            (40, None, 40, "gpt-realtime-2.1"),
            (40, None, 0, "gpt-realtime-2.1"),
            (40, None, 40, "gemini-4-live"),
            (40, None, 0, "gemini-4-live"),
        ]
        delays = []
    else:
        settings = [(*item, "gpt-realtime-2.1") for item in settings]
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
        tap, delay, spacing, model = arm
        require(
            (
                trial["index"],
                trial["attempt"],
                trial.get("tapMs", 40),
                trial["doneDelayMs"],
                trial["periodMs"],
                trial.get("model", None if provider_sweep else "gpt-realtime-2.1"),
            )
            == (i, pos, *arm),
            "wrong crossover order",
        )
        key = row["offset"], delay
        verify_input(row, delay, trial, *groups[tap][key], expected[key])
        if trial["timed"]:
            check_clock(trial, allow_receiver_only=allow_receiver_only)
        arms[arm].append(trial)
    summary = {}
    for (tap, delay, spacing, model), rows in arms.items():
        label = str(tap) if tap_sweep else str(delay or "auto")
        if provider_sweep:
            label = model
        summary[label + "-" + str(spacing)] = metrics(rows)
        if tap_sweep:
            summary[label + "-" + str(spacing)]["microphonePackets"] = sum(
                x["microphonePackets"] for x in rows
            )
    comparisons = {}
    for tap, delay, spacing, model in settings:
        if spacing == 0:
            continue
        paced, fast = arms[tap, delay, 40, model], arms[tap, delay, 0, model]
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
                    arms[40, None, pace, model], arms[tap, None, pace, model]
                )
        elif provider_sweep:
            comparisons[model] = compare_modes(paced, fast)
        elif not tap_sweep:
            comparisons[str(delay)] = compare_modes(paced, fast)
    if provider_sweep:
        for interval in (40, 0):
            gpt = arms[40, None, interval, "gpt-realtime-2.1"]
            gemini = arms[40, None, interval, "gemini-4-live"]
            require(
                all(
                    x["microphoneSha"] == y["microphoneSha"]
                    for x, y in zip(gpt, gemini, strict=True)
                ),
                "profile input changed",
            )
            comparisons[f"protocol-{interval}"] = compare_modes(gpt, gemini)
    return {"arms": summary, "paired": comparisons}


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path)
    p.add_argument("capture", type=Path)
    p.add_argument("detector", type=Path)
    p.add_argument("results", type=Path, nargs="+")
    p.add_argument("--limit", type=int)
    p.add_argument(
        "--allow-receiver-only",
        action="store_true",
        help="Count older replies without any provider fields as receiver-only.",
    )
    study = p.add_mutually_exclusive_group()
    study.add_argument("--tap-sweep", action="store_true")
    study.add_argument(
        "--provider-sweep",
        action="store_true",
        help="Compare the two personal paths with identical local test peers.",
    )
    print(json.dumps(analyze(**vars(p.parse_args())), allow_nan=False))
