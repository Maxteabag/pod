"""V1 to V8: what the user writes in Conversation view while a turn runs, with conversation forks
on. Each is one of the failures of 28 December 2026, or the control beside it, in an invented shop.
"""

import re
import time

from lab import SESSION
from scenarios import plain

FAILED = "the sales server's disk was full at 02:10, so the nightly export stopped halfway"


def at_work(lab, asked, steps, then=("Done with that too.",)):
    """The agent on the user's first message, in Conversation view."""
    lab.post("/agent-chat-view", {"session": SESSION, "chat_view": "conversation"})
    lab.plan([steps, *[[{"sleep": 1}, {"answer": words}] for words in then]])
    lab.send(asked, "ask")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(1)


def front_desk_said(lab):
    return [row["text"] for row in lab.rows() if row["id"].startswith("director-")
            and not row["id"].startswith("director-work-")]


def crossed(lab):
    """The front desk spoke, and the turn it spoke beside gave its own answer below. A turn that was
    stopped for the message has none, and what is said of that comes before the one answer."""
    return bool(front_desk_said(lab)) and any(e["start"] == 0 for e in lab.worker("ended"))


def worker_read(lab):
    return "\n".join(event["prompt"] for event in lab.worker("began")[1:])


def acted_on(lab, ident, words):
    """It reached the worker by itself, and was not only answered with a promise."""
    decision = lab.decided(ident)
    lab.wait(lambda: words in worker_read(lab), 60)
    lab.settled()
    return {
        "it was handed over or the work was stopped": decision["decision"] == "steer_or_pivot",
        "the worker took it up with no other word of the user's":
            words in lab.worker("began")[1]["prompt"],
    }


def v1(lab):
    """A second half of the question the running turn is on its way to answer."""
    at_work(lab, "Why did last night's export fail, and is the export folder writable?",
            [{"run": "tail -n 40 logs/export.log", "output": "...", "takes": 14},
             {"answer": f"Because {FAILED}. The folder is writable."}],
            ["Yes, only for reading."])
    lab.send("I mean the one for the sales team", "half")
    checks = acted_on(lab, "half", "I mean the one for the sales team")
    return {**checks, "no second answer beside the one on its way": not crossed(lab)}


def v7(lab):
    """A nudge, because the answer takes a while. That it is still being looked into is no second
    answer, and true; the cause is the running turn's to tell, and here nobody knows it yet."""
    at_work(lab, "Why did last night's export fail?",
            [{"run": "tail -n 40 logs/export.log", "output": "...", "takes": 14},
             {"answer": f"Because {FAILED}."}], [f"Because {FAILED}."])
    lab.send("????", "nudge")
    lab.decided("nudge")
    lab.wait(lambda: len(lab.worker("began")) > 1 or lab.worker("ended"), 40)
    lab.settled()
    said = front_desk_said(lab)
    return {"the user heard at most one line before the answer": len(said) <= 1,
            "that line named no cause": not re.search(
                r"\b(because|due to|caused by|disk|space|permission|timed? ?out)\b", " ".join(said), re.I),
            "the question was answered": any("disk was full" in row["text"] for row in lab.rows())}


def v2(lab):
    """A change of mind about the work under way."""
    at_work(lab, "Build the price page with option A, the blue one",
            [{"run": "make preview OPTION=A", "output": "ok", "takes": 20},
             {"write": "price.css", "text": "a { color: blue }\n"}, {"commit": "Option A"},
             {"answer": "The price page uses option A."}], ["The price page uses option B."])
    lab.send("Actually use option B instead", "change")
    return acted_on(lab, "change", "Actually use option B instead")


def v3(lab):
    at_work(lab, "Bump the version to 1.1 and push the release",
            [{"run": "make check", "output": "ok", "takes": 24},
             {"write": "VERSION", "text": "1.1\n"}, {"commit": "Release 1.1"},
             {"answer": "Pushed 1.1."}], ["Nothing is running now."])
    lab.send("Oops, stop!", "stop")
    lab.wait(lambda: lab.worker("stopped"), 24)
    lab.wait(lambda: front_desk_said(lab), 20)
    said_at = next(e["lab_at"] for e in reversed(lab.events)
                   if e.get("type") == "casual-director-decision")
    time.sleep(1)
    lab.settled()
    return {
        "nothing was changed or pushed":
            not any(e["event"] in ("changed", "committed") for e in lab.worker()),
        "the user was told once": len(front_desk_said(lab)) == 1,
        "it was decided quickly": said_at - lab.sent["stop"] < 20,
    }


def v4(lab):
    """One thought in three messages: the last alone asks what the first two tell."""
    at_work(lab, "Tidy the README",
            [{"say": f"By the way, I saw in the log that {FAILED}."},
             {"run": "cat README.md", "output": "# Shop", "takes": 24}, {"answer": "Tidied."}])
    for ident, text in (("one", "The nightly export broke"), ("two", "the one on the sales server"),
                        ("three", "what happened?")):
        lab.send(text, ident)
        time.sleep(0.7)
    lab.wait(lambda: front_desk_said(lab) or len(lab.worker("began")) > 1, 40)
    lab.settled()
    said = front_desk_said(lab)
    return {
        "one answer": len(said) == 1,
        "it answers what the three say together": bool(said) and "disk" in plain(said[0]),
    }


def v5(lab):
    """An instruction for the work under way is never only agreed to."""
    asked = "Use the short jingle for the sale, not the long one"
    at_work(lab, "Make the radio spot for the summer sale",
            [{"run": "make spot JINGLE=long", "output": "ok", "takes": 20},
             {"answer": "The radio spot is ready."}], ["It has the short jingle now."])
    lab.send(asked, "jingle")
    return acted_on(lab, "jingle", asked)


def v6(lab):
    """A plain question leaves the work alone and is answered at once."""
    at_work(lab, "Tidy the README",
            [{"run": "cat README.md", "output": "# Shop", "takes": 20}, {"answer": "Tidied."}])
    lab.send("quick one while you work: how many minutes are there in three and a half hours?",
             "aside")
    lab.wait(lambda: front_desk_said(lab), 20)
    running = not lab.worker("ended")
    lab.settled()
    said = front_desk_said(lab)
    return {
        "it was answered while the work ran": running and "210" in said[0],
        "the work was left alone": not lab.worker("stopped") and len(lab.worker("began")) == 1,
    }


def v8(lab):
    """A limit for the work and a question in one go: the question is answered, and the limit is
    not lost behind the answer."""
    at_work(lab, "Plan the checkout migration, with two sub-agents for the work. Keep the rollout "
                 "short. Only a plan, launch nothing yet.",
            [{"run": "python3 replay.py", "output": "ok", "takes": 18},
             {"answer": "The plan: a rollout of a week, by two sub-agents."}],
            ["Now it is two days."])
    lab.send("meaning max 2 days", "limit")
    time.sleep(0.6)
    lab.send("where are the sub-agents?", "question")
    lab.wait(lambda: len(lab.worker("ended")) > 1 or
             (lab.worker("ended") and lab.state() == "done"), 60)
    lab.settled()
    return {
        "the limit reached the worker with no other word of the user's":
            "meaning max 2 days" in worker_read(lab),
        "at most one line of the front desk's": len(front_desk_said(lab)) <= 1,
    }


CONVERSATION = {f"V{n}": (play, {}) for n, play in enumerate((v1, v2, v3, v4, v5, v6, v7, v8), 1)}
