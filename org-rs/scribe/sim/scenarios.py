"""What people do with a call and with its recording, what goes wrong with it, what somebody tries
who has no business there, and what has to be true each time."""
import base64
import concurrent.futures
import contextlib
import hashlib
import json
import re
import socket
import ssl
import struct
import time

from sandbox import NETWORKS, SPEECH, Agent, Device, Sandbox, Wrong, docker, kill, now

SPOKEN = json.loads((SPEECH / "speech.json").read_text())
LINES, TURNS = SPOKEN["lines"], SPOKEN["turns"]
# Each line has a word that is nowhere else. Where one of them is, somebody wrote down what was said.
MARKS = {
    "alice-01": "marmalade", "bob-01": "walrus", "alice-02": "lighthouse", "bob-02": "saxophone",
    "alice-03": "rhubarb", "bob-03": "zeppelin", "alice-04": "porcupine", "bob-04": "thimble",
    "alice-05": "periwinkle", "bob-05": "telescope", "alice-06": "chandelier", "bob-06": "aquarium",
    "alice-muted": "crocodile", "alice-before": "umbrella", "alice-after": "volcano", "alice-back": "dinosaur",
    "bob-before": "snowflake", "bob-after": "pineapple", "bob-back": "flamingo",
}
SCRIBE = re.compile("scribe:").match
# How far a time in the text may be off.
OFF_MS = 1_000


class Case:
    """What was expected of a scenario, and what happened."""

    def __init__(self, box: Sandbox):
        self.box = box
        self.proofs: list[dict] = []
        self.numbers: dict[str, object] = {}
        # By how many ms more than usual a network may delay what somebody asks for.
        self.late = 0

    def proves(self, what: str, expected: object, actual: object, is_so: bool) -> None:
        self.proofs.append({"what": what, "expected": expected, "actual": actual, "ok": is_so})
        if not is_so:
            raise Wrong(f"{what}: expected {expected!r}, and it was {actual!r}")

    def same(self, what: str, expected: object, actual: object) -> None:
        self.proves(what, expected, actual, expected == actual)

    def within(self, what: str, most: float, actual: float, least: float = 0) -> None:
        self.proves(what, f"{least} to {most}", actual, least <= actual <= most)

    def soon(self, what: str, seconds: float, expected: object, look) -> None:
        """It becomes so before this time is over."""
        begun = time.monotonic()
        while (actual := look()) != expected and time.monotonic() < begun + seconds:
            time.sleep(0.2)
        self.same(what, expected, actual)
        self.numbers[f"{what}, after ms"] = round((time.monotonic() - begun) * 1000)

    def stays(self, what: str, seconds: float, expected: object, look) -> None:
        """It is so all the time."""
        until = time.monotonic() + seconds
        while (actual := look()) == expected and time.monotonic() < until:
            time.sleep(0.3)
        self.same(what, expected, actual)


SCENARIOS: dict[str, dict] = {}


def scenario(seconds: float, last: bool = False):
    """`seconds` is about how long it takes. `last`: nobody can use the organization after it."""
    def keep(does):
        SCENARIOS[does.__name__] = {"does": does, "seconds": seconds, "last": last}
        return does
    return keep


def together(*all_of_them) -> list:
    with concurrent.futures.ThreadPoolExecutor(len(all_of_them)) as pool:
        return [one.result() for one in [pool.submit(does) for does in all_of_them]]


def until(at: int) -> None:
    time.sleep(max(0, at - now()) / 1000)


# What the scenarios have in common


def calls(case: Case, caller: Device, callee: Device, media: str = "audio") -> str:
    """Somebody calls, and the other one's phone rings."""
    room = case.box.dm(caller, callee)
    asked = now()
    called = caller.tell("call", room_id=room, media=media)
    call = called["call"] or {}
    case.same(f"{caller.person} calls and is let in", [201, "ringing", True],
              [called["status"], call.get("state"), called.get("joined")])
    rang = callee.wait("ring", 5, call_id=called["call_id"])
    case.within(f"{callee.name} rings, after ms", 3000 + case.late, rang["at"] - asked)
    return called["call_id"]


def answers(case: Case, callee: Device, call_id: str) -> int:
    asked = now()
    answered = callee.tell("answer", call_id=call_id)
    case.same(f"{callee.person} answers and is let in", [200, True], [answered["status"], answered.get("joined")])
    return asked


def ways_of(device: Device) -> list[dict]:
    """How somebody is connected to the media server: for what they send, and for what they get."""
    paths = device.tell("path")
    return [paths["sends"], paths["gets"]]


def talk(case: Case, caller: Device, callee: Device, media: str = "audio", within: float = 10) -> str:
    """They are in a call, hear each other, and see each other if it is one with pictures."""
    call_id = calls(case, caller, callee, media)
    asked = answers(case, callee, call_id)
    for one in (caller, callee):
        one.wait("state", within, call_id=call_id, state="active")
        heard = one.wait("audio", within, call_id=call_id)
        case.numbers[f"{one.person} hears the other, after ms"] = heard["at"] - asked
        if media == "video":
            seen = one.wait("video", within, call_id=call_id)
            case.numbers[f"{one.person} sees the other, after ms"] = seen["at"] - asked
    return call_id


def agree(case: Case, call_id: str, *people: Device) -> None:
    """Everybody wants it recorded, and so it is."""
    for one in people:
        said = one.tell("consent", call_id=call_id, answer="yes")
        case.same(f"{one.person} agrees to have it recorded", 200, said["status"])
    for one in people:
        one.wait("state", 15, call_id=call_id, transcript_state="recording")


def say(device: Device, line: str) -> tuple[str, int]:
    """Says a line, and pauses. Returns when it began."""
    done = device.tell("speak", line=line)
    time.sleep(done["ms"] / 1000 + 1.6)
    return line, done["at"]


def recite(box: Sandbox, turns: list[dict]) -> list[tuple[str, int]]:
    """Both say their lines, each at its time. Returns when each began."""
    people = {"alice": box.alice, "bob": box.bob}
    begin, said = now() + 300, []
    for turn in turns:
        until(begin + turn["at_ms"])
        done = people[LINES[turn["line"]]["speaker"]].tell("speak", line=turn["line"])
        said.append((turn["line"], done["at"]))
    until(max(at + LINES[line]["ms"] for line, at in said) + 1500)
    return said


class Ear:
    """Counts what arrives at somebody over a while."""

    def __init__(self, device: Device):
        self.device, self.sum = device, {"ms": 0, "sounds": 0, "theirs": 0, "own": 0, "pictures": 0, "unclear": 0}
        device.tell("measure")

    def look(self) -> dict:
        new = self.device.tell("measure")
        for name in self.sum:
            self.sum[name] += new[name]
        return new

    def part(self, sounds: int | None = None) -> float:
        """How much of the time the other one was heard, in percent. A sound is a fifth of a second of it."""
        sounds = self.sum["theirs"] if sounds is None else sounds
        return round(100 * sounds * 200 / max(1, self.sum["ms"]), 1)

    def hears(self, case: Case, what: str, least: float, most: float = 110) -> None:
        """Checks how much it was. One sound more or less at the ends of the time says nothing."""
        spare = self.part(1)
        most, least = round(most + spare, 1), round(least - spare, 1)
        case.within(f"{what}, in percent of the time", most, self.part(), least)


def hears_again(case: Case, device: Device, since: int, seconds: float = 15) -> None:
    """The other one is heard again, and stays so."""
    ear = Ear(device)
    case.soon(f"{device.person} hears the other again", seconds, True, lambda: ear.look()["theirs"] >= 1)
    case.numbers[f"{device.person} hears the other again, ms after the network was back"] = now() - since
    ear = Ear(device)
    time.sleep(3)
    ear.look()
    ear.hears(case, f"{device.person} hears the other after that", 85)


def the_call(device: Device, call_id: str) -> dict:
    status, body = device.ask("GET", f"/v1/calls/{call_id}")
    if status != 200:
        raise Wrong(f"{device.name} cannot read the call: {status} {body}")
    return body["call"]


def gone(case: Case, call_id: str) -> None:
    case.soon("the media server has no room for it any more", 5, False, lambda: call_id in case.box.media_rooms())


def hang_up(case: Case, who: Device, call_id: str, *others: Device, reason: str = "hangup") -> None:
    asked = now()
    said = who.tell("end", call_id=call_id)
    case.same(f"{who.person} hangs up", 200, said["status"])
    for one in (who, *others):
        over = one.wait("state", 5, call_id=call_id, state="ended")
        case.within(f"it is over for {one.name}, after ms", 2000 + case.late, over["at"] - asked, -50)
    case.same("why it ended", reason, the_call(who, call_id)["end_reason"])
    gone(case, call_id)


def kept(box: Sandbox, call_id: str) -> list[str]:
    """The files of sound that there are of a call."""
    return sorted(file.split("/")[1] for file in box.recordings() if file.startswith(f"{call_id}/"))


def recording_is(by: Device, call_id: str, *states: str, within: float = 60) -> dict:
    """The call, once its recording is one of these. An event only says that something of a call is
    another now, and whoever wants to know more reads the call."""
    ends = time.monotonic() + within
    while True:
        place, call = by.here(), the_call(by, call_id)
        if call["recording"] and call["recording"]["state"] in states:
            # They are told of it too. Whoever reads a call whose time is over may know it before that.
            by.wait("state", ends - time.monotonic(), call_id=call_id, revision=lambda told: told >= call["revision"])
            return call
        by.wait("state", ends - time.monotonic(), place, call_id=call_id)


def recording_of(case: Case, call_id: str, by: Device, soon: bool = True) -> dict:
    """The call, once what was recorded of it can be played. `soon`: nothing holds it up."""
    asked = now()
    call = recording_is(by, call_id, "ready", "failed")
    took = now() - asked
    case.same("what became of the recording", "ready", call["recording"]["state"])
    if soon:
        case.within("it can be played, ms after the end", 8000, took)
    case.numbers["it can be played, ms after the end"] = took
    case.numbers["what is missing in it"] = call["recording"]["gaps"]
    files = sorted(f"{name}.flac" for name in ("call", *(one["user_id"] for one in call["people"])))
    case.soon("of its sound, this is kept", 5, files, lambda: kept(case.box, call_id))
    return call


def heard_in(case: Case, call: dict, by: Device | Agent) -> list[dict]:
    """Downloads the recording, has somebody else write it out, and returns who said what, and when."""
    people = [one["user_id"] for one in call["people"]]
    sounds = {}
    for who in ("call", *people):
        path = f"/v1/calls/{call['call_id']}/recording" + ("" if who == "call" else f"?speaker={who}")
        status, kind, sounds[who] = by.download(path)
        case.same(f"{by.person} gets a file", [200, "audio/flac"], [status, kind])
    case.same("how long it is said to be, in bytes", len(sounds["call"]), call["recording"]["size_bytes"])
    heard = case.box.write_out(sounds)
    lasted = call["ended_at"] - call["active_at"]
    case.same("each file is as long as the call, in ms", dict.fromkeys(sounds, lasted), heard["ms"])
    case.same("the recording of the call is that of both, and nothing else", True, heard["is_together"])
    megabytes = sum(map(len, sounds.values())) / 1e6 / lasted * 3_600_000
    case.numbers["as much as an hour like this takes on the disk, in MB"] = round(megabytes)
    said = [{"speaker": who, "language": "en", **one} for who in people for one in heard["said"][who]]
    return sorted(said, key=lambda one: one["start_ms"])


def text_of(case: Case, call_id: str, soon: bool = True, by: Device | None = None, agent: Agent | None = None) -> dict:
    """What both of them read after one of them, alice if nobody else, has had the recording written
    out and has added the text. Or an `agent` of theirs does so."""
    box, by = case.box, by or case.box.alice
    call = recording_of(case, call_id, by, soon)
    path, writer = f"/v1/calls/{call_id}/transcript", agent or by
    added = writer.ask("PUT", path, {"segments": heard_in(case, call, writer)})
    case.same(f"{writer.person} adds the text", [201, "ready"],
              [added[0], added[1].get("call", {}).get("transcript_state")])
    text = box.expect(200, by, "GET", path)
    others = {one["user_id"] for one in call["people"]} - {by.user_id}
    other = next(one for one in box.devices if one.user_id in others)
    other.wait("state", 3, call_id=call_id, transcript_state="ready")
    case.same(f"{other.person} reads the same", text, box.expect(200, other, "GET", path))
    case.same("who added it", [by.user_id, agent and agent.name],
              [text["posted_by"][name] for name in ("user_id", "agent_name")])
    case.same("the text says what is missing, as the recording does", call["recording"]["gaps"], text["gaps"])
    return text


def written_of(pair: tuple[Device, Device], text: dict, said: list[tuple[str, int]]) -> list[dict]:
    """What the text has of each line that was said, and from when. What somebody says belongs to the
    line that they began last. The first of the two says alice's lines, and the other one bob's."""
    names = dict(zip((one.user_id for one in pair), ("alice", "bob")))
    lines = [{"who": LINES[line]["speaker"], "said": at, "text": "", "at": None} for line, at in said]
    for part in text["segments"]:
        at, who = text["started_at"] + part["start_ms"], names.get(part["speaker"])
        begun = [line for line in lines if line["who"] == who and line["said"] <= at + OFF_MS]
        if not begun:
            raise Wrong(f"nobody has said this: {part}")
        line = begun[-1]
        line["text"] = f"{line['text']} {part['text']}".strip()
        line["at"] = at if line["at"] is None else line["at"]
    return lines


def words(text: str) -> list[str]:
    return re.sub(r"[^\w' ]", " ", text.lower()).split()


def is_right(case: Case, text: dict, said: list[tuple[str, int]], pair: tuple[Device, Device] | None = None) -> None:
    """Every line has its words, its speaker and its time, and there is nothing else."""
    lines = written_of(pair or (case.box.alice, case.box.bob), text, said)
    case.same("who said what", [LINES[line]["text"] for line, _ in said], [line["text"] for line in lines])
    off = max(abs(line["at"] - line["said"]) for line in lines)
    case.within("how far a time is off, in ms", OFF_MS, off)
    case.numbers["how far a time is off, in ms"] = off


def missed_calls(box: Sandbox, call_id: str) -> list[dict]:
    return [one for one in box.pushes() if one["push"]["payload"].get("call_id") == call_id
            and one["push"]["payload"]["kind"] == "org-call-missed"]


def two(box: Sandbox, call_id: str) -> list[str]:
    """What alice and bob's phone are called at the media server."""
    return sorted(f"{one.user_id}:{one.device_id}" for one in (box.alice, box.bob))


# The whole of a call


def whole_call(case: Case, media: str) -> None:
    box = case.box
    alice, bob, desktop, carol, dave = box.devices
    room = box.dm(alice, bob)
    if not hasattr(box, "agent"):
        box.agent, box.stranger = Agent(box, alice, "agent-alice"), Agent(box, bob, "agent-bob")
        box.expect(201, alice, "POST", f"/v1/rooms/{room}/agents",
                   {"host_id": box.agent.host_id, "agent_name": box.agent.name, "history": "new"})

    # alice calls, and both devices of bob ring.
    asked = now()
    call_id = calls(case, alice, bob, media)
    rang = desktop.wait("ring", 5, call_id=call_id)
    case.within("bob-desktop rings, after ms", 3000, rang["at"] - asked)
    status, body = bob.ask("POST", f"/v1/calls/{call_id}/join", {})
    case.same("nobody gets in before the call is answered", [409, "not_answered"], [status, body["error"]])
    pushes = [one for one in box.pushes() if one["push"]["payload"].get("call_id") == call_id]
    case.same("the phone gets one push of the kind that rings", [["pg1.bob-voip", "voip", "10"]],
              [[one["grant"], one["push"]["pushType"], one["push"]["priority"]] for one in pushes])
    call = the_call(alice, call_id)
    # The relay takes no push that ends more than 45 seconds ahead, by its own clock. So the push
    # ends up to a second before the call stops ringing, and never after it.
    ends = pushes[0]["push"]["payload"]["expires_at"]
    case.within("the push ends before the ringing does, by ms", 1000, call["expires_at"] - ends)
    case.same("what the push says, and nothing more", {
        "kind": "org-call", "org_id": call["org_id"], "origin": "https://org-alpha.example.test", "call_id": call_id,
        "room_id": room, "caller_name": "alice", "media": media, "expires_at": ends,
    }, pushes[0]["push"]["payload"])

    # bob answers on the phone.
    asked = answers(case, bob, call_id)
    over = desktop.wait("ring_over", 5, call_id=call_id)
    case.within("bob-desktop stops ringing, after ms", 2000, over["at"] - asked)
    for one in (alice, bob):
        one.wait("state", 10, call_id=call_id, state="active")
        case.same(f"what {one.name} saw", ["ringing", "connecting", "active"], one.states(call_id))
    call = the_call(alice, call_id)
    joined = [person["joined_at"] for person in call["people"]]
    case.same("it is active once both are in it", True, all(joined) and call["active_at"] >= max(joined))
    for one in (alice, bob):
        ways = ways_of(one)
        case.same(f"{one.person} and the media server have agreed on keys", ["connected"] * 2,
                  [way["dtls"] for way in ways])
        case.numbers[f"the ways of {one.person}"] = [f"{way['kind']} {way['protocol']}, {way['cipher']}" for way in ways]
    for one in (alice, bob):
        heard = one.wait("audio", 5, call_id=call_id)
        case.within(f"{one.person} hears the other, ms after the answer", 2000, heard["at"] - asked)
        if media == "video":
            seen = one.wait("video", 5, call_id=call_id)
            case.numbers[f"{one.person} sees the other, ms after the answer"] = seen["at"] - asked

    # Half a minute of sound, and one of them agrees meanwhile. That is not enough.
    ears = [Ear(alice), Ear(bob)]
    bob.tell("consent", call_id=call_id, answer="yes")
    until_ms = now() + 30_000
    case.stays("one yes brings no recorder", 4, two(box, call_id), lambda: box.in_media_room(call_id))
    case.same("one yes records nothing", ["off", False],
              [the_call(alice, call_id)[name] for name in ("transcript_state", "recorded")])
    until(until_ms)
    for one in (alice, bob):
        case.numbers[f"the ways of {one.person}, half a minute later"] = [
            f"{way['kind']} {way['protocol']}" for way in ways_of(one)]
    for ear, other in zip(ears, (2, 1)):
        new, name = ear.look(), ear.device.person
        ear.hears(case, f"{name} hears the tone of the other", 98, 103)
        case.same(f"{name} does not hear their own", 0, ear.sum["own"])
        if media == "video":
            first, last = new["senders"].get(str(other), (0, 0))
            case.same(f"whose pictures {name} sees", [str(other)], sorted(new["senders"]))
            case.same(f"the pictures come to {name} in their order", False, new["backwards"])
            case.within(f"pictures a second at {name}", 16, new["pictures"] * 1000 / new["ms"], 10)
            case.numbers[f"pictures that came to {name}"] = f"{new['pictures']} of {last - first + 1}"

    # Both agree. They see that it is recorded before a word of it is.
    said = alice.tell("consent", call_id=call_id, answer="yes")
    case.same("alice agrees too", 200, said["status"])
    signs = []
    for one in (alice, bob):
        there = one.wait("person", 15, who=SCRIBE, there=True)
        case.same(f"who {one.person} sees come in", "Pod transcription", there["name"])
        signs.append(one.wait("sign", 15, shown=True)["at"])
        one.wait("state", 15, call_id=call_id, transcript_state="recording")
        case.same(f"{one.person} reads that some of it is recorded", True, the_call(one, call_id)["recorded"])

    lines = recite(box, TURNS)
    # Of whom there is a recording, and since when. The names of the files say it. Those of the first
    # half a minute are packed by now.
    parts = [file.split(".") for file in kept(box, call_id) if file.endswith((".pcm", ".flac"))]
    hang_up(case, alice, call_id, bob, desktop)
    text = text_of(case, call_id, agent=box.agent if media == "video" else None)
    began = box.sql("SELECT min(start_ms) FROM call_windows WHERE call_id = ?", call_id)[0][0]
    case.same("both saw the sign before anything was recorded", True, max(signs) <= began)
    since = {who: min(int(part[1]) for part in parts if part[0] == who) for who in {part[0] for part in parts}}
    case.same("who is recorded", sorted([alice.user_id, bob.user_id]), sorted(since))
    # Nothing says so when less than this is missing.
    case.within("the recording of the last one begins, ms after both could see it", 500, max(since.values()) - began, -50)
    is_right(case, text, lines)
    case.same("nothing is missing", [], text["gaps"])
    who_gets_it(case, call_id, text)


def who_gets_it(case: Case, call_id: str, text: dict) -> None:
    """Who can get the recording, read the text and find it, and who cannot."""
    box = case.box
    alice, bob, _, carol, dave = box.devices
    room, art, call = box.dm(alice, bob), text["artifact_id"], f"/v1/calls/{call_id}"
    word = next(word for word in MARKS.values() if any(word in part["text"] for part in text["segments"]))
    here = f"/v1/artifacts?scope=room:{room}&kind=call_transcript&q={word}"

    def found(answer: tuple[int, object]) -> list[str]:
        return [one["artifact_id"] for one in answer[1].get("artifacts", [])]

    for one in (alice, bob):
        status, page = one.ask("GET", f"/v1/artifacts/{art}")
        case.same(f"{one.person} opens it", [200, f"room:{room}", "call_transcript", "text/markdown"],
                  [status, page.get("scope"), page.get("artifact_kind"), page.get("content_type")])
        case.same("what is in the text and not on the page", [],
                  [part for part in text["segments"] if part["text"] not in page["content"]])
        case.same(f"{one.person} finds it by a word", True, art in found(one.ask("GET", here)))
    case.same("the agent that alice brought in reads it, and gets the recording", [200, 200],
              [box.agent.ask("GET", f"/v1/artifacts/{art}")[0], box.agent.download(f"{call}/recording")[0]])

    doors = [("GET", call), ("GET", f"{call}/recording"), ("GET", f"{call}/recording?speaker={alice.user_id}"),
             ("DELETE", f"{call}/recording"), ("GET", f"{call}/transcript"),
             ("PUT", f"{call}/transcript", {"text": "Not theirs."}), ("DELETE", f"{call}/transcript"),
             ("GET", f"/v1/rooms/{room}/calls"), ("GET", f"/v1/artifacts/{art}"), ("GET", here)]
    for one in (carol, dave):
        case.same(f"{one.person}, who runs the organization, is not let in", [403] * len(doors),
                  [one.ask(*door)[0] for door in doors])
        case.same(f"{one.person} finds nothing by a word", [], found(one.ask("GET", f"/v1/artifacts?q={word}")))
    case.same("an agent whom nobody brought in is not let in", [403] * len(doors),
              [box.stranger.ask(*door)[0] for door in doors])
    case.same("it finds nothing by a word", [], found(box.stranger.ask("GET", f"/v1/artifacts?q={word}")))
    case.same("carol never heard of the call", [], [line for line in carol.heard(("state", "ring", "event"))
                                                    if call_id in json.dumps(line)])


@scenario(100)
def audio_call(case: Case) -> None:
    """alice calls bob. They talk, and have it recorded. Then alice has it written out."""
    whole_call(case, "audio")


@scenario(100)
def video_call(case: Case) -> None:
    """The same, and they see each other. An agent of alice writes it out for her."""
    whole_call(case, "video")


# How a call can go


@scenario(6)
def decline(case: Case) -> None:
    """bob declines, and every device is quiet."""
    box = case.box
    call_id = calls(case, box.alice, box.bob)
    box.desktop.wait("ring", 5, call_id=call_id)
    asked = now()
    case.same("bob declines", 200, box.bob.tell("decline", call_id=call_id)["status"])
    over = box.desktop.wait("ring_over", 5, call_id=call_id, state="declined")
    case.within("bob-desktop stops ringing, after ms", 2000, over["at"] - asked)
    # The media server may put her out before she hears why.
    box.alice.wait("state", 5, call_id=call_id, state="declined")
    for one in (box.alice, box.bob, box.desktop):
        case.same(f"what {one.name} saw", ["ringing", "declined"], one.states(call_id))
    gone(case, call_id)
    case.stays("bob is not told that he missed it", 3, [], lambda: missed_calls(box, call_id))


@scenario(9)
def cancel(case: Case) -> None:
    """alice hangs up while it rings. bob is told once that he missed a call."""
    box = case.box
    call_id = calls(case, box.alice, box.bob)
    box.desktop.wait("ring", 5, call_id=call_id)
    case.same("alice hangs up", 200, box.alice.tell("cancel", call_id=call_id)["status"])
    for one in (box.bob, box.desktop):
        one.wait("ring_over", 2, call_id=call_id, state="cancelled")
    for one in (box.alice, box.bob, box.desktop):
        case.same(f"what {one.name} saw", ["ringing", "cancelled"], one.states(call_id))
    case.soon("bob is told that he missed it", 5, 1, lambda: len(missed_calls(box, call_id)))
    case.same("what he is told", "Missed call from alice",
              missed_calls(box, call_id)[0]["push"]["payload"]["aps"]["alert"]["body"])
    gone(case, call_id)
    case.stays("he is told once", 3, 1, lambda: len(missed_calls(box, call_id)))


@scenario(14)
def busy(case: Case) -> None:
    """bob talks with dave when alice calls."""
    box = case.box
    call_id = talk(case, box.dave, box.bob)
    ear = Ear(box.bob)
    status, body = box.alice.ask("POST", f"/v1/rooms/{box.dm(box.alice, box.bob)}/calls",
                                 {"media": "audio", "client_nonce": "while-busy"})
    case.same("alice hears that he is busy", [409, "busy"], [status, body["error"]])
    case.same("alice does not hear with whom", False, "dave" in json.dumps(body) or box.dave.user_id in json.dumps(body))
    time.sleep(3)
    ear.look()
    ear.hears(case, "bob hears dave as before", 90)
    case.same("nothing else rings at bob", [], [line for one in (box.bob, box.desktop) for line in one.heard("ring")
                                                if line["call_id"] != call_id])
    hang_up(case, box.dave, call_id, box.bob)


@scenario(40)
def two_calls(case: Case) -> None:
    """alice talks with bob, and carol with dave, at the same time. Each call has a text of its own.
    carol and dave agreed to that when they joined, and nobody asks them."""
    box = case.box
    pairs = [(box.alice, box.bob), (box.carol, box.dave)]
    lines = [["alice-01", "bob-01", "alice-02", "bob-02"], ["alice-03", "bob-03", "alice-04", "bob-04"]]
    ids, said = [talk(case, box.alice, box.bob), calls(case, box.carol, box.dave)], [[], []]
    answers(case, box.dave, ids[1])
    # dave knows bob by his tone and not carol, so it is she who says that sound arrives.
    box.carol.wait("audio", 10, call_id=ids[1])
    for one in pairs[1]:
        one.wait("state", 15, call_id=ids[1], transcript_state="recording")
    case.same("carol and dave agreed when they joined", [["yes", "standing"]] * 2,
              [[person["consent"], person["consent_source"]] for person in the_call(box.carol, ids[1])["people"]])
    agree(case, ids[0], *pairs[0])
    for turn in range(4):
        # alice and carol speak at the same time, and then bob and dave.
        for which, pair in enumerate(pairs):
            line = lines[which][turn]
            said[which].append((line, pair[turn % 2].tell("speak", line=line)["at"]))
        time.sleep(max(LINES[one[turn]]["ms"] for one in lines) / 1000 + 1.6)
    for call_id, (one, other) in zip(ids, pairs):
        hang_up(case, one, call_id, other)
    for call_id, pair, theirs in zip(ids, pairs, said):
        text = text_of(case, call_id, by=pair[0])
        is_right(case, text, theirs, pair=pair)
        case.same("nothing is missing", [], text["gaps"])
    case.same("alice and carol get nothing of each other's", [403] * 4,
              [one.ask("GET", f"/v1/calls/{other}/{what}")[0] for (one, _), other in zip(pairs, reversed(ids))
               for what in ("recording", "transcript")])


def nobody_answers(case: Case, meanwhile=None) -> None:
    box = case.box
    call_id = calls(case, box.alice, box.bob)
    if meanwhile:
        meanwhile()
    over = box.alice.wait("state", 55, call_id=call_id, state="missed")
    call = the_call(box.alice, call_id)
    case.same("it ends at its limit and not when somebody looked", call["expires_at"], call["ended_at"])
    case.same("it rings for 45 s", 45_000, call["expires_at"] - call["created_at"])
    case.within("alice hears of it, ms after that", 3000, over["at"] - call["expires_at"])
    for one in (box.bob, box.desktop):
        one.wait("ring_over", 3, call_id=call_id, state="missed")
    case.soon("bob is told that he missed it", 8, 1, lambda: len(missed_calls(box, call_id)))
    gone(case, call_id)
    case.stays("he is told once", 3, 1, lambda: len(missed_calls(box, call_id)))


@scenario(52)
def missed(case: Case) -> None:
    """Nobody answers."""
    nobody_answers(case)


@scenario(52)
def missed_over_a_restart(case: Case) -> None:
    """Nobody answers, and the organization server is restarted while it rings."""
    def restart() -> None:
        time.sleep(5)
        # As an operator does it, with the time that its container gives it. It takes 5 s of that. Were Docker
        # to end it just when it ends by itself, it might take the new one for the old one, and its network away.
        docker("restart", case.box.service("pod-org-host"))
        case.box.until_there(30)
    nobody_answers(case, restart)


@scenario(20)
def both_call_at_once(case: Case) -> None:
    """alice and bob call each other in the same moment. It is one call, and both are in it."""
    box = case.box
    room = box.dm(box.alice, box.bob)
    for _ in range(5):
        one, other = together(lambda: box.alice.tell("call", room_id=room, media="audio"),
                              lambda: box.bob.tell("call", room_id=room, media="audio"))
        call_id = one["call_id"]
        case.same("both are in one call", [call_id, call_id], [one["call_id"], other["call_id"]])
        case.same("one of them called and the other one came along", [[200, True, True], [201, False, True]],
                  sorted([said["status"], said["crossed"], said["joined"]] for said in (one, other)))
        for who in (box.alice, box.bob):
            who.wait("state", 10, call_id=call_id, state="active")
            who.wait("audio", 10, call_id=call_id)
        hang_up(case, box.bob, call_id, box.alice)


@scenario(9)
def two_devices_answer(case: Case) -> None:
    """bob answers on both of his devices at once. One is let in."""
    box = case.box
    call_id = calls(case, box.alice, box.bob)
    box.desktop.wait("ring", 5, call_id=call_id)
    phone, desktop = together(lambda: box.bob.tell("answer", call_id=call_id),
                              lambda: box.desktop.tell("answer", call_id=call_id))
    case.same("one is let in and the other one is told why not", [[200, None], [409, "answered_elsewhere"]],
              sorted([said["status"], said["error"]] for said in (phone, desktop)))
    inside = box.bob if phone["status"] == 200 else box.desktop
    inside.wait("audio", 10, call_id=call_id)
    box.alice.wait("audio", 10, call_id=call_id)
    case.same("who is in the room", sorted(f"{one.user_id}:{one.device_id}" for one in (box.alice, inside)),
              box.in_media_room(call_id))
    hang_up(case, inside, call_id, box.alice)


@scenario(20)
def asleep(case: Case) -> None:
    """No app of bob runs. What the push says is enough to ring and to answer."""
    box = case.box
    room = box.dm(box.alice, box.bob)
    together(box.bob.stop, box.desktop.stop)
    try:
        call_id = box.alice.tell("call", room_id=room, media="audio")["call_id"]

        def pushed() -> list[dict]:
            return [one["push"]["payload"] for one in box.pushes() if one["push"]["payload"].get("call_id") == call_id]

        case.soon("the phone gets one push", 3, 1, lambda: len(pushed()))
        # The app is started by it, and knows nothing but what it says.
        push = pushed()[0]
        box.bob.start(listen=False)
        status, body = box.bob.ask("GET", f"/v1/calls/{push['call_id']}")
        case.same("the call still rings", [200, "ringing"], [status, body["call"]["state"]])
        answers(case, box.bob, push["call_id"])
        for one in (box.alice, box.bob):
            one.wait("audio", 10, call_id=call_id)
        hang_up(case, box.alice, call_id)
        box.bob.wait("cut_off", 5, call_id=call_id)
        # The same push once more, long after.
        status, body = box.bob.ask("GET", f"/v1/calls/{push['call_id']}")
        case.same("a push that comes late rings no more", [200, "ended"], [status, body["call"]["state"]])
        said = box.bob.tell("answer", call_id=call_id)
        case.same("and nobody can answer it", [409, "call_over"], [said["status"], said["error"]])
    finally:
        box.bob.stop()
        together(box.bob.start, box.desktop.start)


# When the network or a server fails


@scenario(50)
def drop_short(case: Case) -> None:
    """bob has no network for 8 s. It is the same call afterwards, and the text says what is missing."""
    box = case.box
    call_id = talk(case, box.alice, box.bob, "video")
    agree(case, call_id, box.alice, box.bob)
    said = [say(box.alice, "alice-before"), say(box.bob, "bob-before")]
    ear, place = Ear(box.alice), box.alice.here()
    cut, back = box.bob.cut(8)
    heard = ear.look()
    # It takes a while until he is cut off, and until somebody looks afterwards. She may hear him then.
    connected = heard["ms"] - (back - cut)
    case.within("alice hears him while he has no network, in ms", 1500, heard["theirs"] * 200 - connected, -10_000)
    for one in (box.alice, box.bob):
        hears_again(case, one, back)
        ear = Ear(one)
        case.soon(f"{one.person} sees the other again", 5, True, lambda: ear.look()["pictures"] > 0)
    case.numbers["what alice's app was told meanwhile"] = [
        [line["say"], line.get("quality") or line.get("what"), line["at"] - cut] for line in
        box.alice.heard(("quality", "track", "person", "reconnecting", "reconnected"), place)]
    case.numbers["what bob's app was told meanwhile"] = [
        [line["say"], line["at"] - cut] for line in box.bob.heard(("reconnecting", "reconnected", "cut_off", "joined"))
        if line["at"] >= cut]
    said += [say(box.alice, "alice-back"), say(box.bob, "bob-back")]
    for one in (box.alice, box.bob):
        case.same(f"what {one.name} saw", ["ringing", "connecting", "active"], one.states(call_id))
    hang_up(case, box.alice, call_id, box.bob)
    text = text_of(case, call_id)
    is_right(case, text, said)
    case.same("the text says that bob was cut off, once", [["connection_lost", box.bob.user_id]],
              [[gap["reason"], gap["speaker"]] for gap in text["gaps"]])
    gap = text["gaps"][0]
    case.within("from when, ms after the cut", 1500, text["started_at"] + gap["start_ms"] - cut, -1500)
    case.within("until when, ms after he was back", 6000, text["started_at"] + gap["end_ms"] - back, -1500)


@scenario(65)
def drop_long(case: Case) -> None:
    """bob has no network for 40 s. The call ends, and what was said before is in the text."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    said = [say(box.alice, "alice-before"), say(box.bob, "bob-before")]
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        cutting = pool.submit(box.bob.cut, 40)
        over = box.alice.wait("state", 45, call_id=call_id, state="ended")
        cut, back = cutting.result()
    call = the_call(box.alice, call_id)
    case.same("why it ended", "connection_lost", call["end_reason"])
    # He has 30 s to come back, and never less. The media server sees 17.5 to 22 s later that he is
    # gone, and the server counts as if that had taken the shortest time.
    case.within("when it ended, ms after the cut", 37_500, call["ended_at"] - cut, 30_000)
    case.within("when alice hears of it, ms after the cut", 39_500, over["at"] - cut)
    box.bob.wait("state", 25, call_id=call_id, state="ended")
    gone(case, call_id)
    text = text_of(case, call_id)
    is_right(case, text, said)
    case.same("the text says that bob was cut off", [["connection_lost", box.bob.user_id]],
              [[gap["reason"], gap["speaker"]] for gap in text["gaps"]])


@scenario(25)
def new_address(case: Case) -> None:
    """bob's phone goes to another network in the middle of a call."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    network, where = f"{box.name}_bob", f"{box.net}.{NETWORKS['bob'] + 14}"
    docker("network", "disconnect", network, box.bob.container)
    docker("network", "connect", "--ip", where, network, box.bob.container)
    box.bob.find_front()
    back = now()
    for one in (box.bob, box.alice):
        hears_again(case, one, back, 25)
        case.same(f"what {one.name} saw", ["ringing", "connecting", "active"], one.states(call_id))
    case.numbers["what bob's app was told"] = [line["say"] for line in box.bob.heard(
        ("reconnecting", "reconnected", "cut_off", "joined"))]
    case.same("who is in the room", two(box, call_id), box.in_media_room(call_id))
    # So bob's phone hears of the end only if it hears from the server again.
    hang_up(case, box.alice, call_id, box.bob)


@scenario(25)
def phone_stands_still(case: Case) -> None:
    """bob's phone stands still for a moment in the middle of each thing that he says. The text has
    all of it nevertheless, and in the same words."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    said, stood = [], []
    for line, ms in (("bob-01", 100), ("bob-03", 150), ("bob-06", 250)):
        done = box.bob.tell("speak", line=line)
        until(done["at"] + done["ms"] // 2)
        stood.append(box.bob.stand_still(ms))
        until(done["at"] + done["ms"] + 2_000)
        said.append((line, done["at"]))
    case.numbers["for how long it stood still, in ms"] = stood
    hang_up(case, box.alice, call_id, box.bob)
    is_right(case, text_of(case, call_id), said)


@scenario(25)
def phone_stands_still_for_long(case: Case) -> None:
    """alice's phone stands still for a second and a half while she says something. The text has what
    she said before that and after it, and in between it says that she was not heard. No words are
    made up for it, and what bob says is not touched."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    done = box.alice.tell("speak", line="alice-05")
    until(done["at"] + 1_500)
    began = now()
    stood = box.alice.stand_still(1_500)
    case.numbers["for how long it stood still, in ms"] = stood
    until(done["at"] + done["ms"] + stood + 2_000)
    bobs = say(box.bob, "bob-back")
    hang_up(case, box.alice, call_id, box.bob)
    text = text_of(case, call_id)
    is_right(case, {**text, "segments": [part for part in text["segments"] if part["speaker"] == box.bob.user_id]}, [bobs])
    case.same("what the text says of the time in between", [["connection_lost", box.alice.user_id]],
              [[gap["reason"], gap["speaker"]] for gap in text["gaps"]])
    gap = text["gaps"][0]
    case.within("from when, ms after it stood still", 500, text["started_at"] + gap["start_ms"] - began, -300)
    case.within("for how long, in ms", stood + 300, gap["end_ms"] - gap["start_ms"], stood - 300)
    hers = [part for part in text["segments"] if part["speaker"] == box.alice.user_id]
    case.numbers["what the text has of her"] = hers
    before = [part["text"] for part in hers if part["start_ms"] <= gap["start_ms"]]
    after = [part["text"] for part in hers if part["start_ms"] > gap["start_ms"]]
    line = words(LINES["alice-05"]["text"])
    first, rest = words(" ".join(before)), words(" ".join(after))
    case.same("she said this before it", line[:len(first)], first)
    case.same("and this after it", line[len(line) - len(rest):], rest)
    case.same("and something of both is there", [True, True], [len(first) >= 2, len(rest) >= 2])
    case.same("no word of hers is there twice", True, len(first) + len(rest) <= len(line))


@scenario(45)
def app_killed(case: Case) -> None:
    """The app of bob's phone is gone and started again, and goes back into the call. The text has
    what they said before and after that, and everything once."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    said = [say(box.alice, "alice-before"), say(box.bob, "bob-before")]
    before = box.alice.here()
    killed = now()
    box.bob.kill()
    place = box.bob.here()
    box.bob.start()
    found = box.bob.wait("state", 10, place, state="active")
    case.same("the app finds the call that it was in", call_id, found["call_id"])
    joined = box.bob.tell("join", call_id=call_id)
    case.same("it gets another way in", [200, True], [joined["status"], joined.get("joined")])
    case.within("it is back, after ms", 20_000, now() - killed)
    for one in (box.bob, box.alice):
        hears_again(case, one, killed)
    box.alice.wait("state", 5, before, call_id=call_id, transcript_state="recording")
    said += [say(box.alice, "alice-back"), say(box.bob, "bob-back")]
    case.same("it was one call all the time", ["ringing", "connecting", "active"], box.alice.states(call_id))
    hang_up(case, box.bob, call_id, box.alice)
    text = text_of(case, call_id)
    is_right(case, text, said)
    # That nothing came from bob for a moment may be in the text or not: he was away for about as
    # long as it takes to be missed.
    others = [gap for gap in text["gaps"] if gap["speaker"] != box.bob.user_id]
    case.same("what else is missing", [], [gap for gap in others if gap["reason"] != "paused"])
    # It paused until his app had shown the sign again. That is named if it took a second.
    case.within("for how long it paused, in ms", 2000, sum(gap["end_ms"] - gap["start_ms"] for gap in others))


@scenario(50)
def media_server_restarted(case: Case) -> None:
    """The media server is restarted. They find each other again, or the call ends."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    docker("restart", "--time", "1", box.service("livekit"))
    back = now()
    # What they heard before that does not count.
    ears = [Ear(box.alice), Ear(box.bob)]

    def how_it_went() -> str:
        call = the_call(box.alice, call_id)
        if call["state"] != "active":
            return f"{call['state']}, {call['end_reason']}"
        heard = [ear.look()["theirs"] for ear in ears]
        return "they hear each other again" if all(heard) else "they hear nothing"

    went = ""
    while now() < back + 50_000:
        with contextlib.suppress(Wrong):
            went = how_it_went()
            if went != "they hear nothing":
                break
        time.sleep(1)
    case.proves("the call does not stay as if nothing had happened",
                ["they hear each other again", "failed, server_lost"], went,
                went in ("they hear each other again", "failed, server_lost"))
    case.numbers["until then, ms after the media server was back"] = now() - back
    if went == "they hear each other again":
        hang_up(case, box.alice, call_id, box.bob)


@scenario(55)
def recorder_killed(case: Case) -> None:
    """The recorder dies in the middle of a call and comes back. The text says what is missing."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    said = [say(box.alice, "alice-before"), say(box.bob, "bob-before")]
    place = box.alice.here()
    killed = kill(box.service("scribe"))
    time.sleep(3)
    docker("start", box.service("scribe"))
    again = box.alice.wait("state", 40, place, call_id=call_id, transcript_state="recording")
    case.numbers["it records again, after ms"] = again["at"] - killed
    said += [say(box.alice, "alice-back"), say(box.bob, "bob-back")]
    hang_up(case, box.alice, call_id, box.bob)
    text = text_of(case, call_id)
    is_right(case, text, said)
    case.same("the text says that something is missing", ["transcriber_restarted"], [gap["reason"] for gap in text["gaps"]])
    gap = text["gaps"][0]
    case.within("from when, ms after it died", 500, text["started_at"] + gap["start_ms"] - killed, -1500)
    case.within("until when, ms after it recorded again", 500, text["started_at"] + gap["end_ms"] - again["at"], -500)


@scenario(35)
def recorder_killed_at_the_end(case: Case) -> None:
    """It dies, and the call is over before anybody can notice. The text says that the end is missing."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    said = [say(box.alice, "alice-before"), say(box.bob, "bob-before")]
    killed = kill(box.service("scribe"))
    say(box.alice, "alice-after")
    hang_up(case, box.alice, call_id, box.bob)
    docker("start", box.service("scribe"))
    text = text_of(case, call_id, soon=False)
    is_right(case, text, said)
    case.same("the text says that something is missing", ["recording_lost"], [gap["reason"] for gap in text["gaps"]])
    gap = text["gaps"][0]
    case.within("from when, ms after it died", 500, text["started_at"] + gap["start_ms"] - killed, -1500)
    case.within("until when, ms before the end", 500, text["duration_ms"] - gap["end_ms"])


@scenario(60)
def no_room_to_record(case: Case) -> None:
    """The disks are full in the middle of a call. The two go on without a recording, and can write to
    each other as before. Once there is room again, the rest is recorded, and nobody had to do anything."""
    box, pair = case.box, (case.box.alice, case.box.bob)
    room = f"/v1/rooms/{box.dm(*pair)}"

    def transcript() -> list[str]:
        call = the_call(box.alice, call_id)
        return [call["transcript_state"], call["transcript_detail"]]

    def needs_somebody() -> list[object]:
        """What dave is asked to look at, who owns the organization."""
        status, said = box.dave.ask("GET", "/v1/org/attention")
        return sorted([item["id"], item.get("level")] for item in said["items"]) if status == 200 else [status]

    case.same("dave has nothing to do", [], needs_somebody())
    call_id = talk(case, *pair)
    agree(case, call_id, *pair)
    said = [say(box.alice, "alice-before"), say(box.bob, "bob-before")]
    place = [one.here() for one in pair]
    with box.full_disks():
        for one, since in zip(pair, place):
            one.wait("sign", 10, since, shown=False)
        case.soon("the two read why", 5, ["off", "no_room"], transcript)
        case.soon("the recorder is out", 5, two(box, call_id), lambda: box.in_media_room(call_id))
        since = box.alice.here()
        say(box.alice, "alice-after")
        wrote = box.logs("scribe")
        say(box.bob, "bob-after")
        ear = Ear(box.bob)
        time.sleep(3)
        ear.look()
        ear.hears(case, "bob hears alice as before", 85)
        case.same("what they write is kept", 201, box.alice.ask("POST", f"{room}/messages", {"body": "We go on without it."})[0])
        read = box.expect(200, box.bob, "GET", f"{room}/history")["messages"]
        case.same("and read", "We go on without it.", read[-1]["body"])
        case.same("dave has to make room", [["disk:files", "full"], ["disk:recordings", "full"]], needs_somebody())
        case.same("nothing of the call is another than before", [], box.alice.heard("state", since, call_id=call_id))
        case.same("the recorder does not try again and again", wrote, box.logs("scribe"))
        since = box.alice.here()
    box.alice.wait("state", 30, since, call_id=call_id, transcript_state="recording")
    said += [say(box.alice, "alice-back"), say(box.bob, "bob-back")]
    hang_up(case, box.alice, call_id, box.bob)
    text = text_of(case, call_id)
    is_right(case, text, said)
    case.same("the text says why something is missing", ["no_room"], [gap["reason"] for gap in text["gaps"]])
    case.same("dave has nothing to do any more", [], needs_somebody())


@scenario(80)
def poor_network(case: Case) -> None:
    """Every twentieth packet of both is lost, and all of them take a fifth of a second longer."""
    box = case.box
    for one in (box.alice, box.bob):
        one.meddle("tc qdisc add dev eth0 root netem delay 200ms loss 5%")
    # The first packet of one in 400 connections is lost twice. TCP sends it again after three seconds.
    case.late = 3000
    try:
        call_id = talk(case, box.alice, box.bob)
        agree(case, call_id, box.alice, box.bob)
        # Where somebody speaks, their quiet tone is lost below it. Of speech, the text is the proof.
        ears = [Ear(box.alice), Ear(box.bob)]
        time.sleep(10)
        for ear in ears:
            ear.look()
            ear.hears(case, f"{ear.device.person} hears the other", 85)
        said = recite(box, TURNS)
        hang_up(case, box.alice, call_id, box.bob)
        text = text_of(case, call_id)
        is_right(case, text, said)
        case.same("nobody was cut off", [], text["gaps"])
    finally:
        for one in (box.alice, box.bob):
            one.meddle("tc qdisc del dev eth0 root")


@contextlib.contextmanager
def closed(devices: tuple[Device, ...], *rules: str):
    """A network that lets this through no more."""
    for one in devices:
        one.meddle("; ".join(f"iptables -A OUTPUT ! -o lo {rule} -j DROP" for rule in rules))
    try:
        yield
    finally:
        for one in devices:
            one.meddle("; ".join(f"iptables -D OUTPUT ! -o lo {rule} -j DROP" for rule in rules))


def other_ways(case: Case, blocked: tuple[Device, ...], rules: tuple[str, ...], expected: dict[str, str]) -> None:
    """They hear each other though some ways are closed. `expected`: how each of them is connected."""
    box = case.box
    with closed(blocked, *rules):
        call_id = talk(case, box.alice, box.bob, within=18)
        ways = {one.person: ways_of(one) for one in (box.alice, box.bob)}
        case.numbers["the ways"] = {who: [f"{way['kind']} {way['protocol']}" for way in both]
                                    for who, both in ways.items()}
        case.same("how each of them is connected, to send and to get",
                  {who: [way, way] for who, way in expected.items()},
                  {who: ["relay" if way["kind"] == "relay" else way["protocol"] for way in both]
                   for who, both in ways.items()})
        ears = [Ear(box.alice), Ear(box.bob)]
        time.sleep(4)
        for ear in ears:
            ear.look()
            ear.hears(case, f"{ear.device.person} hears the other", 95)
        hang_up(case, box.bob, call_id, box.alice)


@scenario(20)
def no_udp_at_one(case: Case) -> None:
    """The network of bob lets no UDP through."""
    other_ways(case, (case.box.bob,), ("-p udp",), {"alice": "udp", "bob": "tcp"})


@scenario(20)
def no_udp_at_both(case: Case) -> None:
    """Neither network lets UDP through."""
    other_ways(case, (case.box.alice, case.box.bob), ("-p udp",), {"alice": "tcp", "bob": "tcp"})


@scenario(20)
def only_the_relay(case: Case) -> None:
    """The network of bob lets nothing through but the relay and the web."""
    other_ways(case, (case.box.bob,), ("-p udp ! --dport 3478", "-p tcp --dport 7881"),
               {"alice": "udp", "bob": "relay"})


# What each of them can do in it


@scenario(35)
def muted(case: Case) -> None:
    """alice says something while she is muted. bob does not hear it, and it is not recorded."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    her = f"{box.alice.user_id}:{box.alice.device_id}"
    said = [say(box.alice, "alice-before")]
    box.alice.tell("mute", on=True)
    box.bob.wait("track", 3, what="muted", who=her, kind="audio")
    time.sleep(0.6)
    ear = Ear(box.bob)
    say(box.alice, "alice-muted")
    ear.look()
    case.same("bob hears nothing of her meanwhile", 0, ear.sum["theirs"])
    box.alice.tell("mute", on=False)
    box.bob.wait("track", 3, what="unmuted", who=her, kind="audio")
    time.sleep(1)
    said.append(say(box.alice, "alice-back"))
    hang_up(case, box.alice, call_id, box.bob)
    text = text_of(case, call_id)
    is_right(case, text, said)
    case.same("to be quiet is no gap", [], text["gaps"])


@scenario(25)
def quiet_rooms(case: Case) -> None:
    """Phones send next to nothing while nobody speaks. Nobody takes that for a network that is gone."""
    box = case.box
    both = (box.alice, box.bob)
    for one in both:
        one.tell("hush")
    try:
        call_id = calls(case, box.alice, box.bob)
        answers(case, box.bob, call_id)
        for one in both:
            one.wait("state", 10, call_id=call_id, state="active")
        agree(case, call_id, *both)
        said = [say(box.alice, "alice-before")]
        before = [one.tell("measure")["sent_packets"] for one in both]
        time.sleep(8)
        for one, sent in zip(both, before):
            case.within(f"packets that {one.name} sends in 8 s, of 400", 60, one.tell("measure")["sent_packets"] - sent, 10)
        said += [say(box.bob, "bob-before"), say(box.alice, "alice-back")]
        hang_up(case, box.alice, call_id, box.bob)
        text = text_of(case, call_id)
        is_right(case, text, said)
        case.same("to say nothing is no gap", [], text["gaps"])
    finally:
        for one in both:
            one.tell("hush", on=False)


@scenario(40)
def camera(case: Case) -> None:
    """alice turns her camera on and off three times in a call that began without pictures. Then bob
    turns on his while he sees her."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    ear = Ear(box.bob)
    for turn in ("once", "twice", "three times"):
        box.alice.tell("camera", on=True)
        case.soon(f"bob sees her ({turn})", 2, True, lambda: ear.look()["pictures"] > 0)
        time.sleep(1.5)
        ear.look()
        box.alice.tell("camera", on=False)
        # What was under way still arrives.
        time.sleep(0.5)
        ear.look()
        time.sleep(1)
        case.same(f"bob sees nothing any more ({turn})", 0, ear.look()["pictures"])
    box.alice.tell("camera", on=True)
    case.soon("bob sees her again", 2, True, lambda: ear.look()["pictures"] > 0)
    hers = Ear(box.alice)
    box.bob.tell("camera", on=True)
    case.soon("alice sees him", 2, True, lambda: hers.look()["pictures"] > 0)
    ear.look()
    hers.look()
    time.sleep(3)
    for one in (ear, hers):
        new = one.look()
        case.within(f"pictures a second at {one.device.person}, with both cameras on", 16,
                    round(new["pictures"] * 1000 / new["ms"], 1), 10)
    ear.hears(case, "bob hears her as before", 95, 105)
    case.same("it was one call all the time", ["ringing", "connecting", "active"], box.bob.states(call_id))
    hang_up(case, box.alice, call_id, box.bob)


@scenario(15)
def consent_refused(case: Case) -> None:
    """alice wants the call to be recorded, and bob does not. Nobody listens, and it gets no text."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    box.alice.tell("consent", call_id=call_id, answer="yes")
    box.bob.tell("consent", call_id=call_id, answer="no")
    for one in (box.alice, box.bob):
        call = the_call(one, call_id)
        case.same(f"what {one.person} sees", ["active", "off", "declined", False],
                  [call[name] for name in ("state", "transcript_state", "transcript_detail", "recorded")])
    say(box.alice, "alice-before")
    case.stays("nobody else comes in", 3, two(box, call_id), lambda: box.in_media_room(call_id))
    case.same("nobody shows that it is recorded", [], box.alice.heard("sign") + box.bob.heard("sign"))
    hang_up(case, box.alice, call_id, box.bob)
    call, path = the_call(box.alice, call_id), f"/v1/calls/{call_id}"
    case.same("what is said of it", ["off", False, None, None], [
        call[name] for name in ("transcript_state", "recorded", "recording", "transcript_artifact_id")])
    tried = [("GET", f"{path}/recording"), ("GET", f"{path}/transcript"),
             ("PUT", f"{path}/transcript", {"text": "As I remember it."})]
    case.same("there is nothing to hear or to read, and nothing to add to", [
        [404, "recording_not_found"], [404, "transcript_not_found"], [409, "not_recorded"],
    ], [[status, said.get("error")] for status, said in [box.alice.ask(*one) for one in tried]])
    case.same("nothing was recorded", [], kept(box, call_id))


@scenario(35)
def consent_withdrawn(case: Case) -> None:
    """bob does not want it any more. What was said until then is recorded, and nothing after it."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    said = [say(box.alice, "alice-before"), say(box.bob, "bob-before")]
    asked = now()
    box.bob.tell("consent", call_id=call_id, answer="withdrawn")
    case.soon("the recorder is out", 2, two(box, call_id), lambda: box.in_media_room(call_id))
    for one in (box.alice, box.bob):
        case.within(f"{one.person} sees the sign go, after ms", 2000,
                    one.wait("sign", 2, shown=False)["at"] - asked)
        # Of somebody who sends nothing, the media server tells the others every three seconds.
        one.wait("person", 5, who=SCRIBE, there=False)
    say(box.alice, "alice-after")
    say(box.bob, "bob-after")
    case.same("the call goes on without it", two(box, call_id), box.in_media_room(call_id))
    for one in (box.alice, box.bob):
        case.same(f"what {one.name} saw", ["ringing", "connecting", "active"], one.states(call_id))
    hang_up(case, box.alice, call_id, box.bob)
    text = text_of(case, call_id)
    is_right(case, text, said)
    case.same("the text says that it was paused from then on", [["paused", None, text["duration_ms"]]],
              [[gap["reason"], gap["speaker"], gap["end_ms"]] for gap in text["gaps"]])
    case.within("from when, ms after he said so", 1000, text["started_at"] + text["gaps"][0]["start_ms"] - asked, -50)


@scenario(25)
def sign_not_shown(case: Case) -> None:
    """The app of bob cannot show that a call is recorded. So it is not."""
    box = case.box
    box.bob.tell("signs", on=False)
    try:
        call_id = talk(case, box.alice, box.bob)
        for one in (box.alice, box.bob):
            one.tell("consent", call_id=call_id, answer="yes")
        case.soon("it is not recorded", 15, ["off", "sign_not_shown", False], lambda: [
            the_call(box.alice, call_id)[name] for name in ("transcript_state", "transcript_detail", "recorded")])
        case.soon("nobody else is in it", 3, two(box, call_id), lambda: box.in_media_room(call_id))
        case.same("nothing was recorded", [], kept(box, call_id))
        ear = Ear(box.bob)
        time.sleep(2)
        ear.look()
        ear.hears(case, "bob hears alice as before", 85)
        hang_up(case, box.alice, call_id, box.bob)
    finally:
        box.bob.tell("signs", on=True)


@scenario(30)
def silence(case: Case) -> None:
    """Nobody says anything. The recording has their quiet rooms, and the text says nothing."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    time.sleep(20)
    hang_up(case, box.alice, call_id, box.bob)
    text = text_of(case, call_id)
    case.same("the text has no words", [], text["segments"])
    case.same("nothing is missing", [], text["gaps"])


@scenario(30)
def transcript_deleted(case: Case) -> None:
    """bob deletes the text that alice added. It is gone for both, from everywhere. The recording
    stays, and she can add another one."""
    box = case.box
    room = box.dm(box.alice, box.bob)
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    # No other call leaves a text with these words.
    lines = ("alice-after", "bob-after")
    said = [say(box.alice, lines[0]), say(box.bob, lines[1])]
    hang_up(case, box.alice, call_id, box.bob)
    text = text_of(case, call_id)
    is_right(case, text, said)
    words, art = [MARKS[line].encode() for line in lines], text["artifact_id"]

    def holding() -> list[str]:
        return [name for name, content in box.data().items() if any(word in content for word in words)]

    case.same("the server keeps the words in a file", True, bool(holding()))
    case.same("bob deletes it", 200, box.bob.ask("DELETE", f"/v1/calls/{call_id}/transcript")[0])
    for one in (box.alice, box.bob):
        one.wait("state", 3, call_id=call_id, transcript_state="deleted")
        case.same(f"{one.person} cannot read it any more", [410, 404, 404], [one.ask("GET", path)[0] for path in (
            f"/v1/calls/{call_id}/transcript", f"/v1/artifacts/{art}", f"/v1/artifacts/{art}/revisions")])
        found = one.ask("GET", f"/v1/artifacts?scope=room:{room}&q={words[0].decode()}")[1]["artifacts"]
        case.same(f"{one.person} does not find it any more", [], [one for one in found if one["artifact_id"] == art])
    case.soon("no file of the server has the words any more", 5, [], holding)
    case.same("the recording is still there", 200, box.bob.download(f"/v1/calls/{call_id}/recording")[0])
    note, path = "We meet again on Friday.", f"/v1/calls/{call_id}/transcript"
    added = box.alice.ask("PUT", path, {"text": note})
    case.same("alice adds another text", [201, "ready"], [added[0], added[1].get("call", {}).get("transcript_state")])
    case.same("bob reads it", note, box.expect(200, box.bob, "GET", path)["text"])


def is_gone(case: Case, call_id: str, by: str | None, within: float) -> None:
    """The recording is deleted, and nothing of its sound is left."""
    box = case.box
    for one in (box.alice, box.bob):
        call = recording_is(one, call_id, "deleted", within=within)
        case.same(f"who deleted it, for {one.person}", by, call["recording"]["deleted_by"])
        status, said = one.ask("GET", f"/v1/calls/{call_id}/recording")
        case.same(f"{one.person} gets it no more", [410, "recording_deleted"], [status, said.get("error")])
    case.soon("no sound of it is left", 5, [], lambda: kept(box, call_id))


@scenario(30)
def recording_deleted(case: Case) -> None:
    """bob deletes the recording. It is gone for both, and the text stays."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    said = [say(box.alice, "alice-before"), say(box.bob, "bob-before")]
    hang_up(case, box.alice, call_id, box.bob)
    text = text_of(case, call_id)
    is_right(case, text, said)
    case.same("bob deletes it", 200, box.bob.ask("DELETE", f"/v1/calls/{call_id}/recording")[0])
    is_gone(case, call_id, box.bob.user_id, 3)
    case.same("the text is as it was", text, box.expect(200, box.alice, "GET", f"/v1/calls/{call_id}/transcript"))


@scenario(30)
def recording_deleted_before_it_is_made(case: Case) -> None:
    """bob deletes the recording before the recorder has put it together. Nothing is made of it."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    say(box.alice, "alice-before")
    kill(box.service("scribe"))
    try:
        hang_up(case, box.alice, call_id, box.bob)
        recording_is(box.bob, call_id, "processing", within=5)
        case.same("something of it was recorded", True, bool(kept(box, call_id)))
        case.same("bob deletes it", 200, box.bob.ask("DELETE", f"/v1/calls/{call_id}/recording")[0])
        is_gone(case, call_id, box.bob.user_id, 3)
    finally:
        docker("start", box.service("scribe"))
    # The next call is recorded, so the recorder is back and had the time to look at this one.
    another = talk(case, box.alice, box.bob)
    agree(case, another, box.alice, box.bob)
    # Whoever hangs up at the very moment in which it begins leaves nothing to be kept.
    say(box.alice, "alice-before")
    hang_up(case, box.alice, another, box.bob)
    recording_of(case, another, box.alice, soon=False)
    case.same("nothing was made of it", ["deleted", []],
              [the_call(box.alice, call_id)["recording"]["state"], kept(box, call_id)])


@scenario(95)
def recording_expires(case: Case) -> None:
    """Its seven days are over. The recording goes by itself, and the text stays."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)
    said = [say(box.alice, "alice-before"), say(box.bob, "bob-before")]
    hang_up(case, box.alice, call_id, box.bob)
    text = text_of(case, call_id)
    is_right(case, text, said)
    call, week = the_call(box.alice, call_id), 7 * 24 * 3_600_000
    case.same("it stays for seven days", week, call["recording"]["expires_at"] - call["ended_at"])
    box.change("UPDATE call_recordings SET expires_at = ? WHERE call_id = ?", now(), call_id)
    # The server looks once a minute.
    is_gone(case, call_id, None, 75)
    case.same("the text is as it was", text, box.expect(200, box.alice, "GET", f"/v1/calls/{call_id}/transcript"))


@scenario(12, last=True)
def member_removed(case: Case) -> None:
    """alice is taken out of the organization in the middle of a call."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    asked = now()
    case.same("dave takes her out", 200, box.dave.ask("POST", f"/v1/users/{box.alice.user_id}/offboard", {})[0])
    over = box.bob.wait("state", 6, call_id=call_id, state="ended")
    case.within("the call is over for bob, after ms", 5000, over["at"] - asked)
    case.same("why it ended", "person_removed", the_call(box.bob, call_id)["end_reason"])
    case.same("alice gets in nowhere any more", [401, 401], [
        box.alice.tell("join", call_id=call_id)["status"], box.alice.ask("GET", "/v1/me")[0]])
    gone(case, call_id)


# What somebody tries who has no business there


def undisturbed(case: Case, call_id: str) -> None:
    box = case.box
    ears = [Ear(box.alice), Ear(box.bob)]
    time.sleep(2)
    for ear in ears:
        ear.look()
        ear.hears(case, f"{ear.device.person} hears the other as before", 85)
        case.same(f"what {ear.device.name} saw", ["ringing", "connecting", "active"], ear.device.states(call_id))


@scenario(35)
def carol_tries_everything(case: Case) -> None:
    """carol runs the organization and knows every ID. It is not her call."""
    box = case.box
    room = box.dm(box.alice, box.bob)
    call_id = talk(case, box.alice, box.bob)
    agree(case, call_id, box.alice, box.bob)

    def doors(call: str) -> list[tuple]:
        return [("GET", f"/v1/calls/{call}"), ("GET", f"/v1/calls/{call}/recording"),
                ("DELETE", f"/v1/calls/{call}/recording"), ("GET", f"/v1/calls/{call}/transcript"),
                ("PUT", f"/v1/calls/{call}/transcript", {"text": "Hers."}),
                ("DELETE", f"/v1/calls/{call}/transcript"),
                ("POST", f"/v1/calls/{call}/answer", {}), ("POST", f"/v1/calls/{call}/decline", {}),
                ("POST", f"/v1/calls/{call}/cancel", {}), ("POST", f"/v1/calls/{call}/end", {}),
                ("POST", f"/v1/calls/{call}/end", {"reason": "replaced"}), ("POST", f"/v1/calls/{call}/join", {}),
                ("POST", f"/v1/calls/{call}/consent", {"answer": "yes"}),
                ("POST", f"/v1/calls/{call}/consent", {"answer": "withdrawn"}),
                ("POST", f"/v1/calls/{call}/sign", {"shown": True})]

    here = [("GET", f"/v1/rooms/{room}/calls"), ("POST", f"/v1/rooms/{room}/calls", {"media": "audio", "client_nonce": "c"}),
            ("GET", f"/v1/artifacts?scope=room:{room}")]
    case.same("she is refused everywhere", [403] * (len(doors(call_id)) + len(here)),
              [box.carol.ask(*door)[0] for door in doors(call_id) + here])
    case.same("a call that is not there is another thing", [404] * len(doors("")),
              [box.carol.ask(*door)[0] for door in doors("call_unknown")])
    status, body = box.carol.ask("GET", "/v1/dms")
    case.same("her own conversations are all that she sees", [200, [box.dm(box.carol, box.dave)]],
              [status, [dm["room_id"] for dm in body["dms"]]])

    # A call of her own, whose way in is meant for its own room.
    own = box.carol.tell("call", room_id=box.dm(box.carol, box.dave), media="audio")["call_id"]
    box.dave.wait("ring", 5, call_id=own)
    box.carol.tell("lose", file="/kept/own.json", call_id=own)
    way = json.loads((box.work / "kept/own.json").read_text())["token"]
    status, said = box.knock(way, room=call_id)
    case.same("with her own way in she gets into her own call", [101, True, False],
              [status, own.encode() in said, call_id.encode() in said])

    # Ways in that nobody gave her.
    head, claims, signature = way.split(".")
    hers = json.loads(base64.urlsafe_b64decode(claims + "=="))
    hers["video"]["room"] = call_id
    changed = ".".join((head, box.sign(hers).split(".")[1], signature))
    case.same("one that she changed is refused", 401, box.knock(changed)[0])
    case.same("one that she signed is refused", 401, box.knock(box.sign(hers, secret="0" * 64))[0])
    case.same("one that ran out is refused", 401, box.knock(box.sign(hers, lasts=-90))[0])
    case.same("none is refused", 401, box.knock("")[0])
    box.carol.tell("cancel", call_id=own)

    undisturbed(case, call_id)
    case.same("she heard nothing of the call", [], [line for line in box.carol.heard(("state", "ring", "event"))
                                                    if call_id in json.dumps(line)])
    hang_up(case, box.alice, call_id, box.bob)
    text_of(case, call_id)


def breaks_in(case: Case, call_id: str, way: str) -> None:
    """carol goes into the call of alice and bob by a way that the media server takes for a good one.
    The call is over before she has heard much of it, and mostly before she is connected."""
    box, place, came = case.box, case.box.carol.here(), now()
    box.carol.order("break_in", file=f"/kept/{way}")
    for one in (box.alice, box.bob):
        over = one.wait("state", 5, call_id=call_id, state="ended")
        case.within(f"it is over for {one.person}, ms after she came", 2000, over["at"] - came)
        case.same(f"why it ended, for {one.person}", "security", the_call(one, call_id)["end_reason"])
    status, audit = box.dave.ask("GET", "/v1/audit?limit=1000")
    noted = [entry for entry in audit["entries"] if entry["action"] == "call.security" and call_id in json.dumps(entry)]
    case.same("the organization can see that it happened", [200, True], [status, bool(noted)])
    gone(case, call_id)
    case.numbers["she was connected"] = box.carol.wait("done", 30, place, do="break_in")["joined"]


@scenario(20)
def stolen_way_in(case: Case) -> None:
    """Somebody took a way in from alice's device and uses it while she is in the call."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    box.alice.tell("lose", file="/kept/lost.json", call_id=call_id)
    breaks_in(case, call_id, "lost.json")
    # The media server gave her place to somebody else, so it was a good way in.
    box.alice.wait("replaced", 5, call_id=call_id)


@scenario(140)
def old_way_in(case: Case) -> None:
    """A way in that alice was given and nobody used is found when its minute is long over."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    box.alice.tell("lose", file="/kept/old.json", call_id=call_id)
    got = now()
    token = json.loads((box.work / "kept/old.json").read_text())["token"]
    until(got + 125_000)
    case.same("it opens nothing", 401, box.knock(token)[0])
    undisturbed(case, call_id)
    hang_up(case, box.alice, call_id, box.bob)


@scenario(15)
def false_word_of_the_media_server(case: Case) -> None:
    """Somebody says in the name of the media server that bob is there, and he is not."""
    box = case.box
    call_id = calls(case, box.alice, box.bob)
    case.same("bob answers, and his app does not get through", 200, box.bob.ask("POST", f"/v1/calls/{call_id}/answer", {})[0])
    him = f"{box.bob.user_id}:{box.bob.device_id}"
    event = {"event": "participant_joined", "id": "EV_example", "createdAt": str(now() // 1000),
             "room": {"name": call_id}, "participant": {"identity": him}}
    body = json.dumps(event).encode()

    def tell(words: bytes, **sign) -> int:
        hashed = base64.b64encode(hashlib.sha256(words).digest()).decode()
        token = box.sign({"sha256": hashed}, **sign)
        return box.ask("POST", "/v1/calls/webhook", "", body, Authorization=token)[0]

    case.same("words that others signed are refused", 401, tell(body, secret="0" * 64))
    case.same("words that were signed for something else are refused", 401, tell(b"{}"))
    case.same("words that are old are refused", 401, tell(body, lasts=-90))
    case.same("without a signature they are refused", 401, box.ask("POST", "/v1/calls/webhook", "", body)[0])
    case.same("his own, sent once more, are taken", 200, tell(body))
    case.stays("the call believes none of them", 3, "connecting", lambda: the_call(box.alice, call_id)["state"])
    box.bob.tell("join", call_id=call_id)
    box.alice.wait("state", 5, call_id=call_id, state="active")
    hang_up(case, box.alice, call_id, box.bob)


@scenario(10)
def an_agent_tries(case: Case) -> None:
    """A computer with alice's agents on it cannot do for her what only a person does."""
    box = case.box
    room = box.dm(box.alice, box.bob)
    _, token = box.host_of(box.alice)
    call_id = calls(case, box.bob, box.alice)
    doors = [(f"/v1/rooms/{room}/calls", {"media": "audio", "client_nonce": "agent"})]
    doors += [(f"/v1/calls/{call_id}/{what}", {}) for what in ("answer", "decline", "cancel", "end", "join")]
    doors += [(f"/v1/calls/{call_id}/consent", {"answer": "yes"}), (f"/v1/calls/{call_id}/sign", {"shown": True})]
    case.same("it is refused everywhere", [403] * len(doors), [box.ask("POST", path, token, body)[0] for path, body in doors])
    case.same("it still rings", "ringing", the_call(box.alice, call_id)["state"])
    box.bob.tell("cancel", call_id=call_id)
    gone(case, call_id)


@scenario(20)
def false_name(case: Case) -> None:
    """Somebody comes in who is called like the recorder, and is not."""
    box = case.box
    call_id = talk(case, box.alice, box.bob)
    way = {"url": "ws://livekit:7880", "token": box.sign({
        "sub": "usr_mallory:dev_mallory", "name": "Pod transcription",
        "video": {"room": call_id, "roomJoin": True, "canPublish": True, "canSubscribe": True}})}
    (box.work / "kept/false.json").write_text(json.dumps(way))
    breaks_in(case, call_id, "false.json")
    case.same("nobody was shown that it is recorded", [], box.alice.heard("sign") + box.bob.heard("sign"))


# What an operator looks at


@scenario(20)
def doctors(case: Case) -> None:
    """Both doctors find everything in order, and phones are sent to nobody outside."""
    box = case.box
    for service, command, wrong in (("pod-org-host", ("pod-org-host", "doctor", "calls"), []),
                                    # The library trusts only known authorities, and this one is not.
                                    ("scribe", ("pod-org-scribe", "doctor"), ["sound_over_tls"])):
        said = json.loads(docker("exec", box.service(service), *command, may_fail=True))
        case.numbers[f"what the doctor of {service} says"] = said["parts"]
        case.same(f"what is not in order at {service}", wrong, [part["part"] for part in said["parts"] if not part["ok"]])

    box.at_media("CreateRoom", name="somewhere")
    status, said = box.knock(box.sign({"sub": "usr_probe:dev_probe", "video": {"room": "somewhere", "roomJoin": True}}))
    box.at_media("DeleteRoom", room="somewhere")
    case.same("the media server lets a guest in", 101, status)
    # Each address stands behind its length, and what follows it may look like a part of it.
    lengths = re.finditer(rb"\n(.)(?=(?:stun|turns?):)", said, re.DOTALL)
    asked = sorted({said[at.end():at.end() + at[1][0]] for at in lengths})
    case.same("where phones ask for their own address", [
        f"stun:{box.front}:3478", f"turn:{box.front}:3478?transport=udp", "turns:turn.example.test:443?transport=tcp",
    ], [one.decode() for one in asked])


@scenario(3)
def relay_over_tls(case: Case) -> None:
    """The relay that looks like an ordinary web page answers with the certificate of the operator."""
    box = case.box
    context = ssl.create_default_context(cafile=box.env["POD_ORG_CALLS_TURN_CERTS"] + "/ca.pem")
    ask_address = struct.pack(">HHI12s", 0x0001, 0, 0x2112A442, b"twelve bytes")
    with socket.create_connection((box.front, 5349), 5) as line:
        with context.wrap_socket(line, server_hostname="turn.example.test") as line:
            line.sendall(ask_address)
            answer = line.recv(1024)
            case.numbers["how it is encrypted"] = line.version()
    kind, _, cookie, asked = struct.unpack(">HHI12s", answer[:20])
    case.same("it says at which address it sees the phone", [0x0101, 0x2112A442, b"twelve bytes".hex()],
              [kind, cookie, asked.hex()])


def traces(case: Case) -> None:
    """What was said is in the recordings and in the texts and nowhere else, and no way in is anywhere."""
    box = case.box
    places = box.logs()
    status, audit = box.dave.ask("GET", "/v1/audit?limit=1000")
    case.same("dave reads what happened", 200, status)
    case.same("nobody changed it", True, box.dave.ask("GET", "/v1/audit/verify")[1].get("ok"))
    places["audit"] = json.dumps(audit)
    places["pushes"] = json.dumps(box.pushes())
    for one in (box.carol, box.dave):
        places[f"events of {one.person}"] = json.dumps(one.heard(("event", "state", "ring"), 0))
    case.same("where words of a call are", {}, {
        name: found for name, text in places.items() if (found := [word for word in MARKS.values() if word in text])})
    kept = [json.loads(file.read_text()) for file in (box.work / "kept").glob("*-*.json")]
    keys = [one[token] for one in kept for token in ("access_token", "refresh_token")]
    signed = re.compile(r"eyJ[\w-]{8,}\.[\w-]{8,}\.[\w-]{8,}")
    case.same("where a way in is", [], [
        name for name, text in places.items() if signed.search(text) or box.key in text or any(key in text for key in keys)])
    whole = re.compile(r"call_[0-9a-f]{32}/(call|usr_[0-9a-f]{32})\.flac 600").fullmatch
    case.soon("what of the sound is no whole recording, or is open to others", 5, [], lambda: [
        file for name, mode in box.recordings().items() if not whole(file := f"{name} {mode}")])
    case.numbers["what was looked at, in bytes"] = {name: len(text) for name, text in places.items()}

