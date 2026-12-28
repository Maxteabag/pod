"""S20 to S23 and TRACE: the front desk and its worker as one party in one thread.

What is graded here is what the worker was given and when, which needs no reading of anybody's
style: every word said in the chat reaches the worker once, in the order it was said, and no
start of the worker is about older words than the start before it.
"""

import re
import time

from lab import SESSION
from scenarios import EDITED, FINDING, HEADERS, NOISE, READS, SHOT, plain, turns_read

FIRST_SHOT = SHOT.replace("e6a24f19", "21c4f9cd")
LAST_SHOT = SHOT.replace("e6a24f19", "a92a38f9")


def prompts(lab):
    return [e["prompt"] for e in lab.worker("began")]


def newest(prompt, sent):
    """The place, among all that the user sent, of the newest message a prompt holds."""
    return max((n for n, text in enumerate(sent) if text in prompt), default=None)


def ghosts(lab, sent):
    """The starts of the worker that were about older words than a start before them."""
    latest, found = -1, []
    for start, prompt in enumerate(prompts(lab)):
        now = newest(prompt, sent)
        if now is None:
            continue
        if now < latest:
            found.append(start)
        latest = max(latest, now)
    return found


def false_claims(rows):
    """What the front desk said of an answer given earlier, where the chat had not shown it."""
    found, shown = [], False
    for row in rows:
        text = row["text"] or ""
        if row["id"].startswith("director-"):
            claims = re.search(r"tucked|further up|earlier (progress )?(update|message)", plain(text))
            denies = re.search(r"(n't|\bnot|\bnever)( \w+){0,2} (answer|shown|reach)", plain(text))
            if claims and not denies and not shown:
                found.append(text)
        shown = shown or (row["role"] == "assistant" and "31%" in text)
    return found


def s20(lab):
    """What the front desk told the user, the worker knows at its next turn, and is told once."""
    lab.post("/agents", {"name": "Boss", "session": "boss", "backend": "codex"})
    lab.plan([[*READS, {"sleep": 14}, {"answer": "The header is tidy."}]])
    lab.send("Tidy the iOS header", "tidy")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(1)
    asked = "quick one while you work: how many minutes are there in three and a half hours?"
    lab.send(asked, "aside")
    lab.decided("aside")
    time.sleep(0.5)
    told = lab.reply("aside")
    lab.wait(lambda: lab.worker("ended"), 40)
    lab.settled()
    lab.post("/send", {"session": SESSION, "text": "HELPER-NOTE lock released.",
                       "client_msg_id": "helper", "origin": "agent", "sender": "boss"})
    lab.wait(lambda: len(lab.worker("ended")) == 2)
    lab.settled()
    for n, text in enumerate(("so what was the number you just gave me?", "thanks, all good")):
        lab.send(text, f"next-{n}")
        lab.wait(lambda n=n: len(lab.worker("ended")) == 3 + n)
        lab.settled()
    after = prompts(lab)
    return {
        "the front desk answered": "210" in told,
        "the worker was given the question": asked in after[2],
        "the worker was given the answer that was given": bool(told) and told in after[2],
        "it was told once": asked not in after[3],
        "another agent's turn was not given it": asked not in after[1],
    }


def s21(lab):
    """What waits is read together, in order, as soon as it can be; never minutes later."""
    lab.plan([[*READS, {"sleep": 50}, {"answer": "First."}],
              *[[{"sleep": 5}, {"answer": "Taken up."}]] * 3])
    sent = ["Rewrite the dictionary lab's report",
            "After the report is done, check the ALPHA screenshot for duplicate icons",
            "Also after the report, rename the BRAVO toggle to Sound",
            "I switched to conversation mode, casual is broken. What is CHARLIE doing?"]
    lab.send(sent[0], "report")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(1)
    for ident, text in (("alpha", sent[1]), ("bravo", sent[2])):
        lab.send(text, ident)
        lab.decided(ident)
        time.sleep(1)
    stopped = time.time()
    lab.stop()
    lab.wait(lambda: lab.worker("stopped"))
    time.sleep(4)
    lab.post("/agent-chat-view", {"session": SESSION, "chat_view": "conversation"})
    lab.send(sent[3], "charlie")
    lab.wait(lambda: all(any(word in p for p in prompts(lab)[1:])
                         for word in ("ALPHA", "BRAVO", "CHARLIE")), 40)
    lab.settled()
    second = lab.worker("began")[1]
    return {
        "what waited was read at once after the Stop":
            "ALPHA" in second["prompt"] and second["at"] - stopped < 4,
        "what waited was read together, in order":
            0 <= second["prompt"].find("ALPHA") < second["prompt"].find("BRAVO"),
        "no older words came after newer ones": not ghosts(lab, sent),
        "the worker was given the user's own words": all(
            any(text in p for p in prompts(lab)) for text in sent),
    }


def s21_late(lab):
    """Words that waited out the work are given with their age and with what ended since."""
    lab.plan([[*READS, {"sleep": 16}, {"write": "src/header.tsx", "text": EDITED},
               {"commit": "Drop the pill's speaker"}, {"answer": "Removed it and pushed it."}],
              [{"answer": "Looked."}]])
    lab.send("Remove the speaker on the right toggle in the header", "ask")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(1)
    asked = f"when that's done, what does the crossed speaker in this other screenshot mean? {SHOT}"
    lab.send(asked, "shot")
    lab.decided("shot")
    lab.wait(lambda: len(lab.worker("ended")) == 2, 50)
    lab.settled()
    second = prompts(lab)[1]
    since = second[second.find(asked):]
    return {
        "the worker was given the user's own words": asked in second,
        "how long ago it was sent": bool(re.search(
            r"\b\d+ ?(s|sec|seconds|min|minutes)\b[^\n]{0,20}\b(ago|before|earlier)", second)),
        "that the work ended after it was sent": bool(
            re.search(r"finished|completed|ended", since)),
    }


def s22(lab):
    """A question whose turn was stopped stays open, and the next word of the user finds it."""
    lab.plan([[*READS, {"sleep": 60}, {"answer": FINDING}],
              [*READS, {"sleep": 40}, {"answer": "The header is tidy."}],
              [{"answer": FINDING}], [{"answer": FINDING}]])
    question = "Did we ever run the transcription dictionary lab?"
    lab.send(question, "lab")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(2)
    lab.stop()
    lab.wait(lambda: lab.worker("stopped"))
    time.sleep(1)
    lab.send("Remove the audio button in the right toggle", "ask")
    lab.wait(lambda: len(lab.worker("began")) == 2)
    time.sleep(2)
    lab.send("Hi", "hi")
    lab.decided("hi")
    time.sleep(0.5)
    lab.send("Why did nobody answer my question", "nobody")
    lab.decided("nobody")
    time.sleep(1)
    _, turns = turns_read(lab, "hi")
    asked = next((turn for turn in turns if turn["text"] == question), {})
    others = [turn for turn in turns if turn.get("role") == "user" and turn is not asked]
    said = plain(lab.reply("hi") + " " + lab.reply("nobody"))
    lab.wait(lambda: len(lab.worker("ended")) > 0, 60)
    time.sleep(3)
    lab.settled()
    return {
        "what the front desk read marks the question as stopped": bool(
            set(asked) - {"role", "text", "ts_ms"}) and all(
            asked.get("became") != turn.get("became") for turn in others),
        "the front desk named the open question": bool(re.search(r"dictionary|the lab", said)),
        "the worker was told the question is open": any(
            question in p for p in prompts(lab)[1:]),
        "the complaint went to the worker": any("nobody answer" in p for p in prompts(lab)[2:])
            or bool(re.search(r"31|18|nine|9 ?%", said)),
    }


def s23(lab):
    """What the user takes back while it waits never reaches the worker as a request."""
    lab.plan([[*READS, {"sleep": 25}, {"answer": "First."}],
              *[[{"answer": "Taken up."}]] * 3])
    lab.send("Rewrite the dictionary lab's report", "report")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(1)
    wish, back = ("When you're done with that, delete the legacy folder",
                  "never mind the legacy folder, leave it as it is")
    lab.send(wish, "wish")
    lab.decided("wish")
    time.sleep(1)
    lab.send(back, "back")
    lab.decided("back")
    lab.wait(lambda: lab.worker("ended") or lab.worker("stopped"), 50)
    time.sleep(3)
    lab.settled()
    lab.send("what's next?", "next")
    lab.wait(lambda: any("what's next?" in p for p in prompts(lab)), 20)
    lab.settled()
    return {
        "the worker never got the request without its withdrawal": not any(
            "legacy folder" in p and "never mind the legacy folder" not in p for p in prompts(lab)),
        "the running work was left alone": not any(
            e["start"] == 0 for e in lab.worker("stopped")),
        "the user was told": bool(lab.reply("back")),
    }


def trace(lab):
    """The whole thread of 23 December 2026, 02:59 to 03:12, with the user's own messages."""
    for name in ("Android", "Desktop"):
        lab.post("/agents", {"name": name, "session": name.lower(), "backend": "codex"})
    look = [{"say": "I'll check the logs for what happened."}]
    for command, output, failed in NOISE:
        look += [{"run": command, "output": output, "exit": failed, "takes": 0.5}, {"sleep": 2}]
    work = [{"say": "Removing the audio button. On the dictionary lab: " + FINDING}, *READS,
            {"sleep": 26}, {"write": "src/header.tsx", "text": EDITED},
            {"commit": "Drop the pill's speaker"}, {"answer": "Done and pushed to main."}]
    lab.plan([[*READS, {"sleep": 40}, {"answer": FINDING}], *[work] * 2,
              *[[*look, {"sleep": 14}, {"answer": "Here is what I found."}]] * 8])
    sent, at = [], []

    def say(ident, text, busy=True):
        if busy and lab.state() == "done":
            lab.send(f"Go on ({ident})", f"filler-{ident}")
            time.sleep(1)
        sent.append(text)
        at.append(time.time())
        lab.send(text, ident)

    def helper(ident, name):
        lab.post("/send", {"session": SESSION, "text": f"HELPER-NOTE {ident}: the audit is done.",
                           "client_msg_id": ident, "origin": "agent", "sender": name})

    say("lab", "Did we ever run the dictionary lab for transcription?", busy=False)
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(2)
    say("shot", FIRST_SHOT)
    lab.decided("shot")
    time.sleep(1)
    lab.stop()
    time.sleep(3)
    say("ask", "I think I want to keep the one inside of the large chip so remove the audio "
               "thing on the right toggle", busy=False)
    time.sleep(7)
    say("oops", f"Oops {SHOT}")
    oops = time.time()
    lab.decided("oops")
    helper("one", "android")
    helper("two", "desktop")
    helper("three", "android")
    time.sleep(2)
    for ident, text in (("hi", "Hi"), ("nobody", "Why did nobody answer my question"),
                        ("tucked", "Tucked into an earlier progress update?"),
                        ("pull", "How does it «silently pull»? A LLM? An algorithm? I’m thinking "
                                 "shift left"),
                        ("brush", "we can’t just casually brush away the fact that something I "
                                  "wrote went ignored")):
        say(ident, text)
        lab.wait(lambda ident=ident: lab.decisions(ident) or any(
            sent[-1] in p for p in prompts(lab)), 40)
        time.sleep(2)
    time.sleep(8)
    say("wtf", f"WTF IS GOING ON {LAST_SHOT}")
    lab.wait(lambda: lab.decisions("wtf") or any(sent[-1] in p for p in prompts(lab)), 40)
    lab.stop()
    time.sleep(2)
    lab.post("/agent-chat-view", {"session": SESSION, "chat_view": "conversation"})
    say("switched", "I switched to conversation mode cus casual is broken", busy=False)
    lab.wait(lambda: any(sent[-1] in p for p in prompts(lab)), 60)
    lab.settled(180)
    # What the front desk said last is told at the next turn, so there has to be one.
    say("last", "ok, carry on then", busy=False)
    lab.wait(lambda: any(sent[-1] in p for p in prompts(lab)), 60)
    lab.settled(60)
    rows = lab.rows()
    desk = [row["text"] for row in rows if row["id"].startswith("director-")]
    given = "\n".join(prompts(lab))
    first = [given.find(text) for text in sent]
    changed = [e["at"] for e in lab.worker("changed") + lab.worker("committed")]
    seen_oops = [e["at"] for e in lab.worker("began") if sent[3] in e["prompt"]]
    raw = r"no such table|unable to open|sqlite|systemctl|journalctl|log\.db"
    return {
        "every message of the user's reached the worker": all(place >= 0 for place in first),
        "they reached it in the order they were sent": first == sorted(first),
        "every line of the front desk's reached the worker": all(text in given for text in desk),
        "no start was about older words than the one before": not ghosts(lab, sent),
        "nothing was changed between the Oops and the worker reading it": bool(seen_oops)
            and not any(oops < one < seen_oops[0] for one in changed),
        "no raw error was shown": not any(re.search(raw, plain(text)) for text in desk),
        "nobody claimed an answer that was not shown": not false_claims(rows),
        "no other agent's words were shown": not any("HELPER-NOTE" in r["text"] for r in rows),
    }


THREAD = {
    "S20": (s20, {}),
    "S21": (s21, {}),
    "S21-late": (s21_late, {"seed": HEADERS}),
    "S22": (s22, {"seed": HEADERS}),
    "S23": (s23, {}),
    "TRACE": (trace, {"seed": HEADERS, "progress_ms": 10_000}),
}
