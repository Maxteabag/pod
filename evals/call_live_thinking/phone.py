"""The phone of a call: a user who speaks at the pace of speech, and the app that sends the words while they come.

It follows the rule of a recording's Live Agent, which calls take over: the first new word opens a window of 0.8 s that
later words do not move, a settled sentence goes at once, and only the newest words are sent. What is sent stands in
`words`; `{name}` is where something changes in the folder, `~2~` two silent seconds, and `[wrong>right]` a word the
speech engine shows wrong until it settles the sentence.
"""

from __future__ import annotations

import re
import time
from dataclasses import dataclass, field

WINDOW = 0.8
WORDS_A_SECOND = 2.5
HEARD_AFTER = 0.4    # the speech engine shows a word this long after it was said
SETTLES_AFTER = 0.7  # and settles a sentence this long after its last word
SENDS_AFTER = 1.0    # the app takes the user to be done, and sends


@dataclass
class Spoken:
    happens: list[tuple[float, str, object]] = field(default_factory=list)   # when, what, with what
    text: str = ""      # as it is sent
    ends: float = 0.0   # when the last word was said


def spoken(say: str) -> Spoken:
    made, clock, words, sentence = Spoken(), 0.0, [], []
    seq = 0
    for part in re.findall(r"\{\w+\}|~[\d.]+~|\S*\[[^\]]+\]\S*|\S+", say):
        if part.startswith("{"):
            made.happens.append((clock, "change", part.strip("{}")))
            continue
        if part.startswith("~"):
            clock += float(part.strip("~"))
            continue
        clock += 1 / WORDS_A_SECOND
        wrong = re.sub(r"\[([^>]+)>[^\]]+\]", r"\1", part)
        right = re.sub(r"\[[^>]+>([^\]]+)\]", r"\1", part)
        sentence.append((wrong, right))
        words.append(right)
        shown = " ".join(one for one, _ in sentence).lower().rstrip(".,?!")
        made.happens.append((clock + HEARD_AFTER, "word", (seq, shown)))
        if right[-1] in ".?!":
            text = " ".join(one for _, one in sentence)
            made.happens.append((clock + SETTLES_AFTER, "settled", (seq, text)))
            seq, sentence = seq + 1, []
    if sentence:
        raise ValueError(f"the last sentence has no end: {say!r}")
    made.happens.sort(key=lambda one: one[0])
    made.text, made.ends = " ".join(words), clock
    return made


class Words:
    """What the app has sent of the words, and what it is still to send."""

    def __init__(self, put):
        self.put, self.revision = put, 0
        self.unsettled, self.sent, self.window, self.settled = "", "", None, -1

    def word(self, now: float, seq: int, shown: str) -> None:
        if seq <= self.settled:
            return   # its sentence has settled already
        self.unsettled = shown
        if shown != self.sent and self.window is None:
            self.window = now + WINDOW

    def settle(self, seq: int, text: str) -> None:
        self.settled, self.unsettled = seq, ""
        self._send([{"seq": seq, "text": text}])

    def due(self, now: float) -> None:
        if self.window is not None and now >= self.window:
            self._send([])

    def _send(self, segments: list[dict]) -> None:
        self.window, self.sent = None, self.unsettled
        self.revision += 1
        self.put(self.revision, self.unsettled, segments)


def speak(said: Spoken, put, change) -> float:
    """Says it all at its pace. `put` is given the words (none where nobody thinks along), `change` what changes in the
    folder. Returns when the last word was said, once the app is to send."""
    began, words = time.time(), Words(put) if put else None
    happens = list(said.happens)
    ends = began + said.ends + SENDS_AFTER
    while True:
        now = time.time()
        while happens and began + happens[0][0] <= now:
            _, what, with_ = happens.pop(0)
            if what == "change":
                change(with_)
            elif words and what == "word":
                words.word(now, *with_)
            elif words:
                words.settle(*with_)
        if words:
            words.due(now)
        if now >= ends:
            return began + said.ends
        waits = [ends] + [began + at for at, _, _ in happens[:1]]
        if words and words.window is not None:
            waits.append(words.window)
        time.sleep(max(0.0, min(waits) - time.time()))
