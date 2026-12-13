"""Paced automatic turns through isolated personal peers in three language groups."""

import argparse
import hashlib
import json
import subprocess
import sys
from collections import Counter
from pathlib import Path

import numpy as np
from accuracy import score
from conversation import inputs, turn
from fixtures import RATE
from socket_metrics import check_clock, metrics, q
from timing_check import history, packets, verify_input
from transport import read, require

MODELS = ("gpt-realtime-2.1", "gemini-4-live")
LANGUAGES = ("nb", "en", "mix")


def schedule(rows):
    counts = Counter()
    result = []
    for i, row in enumerate(rows):
        lang = row["language"]
        order = MODELS[::-1] if counts[lang] % 2 else MODELS
        result.extend((i, row, model) for model in order)
        counts[lang] += 1
    require(counts == Counter(dict.fromkeys(LANGUAGES, 64)), "wrong language balance")
    return result


def transcribe(process, audio):
    process.stdin.write(f"{len(audio)}\n".encode() + audio.tobytes())
    process.stdin.flush()
    message = json.loads(process.stdout.readline())
    require(set(message) == {"text", "language"}, "unexpected recognition result")
    return message


def trial(decoder, row, mic, detector, synth, session):
    # Digest every chunk from the acoustic onset buffer. The recognizer
    # sees the same PCM only after a complete eligible end.
    digest = hashlib.sha256()
    detected = None

    def recognize(clip):
        nonlocal detected
        require(
            hashlib.sha256(clip).digest() == digest.digest(), "changed decoder input"
        )
        result = transcribe(decoder, clip)
        detected = result["language"]
        return result

    data = turn(detector, row, mic, recognize, synth, digest.update, session)
    return dict(
        data, mode="batch", decodedLanguage=detected, clipSha=digest.hexdigest()
    )


def run(args):
    from socket_trial import LiveVoice, Paired
    from turn_exchange import Capture

    audio, rows = inputs(args.source)
    plan = schedule(rows)
    end = len(plan) if args.limit is None else args.offset + args.limit
    require(0 <= args.offset < end <= len(plan), "invalid trial range")
    capture = Capture(args.source, args.capture, 48000, [])
    pipes = {"stdin": subprocess.PIPE, "stdout": subprocess.PIPE}
    with (
        subprocess.Popen(
            [args.worker, args.host, args.peers, args.image], **pipes
        ) as peer,
        subprocess.Popen([args.speaker], **pipes) as player,
        subprocess.Popen(
            [args.python, Path(__file__).with_name("recognize.py")], **pipes
        ) as decoder,
    ):
        require(json.loads(peer.stdout.readline()) == "ready", "Host unavailable")
        require(player.stdout.readline() == b"ready\n", "speaker unavailable")
        require(decoder.stdout.readline() == b"ready\n", "decoder unavailable")
        # A quiet warmup is excluded from the measured trials. Do not
        # assume a generative recognizer always returns an empty string.
        warm = transcribe(decoder, np.zeros(RATE, dtype="<f4"))
        print("silence produced text", bool(warm["text"].strip()), file=sys.stderr)
        synth = LiveVoice(player)
        synth.pace = 40
        synth.words = []
        synth.speak("en", "Ready.", 165, 48)
        synth.words = []
        synth.speak("nb", "Klar.", 165, 48)
        for attempt in range(args.offset, end):
            i, row, model = plan[attempt]
            print(f"measuring {attempt} of {len(plan)}", file=sys.stderr, flush=True)
            session = Paired(peer, *capture.packets[row["offset"], None], profile=model)
            synth.session = session
            start = row["offset"] // 8
            mic = audio[start : start + row["samples"], 0]
            result = trial(decoder, row, mic, args.detector, synth, session)
            record = dict(
                **result,
                **session.close(),
                index=i,
                attempt=attempt,
                periodMs=40,
                tapMs=40,
                model=model,
                doneDelayMs=None,
            )
            print(
                json.dumps(record, allow_nan=False, separators=(",", ":")), flush=True
            )
        for child in (decoder, player, peer):
            child.stdin.close()
            require(child.wait(timeout=60) == 0, "worker failed")


def audit(args):
    rows, captures = packets(args.source, args.capture, 48000, [], multilingual=True)
    limit = args.limit if args.limit is not None else 2 * len(rows)
    require(0 < limit <= 384 and limit % 2 == 0, "expected complete pairs")
    rows = rows[: limit // 2]
    signals = [captures[row["offset"], None] for row in rows]
    edges = list(history(args.detector, [(r, None) for r in rows], signals))
    data = [r for p in args.results for r in read(p)]
    require(len(data) == limit, "duplicate or missing trial")
    counts = Counter()
    for i, (row, signal, trace) in enumerate(zip(rows, signals, edges, strict=True)):
        a, b = data[2 * i : 2 * i + 2]
        counts[row["language"]] += 1
        first = "gpt-realtime-2.1" if counts[row["language"]] % 2 else "gemini-4-live"
        require(
            a["model"] == first and {a["model"], b["model"]} == set(MODELS),
            "invalid profile order",
        )
        for j, result in enumerate((a, b)):
            require(
                result["attempt"] == 2 * i + j
                and result["index"] == i
                and result["tapMs"] == result["periodMs"] == 40
                and result["mode"] == "batch"
                and result["doneDelayMs"] is None,
                "mislabelled condition",
            )
            verify_input(row, None, result, *signal, trace, multilingual=True)
            require(
                bool(result["decodedLanguage"]) == result["validEndpoint"],
                "decoder language without matching acoustic input",
            )
            if result["timed"]:
                check_clock(result)
        require(
            all(
                a[k] == b[k]
                for k in ("microphoneSha", "clipSha", "dspEndMs", "validEndpoint")
            ),
            "different captured input",
        )
    out = {}
    for model in MODELS:
        out[model] = {}
        for lang in LANGUAGES:
            arm = [r for r in data if r["model"] == model and r["language"] == lang]
            if not arm:
                continue
            timed = [r for r in arm if r["timed"]]
            exact = [r for r in timed if score(r)["exact"]]
            out[model][lang] = dict(
                **metrics(arm),
                valid=sum(x["validEndpoint"] for x in arm),
                anyUnder700=sum(x["throughWordMs"] < 700 for x in timed),
                exactWordUnder700=sum(x["throughWordMs"] < 700 for x in exact),
                exactWordMs=q([x["throughWordMs"] for x in exact]),
                recognizedLanguages=dict(Counter(x["decodedLanguage"] for x in timed)),
                supported=lang != "mix",
            )
    print(json.dumps(out, allow_nan=False))


if __name__ == "__main__":
    cmd = argparse.ArgumentParser(description=__doc__)
    modes = cmd.add_subparsers(dest="study", required=True)
    capture = modes.add_parser("run")
    check = modes.add_parser("audit")
    for sub in (capture, check):
        for name in ["source", "capture", "detector"]:
            sub.add_argument(name, type=Path)
        sub.add_argument("--limit", type=int)
    for name in ["worker", "host", "peers", "image", "speaker", "python"]:
        capture.add_argument(name)
    capture.add_argument("--offset", type=int, default=0)
    check.add_argument("results", nargs="+", type=Path)
    args = cmd.parse_args()
    args.detector = args.detector.resolve(strict=True)
    (run if args.study == "run" else audit)(args)
