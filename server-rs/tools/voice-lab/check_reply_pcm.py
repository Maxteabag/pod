"""Regenerate one local socket trial file and verify every rendered sample.

Run once per uninterrupted worker invocation in a fresh Python process.
The offline synthesizer can carry state across voices. No submitted words
or generated samples need to be stored in this audit's output.
"""

import argparse
import hashlib
import json
import sys
from pathlib import Path

import numpy as np
from accuracy import words
from conversation import ResponseVoice
from scipy.signal import resample_poly
from socket_metrics import check_clock, has_provider_receipt
from transport import read, require

RATE = 24000
PACKET = 960


def digest(pcm):
    return hashlib.sha256(pcm.tobytes()).hexdigest()


def reconstruct(voice, row, *, allow_receiver_only=False):
    provider = has_provider_receipt(row, allow_receiver_only=allow_receiver_only)
    voice.words = []
    voice.speak.cache_clear()
    name = "nb" if row.get("decodedLanguage") == "no" else "en"
    voice.speak(name, row["reply"], 165, 48)
    require(voice.words[:2] == row["wordMarkersMs"], "different first-word boundary")
    samples = resample_poly(np.concatenate(voice.parts).astype(float), RATE, voice.rate)
    require(np.isfinite(samples).all(), "bad synthesis")
    source = np.clip(np.rint(samples), -32768, 32767).astype("<i2")
    skipped = PACKET if not np.any(source[:PACKET]) else 0
    require(skipped == row.get("silentFrames", 0), "wrong suppressed packet count")
    heard = source[skipped:]
    if provider:
        require(
            digest(source) == row["providerSha"]
            and len(source) == row["providerFrames"],
            "waveform differs from recorded provider",
        )
    require(
        digest(heard) == row["replySha"] and len(heard) == row["replyFrames"],
        "waveform differs from recorded renderer",
    )
    level = np.abs(source.astype(np.int32))
    threshold = int(level.max() * 0.012)
    start = round(voice.words[0] * RATE / 1000)
    end = round(voice.words[1] * RATE / 1000) if len(voice.words) > 1 else len(source)
    audible = np.flatnonzero(level[start:end] > threshold)
    require(len(audible), "no first word")
    limits = [start + int(j) - skipped for j in (audible[0], audible[-1])]
    require(row["wordFrames"] == limits, "different audible word samples")
    return heard, threshold


def audit(results, export=None, attempt=None, allow_receiver_only=False):
    require(
        (attempt is None) == (export is None), "export needs an attempt and an output"
    )
    if export:
        require(not export.exists(), "select a fresh PCM file")
    rows = read(results)
    require(rows, "no attempts")
    batch = rows[0]["mode"] == "batch"
    voice = ResponseVoice()
    for lang, warmup in [("en", "Ready."), ("nb", "Klar.")][: 2 if batch else 1]:
        voice.words = []
        voice.speak(lang, warmup, 165, 48)
    stats = {
        "attempts": len(rows),
        "replies": 0,
        "providerVerified": 0,
        "receiverOnly": 0,
        "withWords": 0,
        "frames": 0,
        "underruns": 0,
        "restarts": 0,
    }
    selected = None
    for index, row in enumerate(rows, rows[0]["attempt"]):
        require(
            row["attempt"] == index and (row["mode"] == "batch") == batch,
            "changed order or warmup",
        )
        if not row["timed"]:
            require(
                not row.get("replyPackets") and not row.get("reply"),
                "audio on an untimed reply",
            )
            continue
        try:
            check_clock(row, allow_receiver_only=allow_receiver_only)
            heard, threshold = reconstruct(
                voice, row, allow_receiver_only=allow_receiver_only
            )
        except ValueError as error:
            raise ValueError(f"attempt {index}: {error}") from error
        stats["replies"] += 1
        stats["providerVerified" if "providerSha" in row else "receiverOnly"] += 1
        stats["withWords"] += int(bool(words(row["recognized"])))
        stats["frames"] += len(heard)
        stats["underruns"] += row["render"]["underruns"]
        stats["restarts"] += max(0, row["render"]["starts"] - 1)
        if index == attempt:
            selected = heard
            stats["audibleThreshold"] = threshold
            stats["selectedSha"] = digest(heard)
    if export:
        require(selected is not None, "attempt did not produce a verified reply")
        with export.open("xb") as f:
            f.write(selected.tobytes())
    return stats


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    parser.add_argument("--attempt", type=int)
    parser.add_argument("--export", type=Path)
    parser.add_argument(
        "--allow-receiver-only",
        action="store_true",
        help="Audit only the rendered samples when a legacy reply lacks all provider fields.",
    )
    opts = parser.parse_args()
    if not __debug__:
        sys.exit("run with normal invariant checking")
    print(json.dumps(audit(**vars(opts)), allow_nan=False))
