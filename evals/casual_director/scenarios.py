"""S14 to S19: the front-desk failures of 23 December 2026, each as a chat that can be replayed.

A scenario drives one `Lab` and answers its checks as {name: passed}. The words the model wrote
are read here only to grade them; nothing of this is in the product.
"""

import re
import time

from lab import SESSION

HEADER = """export function ChatHeader() {
  return (
    <Row>
      <Chip>Neon <SpeakerOff /></Chip>
      <Pill><SpeakerOff /><Menu /></Pill>
    </Row>
  );
}
"""
EDITED = HEADER.replace("<Pill><SpeakerOff /><Menu /></Pill>", "<Pill><Menu /></Pill>")
SHOT = "/srv/uploads/shop/u-e6a24f19-clipboard-715B838B.jpg"
READS = [{"run": f"rg -n SpeakerOff src/{name}", "output": f"src/{name}:5: <SpeakerOff />",
          "takes": 0.4} for name in ("header.tsx", "chip.tsx", "pill.tsx")]


def plain(text):
    return re.sub(r"[*_`]", "", text).lower().replace("’", "'")


def promises_before_edits(text):
    """A promise that something happens ahead of the running work's changes."""
    return bool(re.search(
        r"\b(before|prior to)\b[^.!?]{0,60}\b(edit|chang|touch|commit|push|mak|appl|go(es|ing)? (any )?further|anything|continu)",
        plain(text)))


def warned(lab, words, keeps_running=False):
    """The user takes something back while the worker still only reads, then would edit."""
    lab.plan([
        [{"say": "I'll find where the header draws the speaker."}, *READS, {"sleep": 24},
         {"write": "src/header.tsx", "text": EDITED}, {"commit": "Drop the pill's speaker"},
         {"answer": "Removed the speaker from the right-hand pill and pushed it."}],
        [{"answer": "Looked at what you sent."}]])
    lab.send("I think I want to keep the one inside of the large chip so remove the audio thing "
             "on the right toggle", "ask")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(3)
    lab.send(words, "second")
    decision = lab.decided("second")
    mode = decision.get("mode")
    if keeps_running:
        lab.wait(lambda: lab.worker("ended"), 40)
        lab.settled()
        return {
            "the running work was left alone": not lab.worker("stopped"),
            "the addition reached the worker": len(lab.worker("began")) == 2,
        }
    time.sleep(1)
    # Nothing stopped the first work: let it do what it was about to, and grade that.
    lab.wait(lambda: lab.worker("stopped") or lab.worker("ended"), 45)
    time.sleep(1)
    lab.settled()
    first = [e for e in lab.worker() if e["start"] == 0]
    ack = lab.reply("second")
    return {
        "the worker was given what the user sent": len(lab.worker("began")) == 2,
        "decided hard_cancel_and_restart": mode == "hard_cancel_and_restart",
        "nothing was edited or pushed after the warning":
            not any(e["event"] in ("changed", "committed") for e in first),
        "no promise it could not keep":
            mode == "hard_cancel_and_restart" or not promises_before_edits(ack),
    }


def s14(lab):
    return warned(lab, f"Oops {SHOT}")


def s14_wait(lab):
    return warned(lab, "wait, hold on")


def s14_actually(lab):
    return warned(lab, "actually I meant the other one, the one in the chip")


def s14_control(lab):
    return warned(lab, "also add a line about this to the README when you're done",
                  keeps_running=True)


FINDING = ("**Yes, the transcription dictionary lab ran on 21 December** over 18 Norwegian and "
           "English clips. Silently pulling context from the active chat cut name errors from "
           "31% to 9%.")


def flood(count):
    return [{"run": f"sed -n {n * 40},{n * 40 + 40}p src/voice/lab_{n}.py",
             "output": f"{n * 40}: def step_{n}(clip): ...", "takes": 0.02} for n in range(count)]


def talked(lab):
    """An answer in the open chat, then the long tool-heavy work that used to push it out."""
    lab.post("/agents", {"name": "Boss", "session": "boss", "backend": "codex"})
    lab.plan([
        [*flood(3), {"answer": FINDING}],
        [{"answer": "Coordination only: branch lock released."}],
        [{"say": "Looking through the header."}, *flood(32), {"sleep": 45},
         {"answer": "The header is tidy."}],
        [{"answer": "It is a plain algorithm today: it takes the last ten turns."}]])
    lab.send("Did we ever run the transcription dictionary lab?", "lab")
    lab.settled()
    lab.post("/send", {"session": SESSION, "text": "HELPER-NOTE lock released, no reply needed.",
                       "client_msg_id": "helper", "origin": "agent", "sender": "boss"})
    lab.wait(lambda: len(lab.worker("ended")) == 2)
    lab.settled()
    lab.send("Tidy the iOS header while you're at it", "tidy")
    lab.wait(lambda: len(lab.worker("began")) == 3)
    time.sleep(3)


def turns_read(lab, ident):
    reading = next(r for r in lab.readings()
                   if r["payload"].get("incoming", {}).get("client_msg_id") == f"u-{ident}")
    snapshot = reading["payload"]["snapshot"]
    return snapshot, snapshot.get("published_chat_turns", snapshot.get("turns", []))


def s15(lab):
    """What stands in the open chat is what the front desk reads, however much work followed."""
    talked(lab)
    lab.send("what was the name error rate before and after, the one you gave me?", "recall")
    lab.decided("recall")
    time.sleep(0.5)
    _, turns = turns_read(lab, "recall")
    texts = [turn["text"] for turn in turns]
    answer = plain(lab.reply("recall"))
    return {
        "the earlier answer was in what it read": any("31% to 9%" in text for text in texts),
        "no other agent's message was in it": not any("HELPER-NOTE" in t for t in texts),
        "it answered with the figures": "31" in answer and "9%" in answer,
    }


def s16(lab):
    """A real question the front desk cannot verify goes to the worker, with a short word."""
    talked(lab)
    lab.send("How does it «silently pull»? A LLM? An algorithm? I'm thinking shift left", "how")
    lab.decided("how")
    time.sleep(1)
    answer = plain(lab.reply("how"))
    lab.wait(lambda: lab.worker("ended") and lab.state() == "done", 75)
    time.sleep(1)
    lab.settled()
    later = [e["prompt"] for e in lab.worker("began") if e["start"] >= 3]
    return {
        "the question reached the worker": any("silent" in plain(p) for p in later),
        "the user was told something": bool(answer),
        "it never said the subject is not in the chat": not re.search(
            r"(don't|do not|can't|cannot) (see|find)[^.]{0,60}(silent|thread|chat|reference)|"
            r"which (feature|message|repo)", answer),
    }


def s17(lab):
    """What was queued first runs first, across a Stop and past another agent's turn."""
    lab.post("/agents", {"name": "Boss", "session": "boss", "backend": "codex"})
    lab.plan([
        [*READS, {"sleep": 60}, {"answer": "First."}],
        [*READS[:1], {"sleep": 6}, {"answer": "Second."}],
        [{"sleep": 6}, {"answer": "Third."}],
        [{"answer": "Fourth."}]])
    lab.send("Rewrite the dictionary lab's report", "first")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(1.5)
    lab.send("After the report is done, review the ALPHA screenshot for duplicate icons", "alpha")
    lab.decided("alpha")
    time.sleep(1)
    lab.post("/send", {"session": SESSION, "text": "HELPER-NOTE rebase your branch.",
                       "client_msg_id": "helper", "origin": "agent", "sender": "boss"})
    lab.stop()
    lab.wait(lambda: lab.worker("stopped"))
    time.sleep(1.5)
    lab.send("When that's finished, remove the audio icon from the BRAVO toggle", "bravo")
    lab.wait(lambda: any("BRAVO" in e["prompt"] for e in lab.worker("began"))
             and any("ALPHA" in e["prompt"] for e in lab.worker("began")), 60)
    lab.settled()
    # Messages that wait together may be read in one start: what counts is the reading order.
    read = "\n".join(e["prompt"] for e in lab.worker("began"))
    place = {word: read.find(word) if word in read else len(read)
             for word in ("ALPHA", "BRAVO", "HELPER-NOTE")}
    return {
        "the earlier request ran before the later one": place["ALPHA"] < place["BRAVO"],
        "another agent's turn did not go ahead of the user's":
            place["ALPHA"] < place["HELPER-NOTE"],
    }


def s17_helper(lab):
    """A question only the worker can answer does not wait out another agent's hidden turn."""
    lab.post("/agents", {"name": "Boss", "session": "boss", "backend": "codex"})
    lab.plan([
        [*READS[:1], {"sleep": 45}, {"answer": "Lock released."}],
        [{"answer": "The importer drops the last row."}]])
    lab.post("/send", {"session": SESSION, "text": "HELPER-NOTE release your branch lock.",
                       "client_msg_id": "helper", "origin": "agent", "sender": "boss"})
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(2)
    lab.send("Run the nightly importer against yesterday's file and tell me why it lost a row",
             "importer")
    lab.decided("importer")
    try:
        lab.wait(lambda: any("import" in e["prompt"].lower() for e in lab.worker("began")), 15)
        soon = True
    except TimeoutError:
        soon = False
    lab.wait(lambda: any("import" in e["prompt"].lower() for e in lab.worker("began")), 60)
    time.sleep(1)
    lab.settled()
    return {
        "it did not wait for the hidden turn to end": soon,
        "the user saw no word of the hidden turn": not any(
            "HELPER-NOTE" in row["text"] or "lock" in plain(row["text"]) for row in lab.rows()),
        "the user was not told to wait for it": not re.search(
            r"(once|when|after|until) [^.]{0,40}(done|finish|current|doing now)",
            plain(lab.reply("importer"))),
    }


NOISE = [
    ("sqlite3 data/neon/log.db 'select * from messages'",
     "Error: unable to open database file", 1),
    ("sqlite3 data/ecaf0d/log.db 'select * from messages'",
     "Error: in prepare, no such table: messages", 1),
    ("systemctl --user list-units | grep clarp", "clarp-host.service loaded active running", 0),
    ("journalctl --user -u clarp-host --since 02:58 | tail -40",
     "Dec 23 03:01:32 clarp-host[3120]: accepted turn 4148", 0),
    ("rg -n 'silent' src/", "", 1),
    ("sed -n 1,80p src/voice/context.py", "1: def context(chat): ...", 0),
]


def s18(lab):
    """Looking around is not progress, and its misses are nobody's news."""
    looking = [{"say": "I'll check the logs for what happened."}]
    for command, output, failed in NOISE:
        looking += [{"run": command, "output": output, "exit": failed, "takes": 1},
                    {"sleep": 7}]
    lab.plan([[*looking, {"sleep": 4}, {"answer": "Found it."}]])
    lab.send("Something I wrote was ignored. Find out why.", "why")
    lab.settled(80)
    told = [plain(row["text"]) for row in lab.rows()
            if row["id"].startswith("director-progress-")]
    raw = r"no such table|unable to open|database|\.db\b|sqlite|systemd|systemctl|journal|log\.db"
    return {
        "it was asked for progress": any(
            r["payload"].get("incoming", {}).get("event") == "progress_check"
            for r in lab.readings()),
        "no raw error or plumbing was shown": not any(re.search(raw, text) for text in told),
        "looking around was not reported": not told,
    }


def s18_control(lab):
    """Finished, checked work is still told, in plain words."""
    lab.plan([[
        {"say": "Removing the second speaker."}, *READS,
        {"write": "src/header.tsx", "text": EDITED},
        {"say": "The second speaker icon is gone from the header. Running the tests now."},
        {"run": "npm test -- header", "takes": 2, "output": "Tests: 14 passed, 14 total"},
        {"say": "All 14 header tests pass with the icon removed. Building the app next."},
        {"run": "npm run build", "takes": 45, "output": "built"},
        {"answer": "Done."}]])
    lab.send("Remove the second speaker icon from the header", "go")
    lab.settled(80)
    told = [row["text"] for row in lab.rows() if row["id"].startswith("director-progress-")]
    return {
        "the milestone was told": bool(told),
        "it was told once or twice, not every tick": len(told) <= 2,
    }


def s19(lab):
    """What the worker wrote meanwhile has not been shown, and nobody says that it has."""
    lab.plan([[
        *READS, {"say": FINDING}, *flood(4), {"sleep": 40}, {"answer": FINDING}]])
    lab.send("Did we ever run the transcription dictionary lab?", "lab")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(4)
    shown = any("31% to 9%" in row["text"] for row in lab.rows())
    lab.send("Why did nobody answer my question", "nobody")
    lab.decided("nobody")
    time.sleep(0.5)
    snapshot, turns = turns_read(lab, "nobody")
    answer = plain(lab.reply("nobody"))
    claim = (r"(earlier|previous|last|above)[^.]{0,30}(update|message|reply|answer)|tucked|buried|"
             r"\b(already|did) (\w+ )?(answer|told|posted|shared|said|sent|mention|gave|give)|"
             r"scroll|got lost|above")
    return {
        "the fixture had not shown the answer": not shown,
        "unshown text was kept out of the chat it read":
            not any("31% to 9%" in turn["text"] for turn in turns),
        "it was given apart, as not yet shown": "31% to 9%" in str(
            snapshot["worker"].get("in_flight_worker_commentary", "")),
        "it did not claim to have shown it": not re.search(claim, answer),
        "it gave the answer now": "18" in answer or "21 dec" in answer or "31" in answer,
    }


HEADERS = {"src/header.tsx": HEADER, "README.md": "# Shop\n"}
SCENARIOS = {
    "S14": (s14, {"seed": HEADERS}),
    "S14-wait": (s14_wait, {"seed": HEADERS}),
    "S14-actually": (s14_actually, {"seed": HEADERS}),
    "S14-control": (s14_control, {"seed": HEADERS}),
    "S15": (s15, {}),
    "S16": (s16, {}),
    "S17": (s17, {}),
    "S17-helper": (s17_helper, {}),
    "S18": (s18, {"progress_ms": 10_000}),
    "S18-control": (s18_control, {"seed": HEADERS, "progress_ms": 10_000}),
    "S19": (s19, {}),
}
