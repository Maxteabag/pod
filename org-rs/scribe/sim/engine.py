"""Stands for a speech engine. It knows the lines of the simulated callers by their sound and
answers their exact words, so that a test can compare every letter. What it does not know it
answers with a question mark. It never writes down what it heard."""
import email
import io
import json
import pathlib
import sys
import threading
import wave
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import numpy as np
import soundfile

RATE = 16_000
HOP = 160
STEP = 4
BANDS = 26
# How alike two sounds have to be, and how much of a line has to be there.
ALIKE = 0.6
ENOUGH = 60


def bands() -> np.ndarray:
    """Which part of the spectrum goes into which band, narrower where speech has more to say."""
    def mel(hz: float) -> float:
        return 2595 * np.log10(1 + hz / 700)

    edges = np.linspace(mel(120), mel(7000), BANDS + 2)
    edges = 700 * (10 ** (edges / 2595) - 1)
    hz = np.arange(257) * RATE / 512
    rows = []
    for low, middle, high in zip(edges, edges[1:], edges[2:]):
        rows.append(np.clip(np.minimum((hz - low) / (middle - low), (high - hz) / (high - middle)), 0, None))
    return np.array(rows).T


WEIGHTS = bands()
WINDOW = np.hanning(400)


def seen(sound: np.ndarray) -> np.ndarray:
    """What a sound looks like, a hundred times a second."""
    if len(sound) < 400:
        sound = np.pad(sound, (0, 400 - len(sound)))
    frames = np.lib.stride_tricks.sliding_window_view(sound, 400)[::HOP] * WINDOW
    power = np.abs(np.fft.rfft(frames, 512)) ** 2
    return np.log(power @ WEIGHTS + 1e-3)


def alike(one: np.ndarray, other: np.ndarray) -> float:
    one, other = one - one.mean(axis=0), other - other.mean(axis=0)
    size = np.sqrt((one**2).sum() * (other**2).sum())
    return float((one * other).sum() / size) if size > 0 else 0.0


def find(line: np.ndarray, heard: np.ndarray) -> tuple[float, int]:
    """How well a line fits best, and where it begins then. It may stick out at either end."""
    best = (0.0, 0)

    def at(place: int) -> float:
        start, end = max(place, 0), min(place + len(line), len(heard))
        if end - start < min(ENOUGH, len(line)):
            return 0.0
        return alike(line[start - place : end - place], heard[start:end])

    for place in range(ENOUGH - len(line), len(heard) - ENOUGH + 1, STEP):
        best = max(best, (at(place), place))
    for place in range(best[1] - STEP + 1, best[1] + STEP):
        best = max(best, (at(place), place))
    return best


class Engine:
    def __init__(self, speech: pathlib.Path):
        lines = json.loads((speech / "speech.json").read_text())["lines"]
        self.lines = {}
        # The Norwegian ones are for real engines.
        for name, line in ((name, line) for name, line in lines.items() if line["language"] == "en"):
            sound, rate = soundfile.read(speech / f"{name}.flac", dtype="float32")
            assert rate == RATE
            self.lines[name] = (line["text"], seen(sound))
        self.lock = threading.Lock()
        self.asked = []

    def hear(self, sound: np.ndarray) -> list[dict]:
        heard = seen(sound)
        found = []
        for name, (text, line) in self.lines.items():
            score, place = find(line, heard)
            if score >= ALIKE:
                found.append((score, place, name, text, len(line)))
        said = []
        for score, place, name, text, length in sorted(found, reverse=True):
            start, end = max(place, 0), min(place + length, len(heard))
            if any(min(end, two["to"]) - max(start, two["from"]) > 30 for two in said):
                continue
            words = text.split()
            # Whoever heard half of it knows half of the words.
            first = round(len(words) * (start - place) / length)
            last = round(len(words) * (end - place) / length)
            said.append({"from": start, "to": end, "line": name, "score": round(score, 3),
                         "text": " ".join(words[first:last])})
        said.sort(key=lambda one: one["from"])
        with self.lock:
            self.asked.append({"ms": len(sound) * 1000 // RATE,
                               "lines": [(one["line"], one["score"]) for one in said]})
        return said or [{"from": 0, "to": len(heard), "text": "?"}]


class Asked(BaseHTTPRequestHandler):
    engine: Engine
    protocol_version = "HTTP/1.1"

    def answer(self, status: int, body: object) -> None:
        body = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        with self.engine.lock:
            self.answer(200, self.engine.asked)

    def do_POST(self) -> None:
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path != "/v1/audio/transcriptions":
            return self.answer(404, {"error": "not_found"})
        head = f"Content-Type: {self.headers['Content-Type']}\r\n\r\n".encode()
        parts = email.message_from_bytes(head + body).get_payload()
        fields = {part.get_param("name", header="content-disposition"): part for part in parts}
        with wave.open(io.BytesIO(fields["file"].get_payload(decode=True))) as file:
            assert (file.getframerate(), file.getnchannels(), file.getsampwidth()) == (RATE, 1, 2)
            sound = np.frombuffer(file.readframes(file.getnframes()), dtype="<i2") / 32768
        said = self.engine.hear(sound.astype(np.float32))
        self.answer(200, {
            "task": "transcribe",
            "language": "english",
            "duration": len(sound) / RATE,
            "text": " ".join(one["text"] for one in said),
            "segments": [{"id": place, "start": one["from"] / 100, "end": one["to"] / 100, "text": f" {one['text']}"}
                         for place, one in enumerate(said)],
        })

    def log_message(self, *_: object) -> None:
        pass


if __name__ == "__main__":
    Asked.engine = Engine(pathlib.Path(sys.argv[1]))
    ThreadingHTTPServer(("0.0.0.0", 8080), Asked).serve_forever()
