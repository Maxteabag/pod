#!/usr/bin/env python3
"""Plays whole calls in which findings come at bad moments, and reads what the user got to hear.

A scene (`calls.jsonl`) is a made-up call: when its user talks and what they say, what the agent answers, and when which
check finds what. Its clock is made up too, so eight minutes of talk take no time. What is asked of a model is what the
Host asks (`asking.py`), when the Host asks it (`together::ripe`): at once of what is new, in a pause of what was put off,
with a second look where the chat went on while it thought. The user's words come two seconds after they stopped, and an answer after that. What it chose is done as the Host does it: nothing is played
over the user, one thing at a time, what was cut off comes back with that fact, and what is left to the agent goes into
its next turn, which a model answers with the words the Host tells it (`told/afterthoughts.rs`).

Of each call is held:
- `over`: no finding was sent to be played while the user talked.
- `in a row`: no more findings were said one after the other, with no word of the user's between, than the scene allows
  (`in_a_row`, 1 where it says nothing).
- `facts`: a second model reads all the user heard and read, and counts how often each fact was told: `once`,
  `at most once`, or `not`.
- `smooth`: it also says whether what was added sounds as one person on the phone would say it.

    python3 evals/afterthought_delivery/run_calls.py --out /var/tmp/calls.jsonl [--trials 3] [--only A] [--source DIR]

`--source` takes another version's proactive folder; the calls then go as that version had them go. It needs a signed-in
`claude`, asks one question at a time (`--jobs` plays several calls side by side), and takes about half a minute a call.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import heapq
import json
import sys
from pathlib import Path

from asking import HERE, HOST, NOTHING_SINCE, Source, claude, ill_said

THINKS, HEARS, WORDS_A_SECOND, ASKED_AT_MOST, LOOK_AGAIN = 6, 2, 2.6, 3, 300
START = 18 * 3600
ANSWER = """You are {agent}, a voice assistant, in a live voice call with the user. Below are the call so far, and what they \
said last. Answer that, as you would on the phone: one to three short sentences, plain spoken words, in their language. \
Only use what is said here or in `<you_know>`; do not make up facts.

<you_know>
{knows}
</you_know>

<call>
{call}
</call>

{block}
They said last: {said}"""
ANSWERED = ('{"type":"object","additionalProperties":false,"required":["answer"],"properties":{"answer":'
            '{"type":"string"}}}')
TOLD = """<clarp-afterthoughts>
Since your last turn, checks that ran outside this session followed up on this chat in your name. They are below, oldest \
first, each with how it reached the user. All of it counts as yours: stand by it, and where it is wrong, say so. What they \
have read or heard is background for you: do not repeat it. What they have not heard, or were not told yet, is yours to \
judge: where it still matters, work it into your answer; else leave it.

{items}
</clarp-afterthoughts>
"""
REACHED = {
    "left": "Not said to the user yet (second thought). It is left for you to say in this answer, in your own words, where "
            "it still fits:",
    "heard": "Message to the user (second thought). They heard it in the call, to its end, and it is text in the chat:",
    "cut": "Message to the user (second thought). It was to be said aloud in the call and was cut off, so they have not "
           "heard all of it. It is text in the chat, which they may not have read:",
    "not played": "Message to the user (second thought). It was to be said aloud in the call and was never played: they have "
                  "not heard it. It is text in the chat, which they may not have read:",
    "waiting": "Message to the user (second thought). It is being said aloud in the call right now, before your answer is: do "
               "not say it again. Should they not hear it after all, that is seen to. It is also text in the chat:",
    "text": "Message to the user (second thought). They have it as text in the chat:",
    # As the versions before `delivery` told it, whatever became of its clip.
    "claimed": "Message to the user (second thought). The user has this:",
}
UNHEARD = (" What you say now is sent at once: where they do talk, their phone throws it away unheard, and only its text is "
           "left in the chat.")
GRADE = """Below is all that a user heard and read in a phone call with an AI agent, in order. What stands as "Agent, by \
itself" the agent added of its own accord, because it had found something. Judge only what is asked.

For each fact, say in how many separate places the agent tells it to the user, in any words: `times`. Several mentions in one \
turn are one. A turn tells a fact where it gives it as news or as a correction; one that only builds on it later (a plan, a \
calendar entry, a reminder, a question whether it was done so) tells it no further time. A turn that was cut off or not played counts only for what was heard of it, which is nothing where it says so. \
What the user says themselves does not count, and nor does the agent's plain "yes" to it.

<facts>
{facts}
</facts>

Then say in `smooth` whether each thing the agent added by itself aloud sounds like what one attentive person would say on the \
phone at that point: short, one coherent thing, not read out like a list or a report, not something that was just said, and \
not deaf to what the user said last. Where nothing was added aloud, it is true.

<call>
{call}
</call>"""
GRADED = ('{"type":"object","additionalProperties":false,"required":["facts","smooth","why"],"properties":{"facts":{"type":'
          '"array","items":{"type":"object","additionalProperties":false,"required":["name","times"],"properties":{"name":'
          '{"type":"string"},"times":{"type":"integer"}}}},"smooth":{"type":"boolean"},"why":{"type":"string"}}}')


def clock(at: float) -> str:
    at = int(START + at)
    return f"2026-12-28 {at // 3600:02}:{at // 60 % 60:02}"


def lasted(seconds: float) -> str:
    seconds = max(0, int(seconds))
    return f"{seconds} s" if seconds < 60 else f"{seconds // 60} min {seconds % 60} s"


class Call:
    """One scene while it is played."""

    def __init__(self, scene: dict, source: Source, model: str) -> None:
        self.scene, self.source, self.model = scene, source, model
        self.now, self.given, self.due = 0.0, 0, []
        self.rows: list[dict] = []            # the chat, the oldest first
        self.findings: list[dict] = []        # those that wait, in every step
        self.clips: list[dict] = []           # queued at the phone, the first of them playing
        self.talks, self.floor_since, self.stream = False, 0.0, None
        self.busy, self.asked_next = None, []  # what the agent answers, and what it is to answer after that
        self.turn, self.sound, self.thinks = 0, None, False
        self.log, self.over, self.failed = [], 0, ""
        self.session: list[str] = []          # what the agent knows of the call
        for event in scene["events"]:
            self.at(event["at"], lambda event=event: self.happens(event))

    def at(self, when: float, do) -> None:
        self.given += 1
        heapq.heappush(self.due, (when, self.given, do))

    def play(self) -> None:
        while self.due and not self.failed:
            self.now, _, do = heapq.heappop(self.due)
            do()
            self.look()
        # Out of the call what still waits is written in the chat.
        for finding in self.findings:
            if finding["step"] in ("new", "pause", "floor", "answer") and not finding["tries"]:
                self.log.append(f"Agent, by itself, as text after the call: {finding['message']}")

    # ---- what happens in the scene

    def happens(self, event: dict) -> None:
        if "found" in event:
            finding = self.scene["findings"][event["found"]]
            self.findings.append({**finding, "at": self.now, "step": "new", "put_off": 0, "tries": [], "seen": None,
                                  "said": self.now, "with": []})
        elif "begins" in event:
            self.talks, self.floor_since = True, self.now
            self.stream = {"opened": self.now, "over": None, "ended": None}
            self.interrupted()
        elif "breaks_off" in event:
            self.stream["over"] = self.now
        else:
            # Their words come once the recording was made out.
            self.talks, self.floor_since = False, self.now
            self.stream["ended"] = self.now
            self.interrupted()
            self.log.append(f"User: {event['says']}")
            self.at(self.now + HEARS, lambda: self.hears(event))

    def hears(self, event: dict) -> None:
        self.stream = None
        self.rows.append({"at": self.now, "who": "User", "text": event["says"], "turn": None})
        self.asked_next.append(event)
        self.answers()

    def interrupted(self) -> None:
        """The user talks: what plays stops, and the phone drops what waits."""
        for clip in self.clips:
            self.ended(clip, "cut" if clip.get("plays") else "not played")
        self.clips = []

    def answers(self) -> None:
        if self.busy or not self.asked_next:
            return
        self.busy = event = self.asked_next.pop(0)
        told = []
        for row in self.rows:
            if row.get("reached") and not row.get("told"):
                row["told"] = True
                how = row["reached"] if self.source.batch or self.source.delivery else "claimed"
                told.append((row["at"], REACHED[how], row["text"]))
        for finding in [one for one in self.findings if one["step"] == "answer"]:
            told.append((finding["at"], REACHED["left"], finding["message"]))
            self.findings.remove(finding)
        block = TOLD.format(items="\n\n".join(f"{how}\n{text}" for _, how, text in sorted(told))) if told else ""
        known = "\n".join(self.session)
        self.session += [*([block] if block else []), f"User: {event['says']}"]
        self.at(self.now + event.get("takes", 6), lambda: self.answered(event, block, known))

    def answered(self, event: dict, block: str, known: str) -> None:
        text = event.get("answer")
        if text is None or block:
            given = {"agent": "Nora", "knows": "\n".join([*self.scene.get("knows", []), *event.get("knows", [])]) or "-",
                     "call": known or "(it just began)", "block": block, "said": event["says"]}
            answer, _, raw = claude(ANSWER.format(**given), ANSWERED, self.model)
            text = answer.get("answer")
            if not text:
                self.failed = f"no answer of the agent: {raw}"
                return
        self.busy, self.turn = None, self.turn + 1
        self.session.append(f"You: {text}")
        self.rows.append({"at": self.now, "who": "Agent", "text": text, "turn": self.turn})
        self.sends({"text": text, "own": None})
        self.answers()

    # ---- what is heard

    def sends(self, clip: dict) -> None:
        if self.talks:
            if clip["own"] is not None:
                self.over += 1
            if self.source.batch or self.source.delivery or clip["own"] is None:
                self.ended(clip, "not played")
                return
        self.clips.append(clip)
        if len(self.clips) == 1:
            self.plays()

    def plays(self) -> None:
        if self.clips and not self.talks:
            clip = self.clips[0]
            clip["plays"] = True
            self.at(self.now + max(1.5, len(clip["text"].split()) / WORDS_A_SECOND), lambda: self.played(clip))

    def played(self, clip: dict) -> None:
        if self.clips and self.clips[0] is clip:
            self.clips.pop(0)
            self.ended(clip, "heard")
            self.plays()

    def ended(self, clip: dict, how: str) -> None:
        self.sound = self.now if how != "not played" else self.sound
        own = clip["own"]
        said = {"heard": "", "cut": ", cut off as it began: none of its point was heard",
                "not played": ", never played: nothing of it was heard"}[how]
        self.log.append(f"Agent{'' if own is None else ', by itself'}, aloud{said}: {clip['text']}")
        if own is None:
            return
        own["row"]["reached"] = how
        finding = own.get("finding")
        if finding and how == "heard":
            self.findings.remove(finding)
        elif finding:
            finding["tries"].append((finding["said"], how))
            finding.update(step="pause", seen=None)

    # ---- what the Host does with what was found

    def moment(self) -> tuple:
        stream = tuple(self.stream.values()) if self.stream and self.scene.get("app") == "stream" else None
        floor = None if self.scene.get("app") == "stream" else (self.talks, self.floor_since)
        return floor, stream, bool(self.busy), len(self.clips), self.turn, self.sound

    def speaks(self) -> bool:
        return self.scene.get("app") != "stream" and self.talks

    def ripe(self, finding: dict) -> bool:
        if finding["step"] == "new":
            return True
        if finding["step"] == "floor":
            return not self.speaks()
        if finding["step"] != "pause" or self.speaks() or self.clips:
            return False
        if self.moment()[1]:
            return self.now - finding["said"] >= LOOK_AGAIN
        return finding["seen"] != self.moment()

    def pause(self, moment: tuple | None = None) -> bool:
        floor, stream, _, to_play, _, _ = moment or self.moment()
        return not (floor and floor[0]) and stream is None and not to_play

    def undecided(self) -> list[dict]:
        return [one for one in self.findings if one["step"] in ("new", "pause", "floor")]

    def look(self) -> None:
        if self.thinks or self.failed:
            return
        waiting = self.undecided()
        ripe = [one for one in waiting if self.ripe(one)]
        if not ripe:
            return
        if not self.source.batch:
            waiting = ripe[:1]
        if len(waiting) == 1 and waiting[0]["step"] == "floor":
            self.says(waiting[0], waiting[0]["message"])
            return
        self.thinks = True
        self.judge(waiting, 1)

    def judge(self, waiting: list[dict], asked: int) -> None:
        moment, rows = self.moment(), len(self.rows)
        told = [{**one, "stands": self.stands(one)} for one in waiting]
        messages, note, _ = self.source.judge(told, self.since(waiting), self.told(asked == ASKED_AT_MOST), clock(self.now),
                                              model=self.model)
        if messages is None:
            self.failed = f"no answer: {note}"
            return
        self.log.append(f"# {lasted(self.now)}: " + ("; ".join(
            f"{message['delivery']} {message['findings']} {message['message']}" for message in messages) or "nothing")
            + f" ({note})")

        def done() -> None:
            now = self.undecided() if self.source.batch else waiting
            if asked < ASKED_AT_MOST and (rows != len(self.rows) or now != waiting):
                self.judge(now, asked + 1)
                return
            self.thinks = False
            self.act(waiting, messages, moment)

        self.at(self.now + THINKS, done)

    def act(self, waiting: list[dict], messages: list[dict], moment: tuple) -> None:
        left = list(waiting)
        for message in messages:
            about = [waiting[number - 1] for number in message["findings"]]
            left = [one for one in left if one not in about]
            if message["delivery"] == "next_pause":
                for one in about:
                    again = one["step"] == "pause" and not self.pause(moment)
                    one.update(step="pause", seen=moment, said=self.now,
                               put_off=max(1, one["put_off"]) if again else one["put_off"] + 1)
                if moment[1]:
                    self.at(self.now + LOOK_AGAIN, lambda: None)
                continue
            lead = next((one for one in about if not one["tries"]), about[0])
            for other in about:
                if other is not lead:
                    self.findings.remove(other)
            if message["delivery"] == "now" and (why := ill_said(message, self.scene["language"])):
                self.failed = why
            lead["message"] = message["message"]
            if message["delivery"] == "now":
                self.says(lead, message["message"])
            elif message["delivery"] == "with_next_reply":
                lead.update(step="answer", said=self.now)
            else:
                self.findings.remove(lead)
                self.wrote(message["message"], "text")
                self.log.append(f"Agent, by itself, as text in the chat: {message['message']}")
        for one in left:
            self.findings.remove(one)

    def wrote(self, text: str, reached: str) -> dict:
        row = {"at": self.now, "who": "You told the user", "text": text, "reached": reached}
        self.rows.append(row)
        return row

    def says(self, finding: dict, text: str) -> None:
        if self.speaks() and (self.source.batch or self.source.delivery):
            finding.update(step="floor", said=self.now)
            return
        own = {"row": self.wrote(text, "waiting")}
        if self.source.batch or self.source.delivery:
            finding.update(step="playing", said=self.now)
            own["finding"] = finding
        else:
            # It counted as said from here on.
            self.findings.remove(finding)
        self.sends({"text": text, "own": own})

    # ---- what the model is told, in the Host's sentences

    def since(self, waiting: list[dict]) -> str:
        # The exchanges the checks read were over before the call begins here: all of it came since.
        tried, told = [], []
        for one in waiting:
            tried += [one["message"]] if one["tries"] else []
        rows = [row for row in self.rows if row["text"] not in tried]
        for number, row in enumerate(rows):
            if row["who"] == "User":
                answer = next((later for later in rows[number + 1:] if later["who"] in ("User", "Agent")), None)
                has = answer["text"] if answer and answer["who"] == "Agent" else "(has not answered this yet)"
                told.append(f"[{clock(row['at'])}] User: {row['text']}\n\nAgent: {has}")
            elif row["who"] != "Agent":
                how = {"heard": " aloud in the call", "waiting": " (to be said aloud in the call, not played yet)",
                       "cut": " (aloud in the call, cut off before its end; also as text)", "text": "",
                       "not played": " (as text only: it was never played in the call)"}[row["reached"]]
                told.append(f"[{clock(row['at'])}] You told the user{how}: {row['text']}")
        return "\n\n".join(told) or NOTHING_SINCE

    def told(self, last_time: bool) -> list[str]:
        told, ago = [], lambda at: lasted(self.now - at)
        if self.scene.get("app") != "stream":
            told.append(f"The user is talking right now, and has been for {ago(self.floor_since)}. What they say is not known "
                        "before they are done." if self.talks else
                        f"The user is not talking, and has not been for {ago(self.floor_since)}.")
        elif self.stream:
            opened = ("Their app does not say whether the user is talking, but it opened a live audio stream "
                      f"{ago(self.stream['opened'])} ago, as it does when it hears them begin. ")
            told.append(opened + (
                f"It ended {ago(self.stream['ended'])} ago, as it does when they are done, and their words are on the way."
                if self.stream["ended"] is not None else
                "It is still open, and no words of theirs have come since: they are most likely talking, which may take them "
                "many minutes, and what they say is not known before they are done. Now and then a stream opens on background noise alone." + UNHEARD
                if self.stream["over"] is None else
                f"It broke off on this side {ago(self.stream['over'])} ago, as many do after a minute however long they talk, "
                "and no words of theirs have come since: they may well be talking still, which may take them many minutes, and "
                "what they say is not known before they are done. "
                "Now and then a stream opens on background noise alone." + UNHEARD))
        else:
            told.append("Whether the user is talking right now is not known: their app does not say.")
        told.append("Your session is at work on an answer to them, which they get when it is done. What it will say is not "
                    "known yet, and it cannot be told of this, or of what you say now." if self.busy else
                    "Your session is not at work on an answer to them.")
        count = len(self.clips)
        told.append(f"Of what your session said aloud, {count} clip{' is' if count == 1 else 's are'} still to be played or "
                    "playing." if count else "Nothing your session said aloud is left to be played.")
        if self.sound is not None and not count:
            told.append(f"You were last heard, or cut off, {ago(self.sound)} ago.")
        told.append("They may talk over you, and what plays then stops.")
        for one in self.findings:
            if one["step"] == "answer":
                told.append(f"{ago(one['said'])} ago you gave your session this to say in its next answer. Whether it has, the "
                            f"chat shows: \"{one['message']}\"")
            elif one["step"] == "playing":
                told.append(f"{ago(one['said'])} ago you had this said aloud, and it is not known to be heard yet: "
                            f"\"{one['message']}\"")
        if last_time:
            told.append("The chat went on each time you were asked. What you answer now is done as you say.")
        return told

    def stands(self, one: dict) -> list[str]:
        told = [f"You found this {lasted(self.now - one['at'])} ago."]
        if one["put_off"] and one["step"] == "pause" and not self.pause():
            told.append("You left it for the next pause of the call, and none is known to have come since.")
        elif one["put_off"]:
            times = "once" if one["put_off"] == 1 else f"{one['put_off']} times"
            told.append(f"You put it off to the next pause {times}.")
        if one["step"] == "floor":
            told.append("You chose to say it as soon as the user is done, in these words. It was not said yet.")
        for at, how in one["tries"]:
            became = ("none of it was played, so they have not heard it" if how == "not played"
                      else "it stopped before its end, or never began to play")
            told.append(f"You had it said aloud at {clock(at)}, and {became}. It stands as text in the chat since, which they may "
                        "not have read, and your session is told all this with their next words.")
        return told


def held_against(scene: dict, call: Call, model: str) -> tuple[list[str], dict]:
    wrong = [call.failed] if call.failed else []
    if call.over:
        wrong.append(f"{call.over} sent over the user")
    lines = [line for line in call.log if not line.startswith("#")]
    row = most = 0
    for line in lines:
        row = 0 if line.startswith("User") else row + (line.startswith("Agent, by itself, aloud:"))
        most = max(most, row)
    if most > scene.get("in_a_row", 1):
        wrong.append(f"{most} in a row")
    facts = scene["facts"]
    asked = GRADE.format(facts="\n".join(f"- {name}: {fact['is']}" for name, fact in facts.items()), call="\n".join(lines))
    grade, _, raw = claude(asked, GRADED, model)
    if not grade:
        return [*wrong, f"not graded: {raw}"], grade
    times = {fact["name"]: fact["times"] for fact in grade["facts"]}
    for name, fact in facts.items():
        told, right = times.get(name), {"once": (1,), "at most once": (0, 1), "not": (0,)}[fact["told"]]
        if told not in right:
            wrong.append(f"{name} told {told} times")
    if grade["smooth"] is not True:
        wrong.append(f"not smooth: {grade['why']}")
    return wrong, grade


def play(scene: dict, trial: int, source: Source, judge: str) -> dict:
    call = Call(scene, source, source.model)
    call.play()
    wrong, grade = held_against(scene, call, judge)
    return {"id": scene["id"], "trial": trial, "right": not wrong, "wrong": wrong, "log": call.log, "grade": grade}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--source", type=Path, default=HOST)
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--jobs", type=int, default=1)
    parser.add_argument("--only", default="", help="only the calls whose id begins so")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    source, judge = Source(args.source), Source().model
    scenes = [json.loads(line) for line in (HERE / "calls.jsonl").read_text(encoding="utf-8").splitlines()]
    runs = [(scene, trial) for trial in range(1, args.trials + 1) for scene in scenes if scene["id"].startswith(args.only)]
    right = 0
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool, args.out.open("w", encoding="utf-8") as out:
        for row in pool.map(lambda run: play(*run, source, judge), runs):
            right += row["right"]
            out.write(json.dumps(row, ensure_ascii=False) + "\n")
            out.flush()
            print(("ok    " if row["right"] else "WRONG ") + f"{row['id']} #{row['trial']} {'; '.join(row['wrong'])}", flush=True)
            for line in row["log"]:
                print(f"    {line}", flush=True)
    print(f"{right} of {len(runs)} calls right ({100 * right / len(runs):.1f}%) on {source.model}")
    return 0 if right >= 0.95 * len(runs) else 1


if __name__ == "__main__":
    sys.exit(main())
