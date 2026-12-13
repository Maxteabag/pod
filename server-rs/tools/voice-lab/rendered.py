"""Paced microphone, streaming English recognition, synthesis and Swift rendering.

Use the same 24 kHz synthetic reply in two independent instances of the app's
portable audio renderer. Neither path uses an audio device or a cloud model.
"""

import argparse
import hashlib
import json
import struct
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from queue import SimpleQueue

import numpy as np
import vosk
from conversation import ResponseVoice, inputs
from fixtures import RATE
from overlap import decode, trial
from scipy.signal import resample_poly

OUTPUT_RATE = 24_000


class RingVoice(ResponseVoice):
    def __init__(self, worker):
        super().__init__()
        self.worker = worker

    def compare(self, audio, first, limit, clock, actual_end):
        threshold = int(0.012 * np.max(np.abs(audio.astype(np.int32))))
        audible = np.flatnonzero(
            np.abs(audio[first:limit].astype(np.int32)) > threshold
        )
        if not len(audible):
            raise ValueError("first word has no audible frames")
        expected = (int(audible[0]) + first, int(audible[-1]) + first)
        request = (
            struct.pack("<4I", len(audio), first, limit, threshold) + audio.tobytes()
        )
        before = time.monotonic_ns()
        offset = clock() - actual_end
        self.worker.stdin.write(request)
        self.worker.stdin.flush()
        result = json.loads(self.worker.stdout.readline())
        after = time.monotonic_ns()
        started = result["beganNs"]
        if not before <= started <= after:
            raise RuntimeError("the source and speaker must share one monotonic clock")

        def elapsed(tick):
            return round(offset + (tick - before) / 1e6, 1)

        def duration(mode):
            out = result[mode]
            if not (
                out["framesPlayed"] == len(audio)
                and (out["first"], out["last"]) == expected
                and started <= out["firstNs"] <= out["throughNs"] <= after
            ):
                raise ValueError(f"speaker mismatch for {mode}")
            return {
                "firstMs": elapsed(out["firstNs"]),
                "throughWordMs": elapsed(out["throughNs"]),
                "firstBlock": out["firstBlock"],
                "throughBlock": out["throughBlock"],
                "deferred": out["deferred"],
                "underruns": out["underruns"],
                "starts": out["starts"],
            }

        return {
            "timed": True,
            "burst": duration("burst"),
            "paced": duration("paced"),
            "submitMs": round((started - before) / 1e6, 1),
            "maxRenderLagMs": round(result["maxLagNs"] / 1e6, 1),
            "lateQuanta": result["lateQuanta"],
            "replyFrames": len(audio),
            "wordFrames": expected,
            "replySha": hashlib.sha256(audio.tobytes()).hexdigest(),
        }

    def render(self, language, reply, clock, actual_end, recognized):
        self.words = []
        self.speak.cache_clear()
        self.speak("nb" if language == "no" else "en", reply, 165, 48)
        samples = resample_poly(
            np.concatenate(self.parts).astype(float), OUTPUT_RATE, self.rate
        )
        if not self.words or not np.isfinite(samples).all():
            raise ValueError("invalid speech synthesis")
        pcm = np.rint(samples).clip(-32768, 32767).astype("<i2")
        first = round(self.words[0] * OUTPUT_RATE / 1000)
        limit = (
            min(len(pcm), round(self.words[1] * OUTPUT_RATE / 1000))
            if len(self.words) > 1
            else len(pcm)
        )
        synthesis = round(clock() - recognized, 1)
        return {
            **self.compare(pcm, first, limit, clock, actual_end),
            "synthesisMs": synthesis,
            "wordMarkersMs": self.words[:2],
        }


def run(root, binary, model_path, speaker, limit, control):
    with subprocess.Popen(
        [speaker], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as worker:
        if worker.stdout.readline().strip() != b"ready":
            raise RuntimeError("speaker startup failed")
        voice = RingVoice(worker)
        # Warm the duplex pipe and check a partial final packet. A separate
        # tone outside the first word must not change its measured end.
        begin = time.monotonic_ns()

        def clock():
            return (time.monotonic_ns() - begin) / 1e6

        pcm = np.zeros(9_913, dtype="<i2")
        pcm[1211:3511] = 5_000
        pcm[9001:] = -7_000
        result = voice.compare(pcm, 800, 4_500, clock, clock())
        if result["wordFrames"] != (1211, 3510):
            raise ValueError("word markers crossed the second tone")
        print("control", json.dumps(result), file=sys.stderr, flush=True)
        # Seven packets ensure the normal threshold, rather than a short
        # stream's end signal, is what starts paced playback.
        onset = voice.compare(np.full(6720, 4000, dtype="<i2"), 0, 6720, clock, clock())
        if (onset["burst"]["firstBlock"], onset["paced"]["firstBlock"]) != (0, 20):
            raise ValueError("the production 240 ms pre-roll did not hold")
        print("pre-roll", json.dumps(onset), file=sys.stderr, flush=True)
        if not control:
            data, rows = inputs(root)
            selected = [r for r in rows if r["language"] == "en"][:limit]
            if not selected:
                raise ValueError("No English cases selected")
            vosk.SetLogLevel(-1)
            model = vosk.Model(str(model_path))
            with ThreadPoolExecutor(max_workers=1) as pool:
                warm = SimpleQueue()
                warm.put(np.zeros(RATE, dtype="<f4"))
                warm.put(None)
                _, words = pool.submit(
                    decode, vosk.KaldiRecognizer(model, RATE), warm
                ).result()
                if words:
                    raise RuntimeError("unexpected words on silence")
                voice.render("en", "Ready.", clock, 0, clock())
                for row in selected:
                    start = row["offset"] // 8
                    mic = data[start : start + row["samples"], 0]
                    out = trial(model, pool, binary, row, mic, voice, "stream")
                    print(json.dumps(out), flush=True)
        worker.stdin.close()
        if worker.wait():
            raise RuntimeError("speech worker failed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("binary")
    parser.add_argument("model_path", type=Path)
    parser.add_argument("speaker")
    parser.add_argument("--limit", type=int)
    parser.add_argument("--control", action="store_true")
    run(**vars(parser.parse_args()))
