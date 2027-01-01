"""Stands for a speech engine. It knows the lines of the simulated callers by their sound and
answers their exact words, so that a test can compare every letter. What it does not know it
answers with a question mark. It never writes down what it heard."""
import collections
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
WINDOW = np.hanning(400)
BANDS = 26
# A line is looked for in pieces of a good half of a second, each of which begins in the middle of the
# one before. Where the network or a phone stands still for a moment, a line is torn apart, and what
# comes late is played a little faster, but most of the pieces are as they were.
PIECE = 8_880
# How far off the place may be at which a piece looks as if it were there.
OFF = 480
# How alike two sounds have to be for the one to be the other. In calls most pieces that are there come
# to 0.8 and more, and those of other lines hardly ever to 0.5.
ALIKE = 0.6
# How much of a line has to be there, how much in a row may be missing, and by how much it may be
# shorter than it was. Where more of it is lost, it is not known, and a test sees that.
ENOUGH = 0.5
HOLE = 1.0 * RATE
SHORTER = 0.5 * RATE
# So much fits a piece with all the places where it may be.
SIZE = 10_240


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


def seen(sound: np.ndarray) -> np.ndarray:
    """What a sound looks like, a hundred times a second."""
    frames = np.lib.stride_tricks.sliding_window_view(sound, len(WINDOW))[::HOP] * WINDOW
    power = np.abs(np.fft.rfft(frames, 512)) ** 2
    return np.log(power @ WEIGHTS + 1e-3)


def looks(sound: np.ndarray) -> np.ndarray:
    """What it looks like from each place on, for as long as a piece is. Each is one row, in which
    only the changes count and not how loud it is."""
    size = (PIECE - len(WINDOW)) // HOP + 1
    rows = np.lib.stride_tricks.sliding_window_view(seen(sound), size, axis=0)
    rows = (rows - rows.mean(axis=2, keepdims=True)).reshape(len(rows), -1)
    return (rows / np.maximum(np.linalg.norm(rows, axis=1, keepdims=True), 1e-9)).astype(np.float32)


class Lines:
    """The known lines, in pieces."""

    def __init__(self, lines: dict[str, tuple[str, np.ndarray]]):
        self.texts = {name: (text, len(sound)) for name, (text, sound) in lines.items()}
        # Of each piece, which line it is from and where it begins there.
        self.places, sounds = [], []
        for name, (_, sound) in lines.items():
            last = len(sound) - PIECE
            for place in [*range(0, last, PIECE // 2), last]:
                self.places.append((name, place))
                sounds.append(sound[place : place + PIECE])
        self.looks = np.concatenate([looks(sound) for sound in sounds])
        self.loud = np.array([np.sqrt((sound**2).sum()) for sound in sounds])
        self.waves = np.conj(np.fft.rfft(np.array(sounds), SIZE))

    def found(self, sound: np.ndarray) -> list[tuple[str, int, int, float]]:
        """For each piece: its line, where it begins there and where in this sound, and how alike the
        two are there. Where it may be is seen at a glance. Whether it is, its waves say: those of
        other words are never the same, however alike they look."""
        places = (looks(sound) @ self.looks.T).argmax(axis=0) * HOP
        sound = np.pad(sound, OFF)
        squares = np.concatenate([[0.0], np.cumsum(sound.astype(np.float64) ** 2)])
        # From here on a piece may begin.
        starts = places[:, None] + np.arange(2 * OFF + 1)
        heard = sound[places[:, None] + np.arange(PIECE + 2 * OFF)]
        both = np.fft.irfft(np.fft.rfft(heard, SIZE) * self.waves, SIZE)[:, : 2 * OFF + 1]
        loud = np.sqrt(squares[starts + PIECE] - squares[starts])
        # What is nearly silent is like nothing.
        alike = both / (np.maximum(loud, 0.1 * self.loud[:, None]) * self.loud[:, None])
        best = alike.argmax(axis=1)
        return [(name, own, int(place + off - OFF), float(row[off]))
                for (name, own), place, off, row in zip(self.places, places, best, alike)]


class Engine:
    def __init__(self, speech: pathlib.Path):
        lines = json.loads((speech / "speech.json").read_text())["lines"]
        sounds = {}
        # The Norwegian ones are for real engines.
        for name, line in ((name, line) for name, line in lines.items() if line["language"] == "en"):
            sound, rate = soundfile.read(speech / f"{name}.flac", dtype="float32")
            assert rate == RATE
            sounds[name] = (line["text"], sound)
        self.lines = Lines(sounds)
        self.lock = threading.Lock()
        self.asked = []

    def part_of(self, name: str, pieces: list[tuple[int, int, float]], size: int) -> dict:
        """What of a line is in a sound of this size: from where to where, and which words."""
        text, length = self.lines.texts[name]
        there = [(own, place) for own, place, score in pieces if score >= ALIKE]
        found = {"line": name, "pieces": len(there), "score": round(max(piece[2] for piece in pieces), 3),
                 "is_known": False}
        if not there:
            return found
        (first, begin), (last, end) = there[0], there[-1]
        shorter = (last - first) - (end - begin)
        begin, end = begin - first, end - last + length
        # It may stick out of the sound at either end. Whoever heard half of it knows half of the words.
        before, after = max(0, -begin), max(0, end - size)
        words = text.split()
        words = words[round(len(words) * before / length) : round(len(words) * (length - after) / length)]
        until, holes = before, []
        for own, _ in [*there, (length - after, 0)]:
            holes.append(max(0, own - until))
            until = own + PIECE
        part = 1 - sum(holes) / (length - before - after)
        return {**found, "part": round(part, 2), "from": begin + before, "to": end - after, "text": " ".join(words),
                "is_known": part >= ENOUGH and max(holes) <= HOLE and shorter <= SHORTER}

    def hear(self, sound: np.ndarray) -> list[dict]:
        sound = np.pad(sound, (0, max(0, PIECE - len(sound))))
        pieces = collections.defaultdict(list)
        for name, *piece in self.lines.found(sound):
            pieces[name].append(piece)
        found = [self.part_of(name, all_of_it, len(sound)) for name, all_of_it in pieces.items()]
        found.sort(key=lambda one: (one["pieces"], one["score"]), reverse=True)
        said, other = [], []
        for one in found:
            # Nobody says two lines at once.
            known = one["is_known"] and all(
                min(one["to"], two["to"]) - max(one["from"], two["from"]) <= 0.3 * RATE for two in said)
            (said if known else other).append(one)
        said.sort(key=lambda one: one["from"])

        def about(one: dict) -> list:
            return [one["line"], one["pieces"], one["score"], one.get("part", 0)]

        with self.lock:
            self.asked.append({"ms": len(sound) * 1000 // RATE, "lines": [about(one) for one in said],
                               "nearest other": about(other[0])})
        return said or [{"from": 0, "to": len(sound), "text": "?"}]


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
            "segments": [{"id": place, "start": one["from"] / RATE, "end": one["to"] / RATE, "text": f" {one['text']}"}
                         for place, one in enumerate(said)],
        })

    def log_message(self, *_: object) -> None:
        pass


if __name__ == "__main__":
    Asked.engine = Engine(pathlib.Path(sys.argv[1]))
    ThreadingHTTPServer(("0.0.0.0", 8080), Asked).serve_forever()
