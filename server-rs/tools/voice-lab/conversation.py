"""Paced offline turn loop. Speech recognition, rule-based reply, TTS, PCM sink."""

import argparse
import ctypes
import json
import subprocess
import time
from pathlib import Path

import numpy as np
from fixtures import FRAME, RATE, Synth


def answer(text, language):
    lower = text.lower()
    if "stop" in lower or "stopp" in lower:
        return "Stopped." if language != "no" else "Stoppet."
    if "read" in lower or "les" in lower:
        return "No new messages." if language != "no" else "Ingen nye meldinger."
    if "rain" in lower or "regn" in lower:
        return (
            "I cannot check the weather offline."
            if language != "no"
            else "Jeg er frakoblet."
        )
    return "Please repeat that." if language != "no" else "Kan du gjenta det?"


class _Event(ctypes.Structure):
    """Layout of espeak_EVENT including the final eight-byte ID union."""

    _fields_ = [
        ("kind", ctypes.c_int),
        ("id", ctypes.c_uint),
        ("position", ctypes.c_int),
        ("length", ctypes.c_int),
        ("ms", ctypes.c_int),
        ("sample", ctypes.c_int),
        ("context", ctypes.c_void_p),
        ("event_id", ctypes.c_uint64),
    ]


class ResponseVoice(Synth):
    """Require speech energy in the first word and pace through its end."""

    def collect(self, data, n, events):
        if events:
            items = ctypes.cast(events, ctypes.POINTER(_Event))
            i = 0
            while items[i].kind:
                event = items[i]
                if event.kind == 1:  # WORD
                    self.words.append(event.ms)
                i += 1
        return super().collect(data, n, events)

    def render(self, language, reply, clock, actual_end, recognized):
        self.words = []
        self.speak.cache_clear()
        self.speak("nb" if language == "no" else "en", reply, 165, 48)
        raw = np.concatenate(self.parts).astype(float)
        rendered = clock()
        threshold = 0.012 * np.max(np.abs(raw))
        if not self.words:
            raise ValueError("no word markers")
        first = round(self.words[0] * self.rate / 1000)
        # A second word marks the limit of the first. Ignore trailing
        # silence for a single word and pauses between consecutive words.
        limit = (
            round(self.words[1] * self.rate / 1000) if len(self.words) > 1 else len(raw)
        )
        audible = np.flatnonzero(np.abs(raw[first:limit]) > threshold)
        if not len(audible):
            raise ValueError("silent first word")
        onset, last = first + audible[0], first + audible[-1]
        frame = int(0.02 * self.rate)
        heard = None
        for i in range(0, len(raw), frame):
            end = min(i + frame, len(raw))
            time.sleep((end - i) / self.rate)
            now = clock() - actual_end
            if heard is None and end > onset:
                heard = now
            if end > last:
                return {
                    "timed": True,
                    "synthesisMs": round(rendered - recognized, 1),
                    "firstMs": round(heard, 1),
                    "throughWordMs": round(now, 1),
                    "wordMarkersMs": self.words[:2],
                }
        raise RuntimeError("incomplete synthesized reply")


def turn(binary, row, mic, recognize, synth, stream=None, exchange=None):
    with subprocess.Popen(
        [binary, "--stream"], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as vad:

        def push(data):
            vad.stdin.write(data)
            vad.stdin.flush()
            code = vad.stdout.read(1)
            if code not in (b"\0", b"\1", b"\2"):
                raise RuntimeError("detector closed early")
            return code[0]

        if push(bytes(4 * FRAME)):
            raise RuntimeError("invalid initial state")
        received = np.empty_like(mic, order="C") if exchange else mic
        start = time.monotonic_ns()

        def clock():
            return (time.monotonic_ns() - start) / 1e6

        on = endpoint = None
        max_lag = 0.0
        for i in range(0, len(mic), FRAME):
            due = (i + FRAME) * 1000 / RATE
            time.sleep(max(0.0, due - clock()) / 1000)
            max_lag = max(max_lag, clock() - due)
            packet = slice(i, i + FRAME)
            if exchange:
                received[packet] = exchange.microphone(mic[packet], clock)
            edge = push(received[packet].tobytes())
            if edge == 1:
                if exchange:
                    exchange.start_speech(int(due))
                on = due
                begin = max(0, i + FRAME - RATE)
                if stream is not None:
                    stream(received[begin : i + FRAME])
            elif on is not None and stream is not None:
                stream(received[packet])
            if edge == 2 or (exchange and exchange.done_due(due)):
                if exchange:
                    exchange.end_speech(int(due), manual=edge != 2)
                endpoint = due
                break
        triggered = clock()
        vad.stdin.close()
        if vad.wait():
            raise RuntimeError("detector failed")
    actual_end = row["end"] / 16
    valid = (
        on is not None
        and row["start"] / 16 < on <= actual_end
        and endpoint is not None
        and endpoint >= actual_end
    )
    result = {
        "seed": row["seed"],
        "phrase": row["phrase"],
        "snr": row["snr"],
        "language": row["language"],
        "noise": row["noise"],
        "timed": False,
        "validEndpoint": valid,
        "intentMatch": False,
        "maxLagMs": round(max_lag, 1),
        "endpointMs": None if endpoint is None else round(triggered - actual_end, 1),
    }
    if not valid:
        return result
    # No label trimming. Include one second of preroll and the actual VAD tail.
    transcript = recognize(received[begin : i + FRAME])
    recognized = clock()
    if not transcript["text"].strip():
        return dict(result, empty=True)
    if exchange:
        exchange.transcript(transcript["text"])
    reply = answer(**transcript)
    # Command recognition and audio availability are separate. Unknown or
    # unsupported commands never count as a successful task.
    intent = (
        "stop"
        if reply in ("Stopped.", "Stoppet.")
        else "read"
        if reply in ("No new messages.", "Ingen nye meldinger.")
        else "weather"
        if reply in ("I cannot check the weather offline.", "Jeg er frakoblet.")
        else "repeat"
    )
    expected = {
        0: "read",
        1: "read",
        4: "stop",
        5: "read",
        6: "stop",
        7: "weather",
    }.get(row["phrase"])
    result.update(
        intent=intent,
        expected=expected,
        intentMatch=intent == expected,
        generic=intent == "repeat",
    )
    return dict(
        result,
        asrMs=round(recognized - triggered, 1),
        recognized=transcript["text"],
        reply=reply,
        **synth.render(transcript["language"], reply, clock, actual_end, recognized),
    )


def inputs(root):
    rows = [
        json.loads(line) for line in (root / "cases.jsonl").read_text().splitlines()
    ]
    data = np.memmap(root / "audio.f32", mode="r", dtype="<f4").reshape(-1, 2)
    selected = [
        r
        for r in rows
        if r["speech"]
        and r["noise"] in ("clean", "cabin", "rain", "wind", "road", "click")
        and r["snr"] in (None, 0, 10, 20)
    ]
    np.random.default_rng(71).shuffle(selected)
    return data, selected


def main(root, binary, recognizer, limit):
    data, selected = inputs(root)
    synth = ResponseVoice()
    with subprocess.Popen(
        [recognizer, Path(__file__).with_name("recognize.py")],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
    ) as worker:
        if worker.stdout.readline().strip() != b"ready":
            raise RuntimeError("recognizer startup failed")

        def recognize(clip):
            worker.stdin.write(f"{len(clip)}\n".encode() + clip.tobytes())
            worker.stdin.flush()
            return json.loads(worker.stdout.readline())

        for row in selected[:limit]:
            begin = row["offset"] // 8
            print(
                json.dumps(
                    turn(
                        binary,
                        row,
                        data[begin : begin + row["samples"], 0],
                        recognize,
                        synth,
                    )
                ),
                flush=True,
            )
        worker.stdin.close()
        if worker.wait():
            raise RuntimeError("recognizer failed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("binary")
    parser.add_argument("recognizer")
    parser.add_argument("--limit", type=int)
    main(**vars(parser.parse_args()))
