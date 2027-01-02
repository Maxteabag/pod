"""Stands for the speech service that one of the two uses for the recording of a call. It knows the
lines of the simulated callers by their sound and answers their exact words, so that a test can
compare every letter. What it does not know it answers with a question mark. It never writes down
what it heard."""
import base64
import collections
import io
import json
import pathlib
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import numpy as np
import soundfile

RATE = 16_000
# Where nobody is louder than this, where 1 is as loud as it can be, nobody speaks. The rooms of the
# callers are quieter, and their speech is louder.
VOICE = 0.04
# It is looked at so much at a time.
FRAME = 480
# Whoever is silent for this long has said something, and says something else next. The longest pause
# in a line is a good half of it. So much is left around the words.
PAUSE = RATE
MARGIN = 0.4 * RATE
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
# How much of a line has to be there, how much in a row may be missing, pauses aside, and by how much
# it may be shorter than it was. Where more of it is lost, it is not known, and a test sees that.
ENOUGH = 0.5
HOLE = 1.0 * RATE
SHORTER = 0.5 * RATE
# So much fits a piece with all the places where it may be.
SIZE = 10_240
# What is so much quieter than the loudest of a line is a pause in it.
QUIET = 0.02
# After a longer stop the sound is played a little slower for a while, and no piece is as it was. Such
# a line is looked for a tenth of a second at a time. So much of it has to be there to be known.
BLOCK = 1_600
STEP = 640
SCRAP = 0.3 * RATE
# How alike a block has to be to one of the line, and one that is nearly where the last one was
# followed by it.
SAME = 0.7
NEXT = 0.4
DRIFT = 800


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


def length(scraps: list[list[int]]) -> int:
    return sum(scrap[1] - scrap[0] for scrap in scraps)


class Line:
    """One that somebody says, and where its words are."""

    def __init__(self, text: str, sound: np.ndarray):
        self.text = " ".join(text.split())
        self.length = len(sound)
        steps = sound[: len(sound) // HOP * HOP].reshape(-1, HOP)
        level = np.sqrt((steps**2).mean(axis=1))
        is_loud = level > QUIET * level.max()
        # How much of it is no pause, up to each step.
        self.loud = np.concatenate([[0], np.cumsum(is_loud)]) * HOP
        words = text.split()
        # At a mark within the text the voice rests. So these are the longest pauses in it, and between
        # two of them each word takes as long as its letters.
        ends = [place for place, word in enumerate(words[:-1], 1) if not word[-1].isalnum()]
        edges = np.flatnonzero(np.diff(np.concatenate([[0], is_loud, [0]])))
        pauses = sorted(zip(edges[1:-1:2], edges[2::2]), key=lambda pause: pause[0] - pause[1])[: len(ends)]
        sounds = [edges[0], *(edge for pause in sorted(pauses) for edge in pause), edges[-1]]
        self.words = []
        for first, end, begins, over in zip([0, *ends], [*ends, len(words)], sounds[::2], sounds[1::2]):
            letters = np.cumsum([0] + [len(word) + 1 for word in words[first:end]])
            middles = begins + (letters[:-1] + letters[1:]) / 2 / letters[-1] * (over - begins)
            self.words += zip(words[first:end], middles * HOP)
        self.size = 1 << (self.length + BLOCK).bit_length()
        self.waves = np.fft.rfft(sound, self.size)
        squares = np.concatenate([[0.0], np.cumsum(sound.astype(np.float64) ** 2)])
        self.levels = np.sqrt(squares[BLOCK:] - squares[:-BLOCK])

    def scraps(self, sound: np.ndarray) -> list[list[int]]:
        """What of it is in a sound that was torn or stretched, in its order: where each scrap begins
        and ends there, and where in the line."""
        blocks = np.lib.stride_tricks.sliding_window_view(sound, BLOCK)[::STEP]
        louds = np.linalg.norm(blocks, axis=1)
        floor = QUIET * self.levels.max()
        scraps = []
        for place in np.flatnonzero(louds > QUIET * louds.max()):
            both = np.fft.irfft(self.waves * np.conj(np.fft.rfft(blocks[place], self.size)), self.size)
            alike = both[: len(self.levels)] / (np.maximum(self.levels, floor) * louds[place])
            at = int(place) * STEP
            if scraps and at <= scraps[-1][1]:
                follows = max(0, scraps[-1][3] + at - scraps[-1][1] - DRIFT)
                near = alike[follows : follows + 2 * DRIFT + 1]
                if near.size and near.max() >= NEXT:
                    scraps[-1][1::2] = at + BLOCK, follows + int(near.argmax()) + BLOCK
                    continue
            own = int(alike.argmax())
            if alike[own] >= SAME:
                scraps.append([at, at + BLOCK, own, own + BLOCK])
        # One block alone is like many a sound. Of the others those belong together that are the most
        # of the line in its order.
        best = []
        for scrap in (scrap for scrap in scraps if scrap[1] - scrap[0] >= BLOCK + 2 * STEP):
            before = [chain for chain in best if chain[-1][3] - BLOCK <= scrap[2]]
            best.append([*max(before, key=length, default=[]), scrap])
        return max(best, key=length, default=[])

    def said(self, parts: list[tuple[int, int]]) -> str:
        """The words in these parts of it. One counts where its middle is."""
        return " ".join(word for word, middle in self.words if any(begin <= middle < end for begin, end in parts))

    def loud_in(self, begin: int, end: int) -> int:
        """How much of it from here to there is no pause."""
        steps = len(self.loud) - 1
        return int(self.loud[min(max(begin, end) // HOP, steps)] - self.loud[min(begin // HOP, steps)])


class Lines:
    """The known lines, in pieces."""

    def __init__(self, lines: dict[str, tuple[str, np.ndarray]]):
        self.known = {name: Line(text, sound) for name, (text, sound) in lines.items()}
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


def spoken(sound: np.ndarray) -> list[tuple[int, int]]:
    """Where somebody speaks, from one pause to the next."""
    frames = sound[: len(sound) // FRAME * FRAME].reshape(-1, FRAME)
    loud = np.flatnonzero(np.sqrt((frames**2).mean(axis=1)) > VOICE) * FRAME
    if not len(loud):
        return []
    pauses = np.flatnonzero(np.diff(loud) > PAUSE)
    begins, ends = loud[[0, *(pauses + 1)]], loud[[*pauses, -1]] + FRAME
    return [(max(0, int(begin - MARGIN)), min(len(sound), int(end + MARGIN))) for begin, end in zip(begins, ends)]


class Listener:
    def __init__(self, speech: pathlib.Path):
        sounds = {}
        for name, line in json.loads((speech / "speech.json").read_text())["lines"].items():
            sound, rate = soundfile.read(speech / f"{name}.flac", dtype="float32")
            assert rate == RATE
            sounds[name] = (line["text"], sound)
        self.lines = Lines(sounds)
        self.lock = threading.Lock()
        self.asked = []

    def part_of(self, name: str, pieces: list[tuple[int, int, float]], sound: np.ndarray) -> dict:
        """What of a line is in a sound: from where to where, and which words."""
        line = self.lines.known[name]
        there = [(own, place) for own, place, score in pieces if score >= ALIKE]
        found = {"line": name, "pieces": len(there), "score": round(max(piece[2] for piece in pieces), 3),
                 "is_known": False}
        if not there:
            return found
        (first, begin), (last, end) = there[0], there[-1]
        shorter = (last - first) - (end - begin)
        begin, end = begin - first, end - last + line.length
        at, holes = 0, []
        for own, _ in [*there, (line.length, 0)]:
            holes.append(line.loud_in(at, own))
            at = own + PIECE
        part = 1 - sum(holes) / line.loud_in(0, line.length)
        is_known = part >= ENOUGH and max(holes) <= HOLE and shorter <= SHORTER
        # It may stick out of the sound at either end. Then it is not all of the line.
        text = line.said([(max(0, -begin), line.length - max(0, end - len(sound)))])
        return {**found, "part": round(part, 2), "from": begin, "to": end, "text": text,
                "is_known": is_known and text == line.text}

    def torn(self, found: dict, sound: np.ndarray) -> dict:
        """The same of a line that is not in the sound as a whole."""
        line = self.lines.known[found["line"]]
        scraps = line.scraps(sound)
        text = line.said([(begin, end) for _, _, begin, end in scraps])
        if not text or length(scraps) < SCRAP:
            return found
        return {**found, "part": round(length(scraps) / line.length, 2), "from": scraps[0][0], "to": scraps[-1][1],
                "text": text, "is_known": True}

    def hear(self, sound: np.ndarray) -> list[dict]:
        sound = np.pad(sound, (0, max(0, PIECE - len(sound))))
        pieces = collections.defaultdict(list)
        for name, *piece in self.lines.found(sound):
            pieces[name].append(piece)
        found = [self.part_of(name, all_of_it, sound) for name, all_of_it in pieces.items()]
        found.sort(key=lambda one: (one["pieces"], one["score"]), reverse=True)
        # Of no more than three it is looked for in scraps. That takes a while.
        likely = [one for one in found if one["pieces"]] or found
        for one in [one for one in likely[:3] if not one["is_known"]]:
            one.update(self.torn(one, sound))
        said, other = [], []
        for one in found:
            # Nobody says two lines at once, but they may have silence at their ends.
            known = one["is_known"] and all(
                min(one["to"], two["to"]) - max(one["from"], two["from"])
                <= min(0.3 * RATE, (one["to"] - one["from"]) / 4) for two in said)
            (said if known else other).append(one)
        said.sort(key=lambda one: one["from"])

        def about(one: dict) -> list:
            return [one["line"], one["pieces"], one["score"], one.get("part", 0)]

        with self.lock:
            self.asked.append({"ms": len(sound) * 1000 // RATE, "lines": [about(one) for one in said],
                               "nearest other": about(other[0])})
        return said or [{"from": 0, "to": len(sound), "text": "?"}]

    def write_out(self, sound: np.ndarray) -> list[dict]:
        """Everything that is said in a recording, and when."""
        said = [{"start_ms": begin + one["from"], "end_ms": begin + one["to"], "text": one["text"]}
                for begin, end in spoken(sound) for one in self.hear(sound[begin:end])]
        for one in said:
            for edge in ("start_ms", "end_ms"):
                one[edge] = min(max(0, one[edge]), len(sound)) * 1000 // RATE
        return said


def recording(file: str) -> np.ndarray:
    """The sound of a file as the recorder makes them, and of no other."""
    file = io.BytesIO(base64.b64decode(file))
    about = soundfile.info(file)
    assert (about.format, about.subtype, about.samplerate, about.channels) == ("FLAC", "PCM_16", RATE, 1), about
    file.seek(0)
    return soundfile.read(file, dtype="int16")[0]


def is_together(call: np.ndarray, people: list[np.ndarray]) -> bool:
    """Whether the recording of a call holds all of them, and nothing else."""
    if any(len(one) != len(call) for one in people):
        return False
    together = np.zeros(len(call), dtype=np.int32)
    for one in people:
        together = np.clip(together + one, -32768, 32767)
    return bool(np.array_equal(call, together))


class Asked(BaseHTTPRequestHandler):
    listener: Listener
    protocol_version = "HTTP/1.1"

    def answer(self, status: int, body: object) -> None:
        body = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        with self.listener.lock:
            self.answer(200, self.listener.asked)

    def do_POST(self) -> None:
        """`{"call": ..., "<somebody>": ...}`: the recording of a call and that of each person in it, in
        Base64. Answers how long each is, whether the first one is all of them together, and who said
        what."""
        given = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        sounds = {who: recording(file) for who, file in given.items()}
        lengths = {who: len(sound) * 1000 / RATE for who, sound in sounds.items()}
        call = sounds.pop("call")
        self.answer(200, {
            "ms": lengths,
            "is_together": is_together(call, [*sounds.values()]),
            "said": {who: self.listener.write_out((sound / 32768).astype(np.float32)) for who, sound in sounds.items()},
        })

    def log_message(self, *_: object) -> None:
        pass


if __name__ == "__main__":
    Asked.listener = Listener(pathlib.Path(sys.argv[1]))
    ThreadingHTTPServer(("0.0.0.0", 8080), Asked).serve_forever()
