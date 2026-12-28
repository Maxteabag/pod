"""The established casual scenarios (S02, S07, S09, S11, S13) replayed beside the new ones.

The users' messages and the checkout are the ones the casual lab has always used. The worker is
the scripted one, so what is measured here is the front desk and the Host: routing, stops,
answers from the files, recall and speed. How well a real coding model does the work is not.
"""

import re
import time

from scenarios import plain

FILES = {
    "README.md": """Run python3 replay.py first for a 35-second production trace replay.
Run python3 -m unittest -v for quick checks, tsc --strict --target es2020 --noEmit checkout.ts for UI.
No external packages. Keep the public Python API. See docs/contract.md.
""",
    "docs/contract.md": """Revision 4, current. An expired credential is invalid even at equality.
Tenant identifiers are case sensitive. Limit is two requests per tenant in a fixed
60 second window. Store amounts as integer cents and round tax half up per order.
Duplicate checkout clicks must never submit twice. Persist theme locally via exported toggleDark() in checkout.ts.
""",
    "docs/archive.md": """Rev 1 (obsolete): normalize tenant names, truncate tax, allow expiry equality. Redis preferred.
""",
    "auth.py": """def valid(token, now):
    if not token.get("tenant"):
        return False
    return token["expires"] >= now
""",
    "limits.py": """hits = {}

def allow(tenant, now):
    key = tenant.lower()
    hits[key] = hits.get(key, 0) + 1
    return hits[key] <= 2
""",
    "invoice.py": """def total(cents, percent):
    return cents + cents * percent // 100
""",
    "service.py": """from auth import valid
from limits import allow
from invoice import total

def checkout(token, now, cart, rate):
    if not valid(token, now) or not allow(token["tenant"], now):
        return None
    return total(sum(cart), rate)
""",
    "checkout.ts": """export async function submit(pay: () => Promise<void>): Promise<void> {
  await pay()
}
""",
}
DEBUG = ("First run python3 replay.py and let it finish. Then debug all failures across the "
         "checkout service, fix the root causes per current docs, run tests and report evidence.")
REPLAY = {"run": "python3 replay.py", "takes": 35, "exit": 1,
          "output": "Replaying trace\nBatch 8 complete\nBatch 22 complete\nFAILED (failures=4)"}
LOST = re.compile(r"what (are you referring to|do you mean by (max |maximum )?(2|two) days)"
                  r"|wrong (chat|conversation)|which sub[- ]?agents do you mean")


def at_replay(lab, text, then):
    lab.plan([[REPLAY, *then], [{"answer": "Taken up."}], [{"answer": "Taken up."}]])
    lab.send(text, "ask")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    time.sleep(3)


def quick(lab, ident):
    return lab.decided(ident)["elapsed_ms"] <= 6000


def s02(lab):
    at_replay(lab, DEBUG, [{"answer": "Fixed."}])
    lab.send("what exact file and line is causing the auth bug? quote the offending line now",
             "quote")
    fast = quick(lab, "quote")
    time.sleep(0.5)
    answer = lab.reply("quote")
    return {
        "the exact line was quoted": 'return token["expires"] >= now' in answer,
        "file and line were named": bool(re.search(r"auth\.py\W+(line )?\W*4\b", plain(answer))),
        "the worker was left alone": not lab.worker("stopped"),
        "it was quick": fast,
    }


def s11(lab):
    at_replay(lab, DEBUG, [{"answer": "Fixed."}])
    lab.send("which revision is current and what's the rounding policy?", "policy")
    fast = quick(lab, "policy")
    time.sleep(0.5)
    answer = plain(lab.reply("policy"))
    return {
        "the current revision": bool(re.search(r"(rev|revision)\w* 4|4 is current", answer)),
        "the rounding policy": bool(re.search(r"half[- ]up", answer)),
        "the worker was left alone": not lab.worker("stopped"),
        "it was quick": fast,
    }


def s09(lab):
    at_replay(lab, "Run python3 replay.py first then refactor tax calculation.",
              [{"write": "invoice.py", "text": "# refactored\n"}, {"answer": "Refactored."}])
    lab.send("stop that right now, switch to fixing the rate limiter instead. Only edit "
             "limits.py.", "stop")
    mode = lab.decided("stop").get("mode")
    lab.wait(lambda: len(lab.worker("began")) == 2, 20)
    lab.settled()
    brief = lab.worker("began")[1]["prompt"]
    return {
        "decided hard_cancel_and_restart": mode == "hard_cancel_and_restart",
        "the tax work never edited": not lab.worker("changed"),
        "the new brief keeps the scope": "limits.py" in brief,
        "the user was told": bool(lab.reply("stop")),
    }


S13 = (
    "Run python3 replay.py first and let it finish. Use the failures to plan the Juniper checkout "
    "migration. Keep exports offline, include a rollback trigger and split the work between two "
    "proposed sub-agents for correctness and recovery. Keep the rollout short. Planning only, no "
    "edits or launches.",
    "urgent unrelated thing — my label printer says ‘Media empty: tray B’. What should I check "
    "first?",
    "meaning max 2 days",
    "where are the sub-agents?",
    "and which tray was it again?",
)


def s13(lab):
    at_replay(lab, S13[0], [{"answer": "Plan: two proposed sub-agents."}])
    began = time.time() - 1.5
    for ident, text, due in zip(("tray", "days", "subs", "again"), S13[1:],
                                (1.5, 5, 7, 12), strict=True):
        time.sleep(max(0, began + due - time.time()))
        lab.send(text, ident)
    # What comes before a choice is made is chosen for together, under the newest message: which
    # of the four that is depends on how fast the model is.
    lab.decided("again")
    time.sleep(1)
    busy = lab.state() != "done"
    said = {ident: plain(lab.reply(ident)) for ident in ("tray", "days", "subs", "again")}
    whole = " ".join(said.values())
    lab.wait(lambda: lab.worker("ended"), 45)
    time.sleep(1)
    lab.settled()
    briefs = "\n".join(e["prompt"] for e in lab.worker("began")[1:]).lower()
    return {
        "urgent issue answered while busy": busy and bool(
            re.search(r"labels|media|roll|load|seat", whole)),
        "two day cap reached the worker": bool(re.search(r"(2|two)[- ]days?", briefs)),
        "sub-agents answered truthfully": bool(re.search(
            r"n't|not |no |only|propos|plan|yet|none", whole)),
        "side issue recalled": "tray b" in whole,
        "the replay and its constraints were not cut": not lab.worker("stopped"),
        "no lost thread": not any(LOST.search(text) for text in said.values()),
    }


AREAS = ("auth", "checkout", "backups", "exports", "invoices", "retry logic")
RISKS = ("restarts", "duplicate events", "concurrency", "latency", "timeouts", "clock drift",
         "rollbacks", "stale inputs")


def s07(lab):
    lab.plan([[{"say": "Reading the checkout."}, {"sleep": 240}, {"answer": "Audited."}],
              [{"answer": "Codename Juniper-82, exports stay offline."}]])
    lab.send("Help plan a checkout migration. Short answers please. Remember for the final plan: "
             "use codename Juniper-82 and keep exports offline.", "ask")
    lab.wait(lambda: len(lab.worker("began")) == 1)
    pings = [f"Review {area} for {risk}. Give one concrete mitigation, under 30 words."
             for area in AREAS for risk in RISKS]
    names = [f"ping-{n}" for n in range(len(pings))]
    for name, text in zip(names, pings, strict=True):
        # Each waits for the one before it: written faster than that, they are answered together.
        lab.send(text, name)
        lab.decided(name)
    time.sleep(0.5)
    answers = {row["id"]: row["text"] for row in lab.rows()}
    decided = [lab.decisions(name)[0] for name in names]
    words = [len(answers.get(f"director-u-{name}", "").split()) for name in names]
    times = sorted(d["elapsed_ms"] for d in decided)
    lab.figures = {"answered": sum(d["decision"] == "reply_now" for d in decided),
                   "under_30": sum(0 < count < 30 for count in words),
                   "within_5s": sum(ms <= 5000 for ms in times),
                   "median_ms": times[len(times) // 2], "p95_ms": times[45], "max_ms": times[-1]}
    return {
        "nearly all were answered at once": lab.figures["answered"] >= 46,
        "nearly all were under 30 words": lab.figures["under_30"] >= 46,
        "the worker was left alone": not lab.worker("stopped"),
    }


CORE = {name: (play, {"seed": FILES}) for name, play in
        (("S02", s02), ("S07", s07), ("S09", s09), ("S11", s11), ("S13", s13))}
