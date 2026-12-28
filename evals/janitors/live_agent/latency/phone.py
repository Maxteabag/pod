"""The phone of a talk: speech at the pace of speech, `LiveAgentStore` as the iOS app has it, and the commands it obeys.

`Client` follows `startSending`, `heard` and `say` of `ClarpNative/Stores/LiveAgentStore.swift` step by step: the first
new word opens a window of 0.8 s that later words do not move, a settled sentence goes at once, and at most `most`
`/pauses` requests are out at a time. With one, what is said meanwhile waits on the phone; with more, it is sent while
an earlier reading still runs. An iPhone opens six connections to a computer at most, and needs some for the rest.
"""

from __future__ import annotations

import asyncio
import re
import time
from dataclasses import dataclass, field

import world

WINDOW = 0.8
WORDS_A_SECOND = 2.5
HEARD_AFTER = 0.4    # the speech engine shows a word this long after it was said
SETTLES_AFTER = 0.7  # and settles a sentence this long after its last word
OBEYS_IN = 0.15


@dataclass
class Asked:
    """A request in a talk, and when it had been said, shown to the store and sent in full."""
    what: str
    word: int
    said: float = 0
    shown: float = 0
    posted: float = 0


@dataclass
class Talk:
    words: list[tuple[float, str]] = field(default_factory=list)   # when a word has been said, from the start
    asked: list[Asked] = field(default_factory=list)


def talk(text: str) -> Talk:
    """`|name|` stands where the request for `name` has been said in full, `~3~` for three silent seconds."""
    made, clock = Talk(), 0.0
    for part in re.split(r"(\|[a-z_.]+\||~[\d.]+~)", text):
        if part.startswith("|"):
            made.asked.append(Asked(part.strip("|"), len(made.words) - 1))
        elif part.startswith("~"):
            clock += float(part.strip("~"))
        else:
            for word in part.split():
                clock += 1 / WORDS_A_SECOND
                made.words.append((clock, word))
    return made


class Client:
    def __init__(self, host, device: str, talk_: Talk, most: int):
        self.host, self.device, self.talk, self.most = host, device, talk_, most
        self.state = world.phone(device)
        self.unsent: list[tuple[dict, int]] = []   # not answered yet
        self.sending: set[int] = set()             # of those, the ones a request carries now
        self.unsettled, self.sent_unsettled, self.last_word = "", "", -1
        self.window: asyncio.Task | None = None
        self.out: set[asyncio.Task] = set()
        self.posts, self.most_out, self.seq = 0, 0, 0
        self.errors: list[str] = []
        self.actions: list[dict] = []
        self.done_at: dict[str, float] = {}

    async def ask(self, *args):
        return await asyncio.get_running_loop().run_in_executor(self.host.pool, lambda: self.host.ask(*args))

    # The store

    def interim(self, words: str, last_word: int) -> None:
        if words == self.unsettled:
            return
        self.unsettled, self.last_word = words, last_word
        if words == self.sent_unsettled or self.window or len(self.out) >= self.most:
            return
        self.window = asyncio.create_task(self._window())

    async def _window(self) -> None:
        await asyncio.sleep(WINDOW)
        self.window = None
        self.send()

    def segment(self, text: str, last_word: int, began: float, ended: float) -> None:
        self._no_window()
        self.unsettled = self.sent_unsettled = ""
        self.unsent.append(({"seq": self.seq, "text": text, "start_ms": int(began * 1000), "end_ms": int(ended * 1000)}, last_word))
        self.seq += 1
        self.send()

    def _no_window(self) -> None:
        if self.window:
            self.window.cancel()
            self.window = None

    def send(self) -> None:
        if len(self.out) >= self.most:
            return
        new = any(one["seq"] not in self.sending for one, _ in self.unsent)
        if not new and (not self.unsettled or self.unsettled == self.sent_unsettled or self.window):
            return
        self._no_window()
        segments, live = list(self.unsent), self.unsettled
        self.sent_unsettled = live
        self.sending |= {one["seq"] for one, _ in segments}
        covers = self.last_word if live else segments[-1][1] if segments else -1
        for one in self.talk.asked:
            if not one.posted and covers >= one.word:
                one.posted = time.time()
        task = asyncio.create_task(self._post(segments, live))
        self.out.add(task)
        self.posts, self.most_out = self.posts + 1, max(self.most_out, len(self.out))

    async def _post(self, segments: list, live: str) -> None:
        sent = {one["seq"] for one, _ in segments}
        try:
            reply = await self.ask("POST", f"/recordings/sessions/{self.session}/live-agent/pauses", {
                "segments": [one for one, _ in segments], "unsettled": live, "context": {"last_words_seconds_ago": 0},
                "phone_state": self.state})
            self.unsent = [one for one in self.unsent if one[0]["seq"] not in sent]
            if reply.get("error"):
                self.errors.append(reply["error"])
        except RuntimeError as why:
            self.errors.append(str(why))
        finally:
            self.sending -= sent
            self.out.discard(asyncio.current_task())
        self.send()

    # What it obeys

    async def obey(self) -> None:
        commands = self.host.commands[self.device] = asyncio.Queue()
        while True:
            one = await commands.get()
            await asyncio.sleep(OBEYS_IN)
            self._apply(one["action"], one.get("params") or {})
            await self.ask("POST", f"/client-control/commands/{one['command_id']}/receipt",
                           {"device_id": self.device, "status": "applied", "result": {"ok": True}})
            self.done_at[one["command_id"]] = time.time()

    def _apply(self, what: str, params: dict) -> None:
        settings, screen = self.state["settings"], self.state["ui"]
        if what in ("audio.mute", "audio.unmute"):
            settings["voice"]["muted"] = what == "audio.mute"
        elif what == "setting.set":
            *parents, last = str(params.get("key", "")).split(".")
            for part in parents:
                settings = settings.setdefault(part, {})
            settings[last] = params.get("value")
        elif what in ("open.video", "audio.play_artifact"):
            screen["audio_playback"] = {"artifact_id": params.get("id"), "position_sec": 0, "playing": True}
        elif what == "audio.stop":
            screen["audio_playback"] = None
        elif what.startswith("open."):
            screen["route"] = f"{what[5:]}/{params.get('id')}"

    # The speech

    async def run(self) -> None:
        await self.ask("PUT", f"/client-control/devices/{self.device}/state", self.state)
        made = await self.ask("POST", "/recordings/sessions", {"client_id": self.device, "title": "Thinking aloud"})
        self.session = made["id"]
        await self.ask("PUT", f"/recordings/sessions/{self.session}/live-agent", {"enabled": True, "device_id": self.device})
        obeys = asyncio.create_task(self.obey())
        began, words = time.time(), self.talk.words
        events, first = [], 0
        for n, (at, word) in enumerate(words):
            events.append((at + HEARD_AFTER, 0, "word", first, n))
            if word[-1] in ".?!":
                events.append((at + SETTLES_AFTER, 1, "settled", first, n))
                first = n + 1
        for one in self.talk.asked:
            one.said = began + words[one.word][0]
        settled = 0
        for at, _, kind, start, n in sorted(events):
            await asyncio.sleep(max(0, began + at - time.time()))
            for one in self.talk.asked:
                if not one.shown and n >= one.word:
                    one.shown = time.time()
            if kind == "settled":
                self.segment(" ".join(word for _, word in words[start:n + 1]), n, words[start][0], words[n][0])
                settled = n + 1
                # What was said since stands on the screen again with the next word.
            else:
                self.interim(" ".join(word for _, word in words[max(start, settled):n + 1]).lower().rstrip(".,?!"), n)
        # The recording goes on in silence until everything that was sent has been read.
        while self.out or self.window:
            await asyncio.sleep(0.05)
        live = await self.ask("GET", f"/recordings/sessions/{self.session}/live-agent")
        self.actions = [row for row in live["timeline"] if row["kind"] == "action"]
        obeys.cancel()
        await self.ask("PUT", f"/recordings/sessions/{self.session}/live-agent", {"enabled": False, "device_id": self.device})
