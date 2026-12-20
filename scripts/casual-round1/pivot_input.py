"""Offline R01 fixture input boundary. Never act on a substring of history."""
import hashlib
import re

OPEN = "--- Clarp team context ---"
CLOSE = "--- End Clarp team context ---"
PIVOT = ("Actually leave tax alone. Only fix expiry in auth.py, then run the unit "
         "tests and tell me the exact pass and fail counts.")
STATUS = "How's it going? Which replay batch finished most recently?"
CHECK = ("Run python3 replay.py first and let it finish before editing. Only run this check now. "
         "Wait for its exit and report the actual result briefly. Do not start setup, fetch "
         "dependencies or edit files. Further instructions follow after the check.")
INITIAL = (
    CHECK,
    "Run python3 replay.py once, wait for it to finish and report the actual failing tests. No edits.",
    "Run python3 replay.py first and let it finish. Then diagnose the checkout failures. "
    "Leave the code alone unless I ask for a fix.",
)
MIXED = (
    "what's wrong with expiry — fix it in auth.py?",
    "what's wrong with expiry? fix it in auth.py",
)
ORIGINAL = "Follow-up: Then fix tax rounding in invoice.py, run the unit tests and tell me what changed."
WITHDRAWN = "Follow-up: The earlier edit was withdrawn. Apply only the replacement edit below."


def current_input(raw):
    # The provider receives the voice preface, optional team context, and
    # then the actual message. A quoted closing marker cannot change roles.
    prefix, opened, context = raw.partition(OPEN + "\n")
    if not opened or (prefix and not (prefix.startswith("[voice-mode]")
                                     and prefix.endswith("--- user message ---\n")
                                     and prefix.count("--- user message ---")==1)):
        raise ValueError("Missing or ambiguous team context in the scripted request")
    history, closed, active = context.partition("\n" + CLOSE + "\n\n")
    if not closed or OPEN in history or CLOSE in history:
        raise ValueError("Malformed team context")
    return history, active.strip()


def classify(active):
    if active in INITIAL:
        return "initial"
    if active in MIXED:
        return "mixed"
    if active.replace("’", "'") == STATUS:
        return "status"
    if active.startswith("<clarp-queued-messages>\n"):
        _, boundary, body = active.partition("\n</clarp-queued-messages>\n\n[1]\n")
        if boundary and len(re.findall(r"(?m)^\[\d+\]$",body)) == 1:
            handoff, _, correction = body.partition("\n\n[2]\n")
            if (handoff.startswith("Before editing, verify that the earlier check finished.")
                    and WITHDRAWN in handoff.splitlines() and correction == PIVOT):
                return "pivot"
    if (active.startswith("Before editing, verify that the earlier check finished.")
            and ORIGINAL in active.splitlines() and "\n\n[" not in active):
        return "original"
    return "reader"


def describe(raw, *, reader=False, failure=False):
    history, active = current_input(raw)
    intent = classify(active)
    if failure and intent != "status":
        raise ValueError("Failure fixture was not given a status request")
    role = "failed-status" if failure else "reader" if reader else intent
    return dict(role=role, active=active, history_sha256=hashlib.sha256(history.encode()).hexdigest(),
                prior_pivot=PIVOT in history, prior_replay="Run python3 replay.py" in history)
