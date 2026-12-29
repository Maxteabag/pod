#!/usr/bin/env python3
"""Three independent rounds of paired, serial subscription calls."""
from contextlib import ExitStack, closing
import hashlib
import json
import os
from pathlib import Path
import random
import tempfile

import compare as c
from grade import constant

PREFIX = c.OUT / "fluid-call-sim-v2"
RAW = PREFIX.with_name(PREFIX.name + "-raw.json")
ARMS = ("opus_alone", "opus_notes", "opus_direct")
ROUNDS = 3
SCENARIOS = {k: (cat, min(30, dur), words) for k, (cat, dur, words) in c.CASES.items()
             if cat in ("lookup", "conversation")}
SCENARIOS.update({
    "access": ("recall", 22.5, [
        "Please recall the Juniper meeting notes.",
        "I'm writing up the access decision",
        "for a group that missed the review.",
        "They need the route we actually picked,",
        "the slope and the resting interval.",
        "They also need to understand why",
        "we put in those regular breaks.",
        "What should I put on the slide?",
        "Keep it to one spoken sentence.",
    ]),
    "timeline": ("recall", 25, [
        "Recall the Oriole exhibit timeline notes",
        "and fetch the official Python 3.13.0 release page.",
        "I'm making a calendar for the launch",
        "and need to explain our timing.",
        "Use the date of the final release",
        "and our agreed delay from the notes.",
        "What exact publication date does that imply,",
        "how long is the gap and why?",
        "Give me one line with the date,",
        "including the year, and our reasoning.",
    ]),
    "rain": ("recall", 22.5, [
        "Please recall the Harbour run sheet",
        "and use the signed rain plan.",
        "I'm briefing a group of volunteers",
        "who only saw the old version.",
        "They need to know where to gather,",
        "the time and what to wear.",
        "It would help to explain why",
        "we chose that particular meeting point.",
        "What should I tell them in one sentence?",
    ]),
    "queue": ("pivot", 24, [
        "Check the recording timeouts in judge.rs.",
        "I'm trying to compare the listener",
        "with the handler that takes over.",
        "Give LISTENS_WITHIN and WITHIN in seconds.",
        "Please keep them in that order.",
        "This is for a tiny display",
        "so just give me the two numbers.",
        "Actually only give spoken.rs HELD_AT_MOST instead.",
    ]),
    "venue": ("pivot", 24, [
        "For a rainy afternoon workshop, choose",
        "the covered terrace or the indoor hall.",
        "Both spaces have room for everyone.",
        "The terrace costs nothing to book",
        "and the hall costs fifty pounds.",
        "Choose the cheapest available dry space.",
        "Give me just the venue name.",
        "Wait, terrace is closed for repairs.",
    ]),
    "crates": ("pivot", 24, [
        "For a delivery of forty eight jars",
        "we're packing six jars per crate.",
        "We have plenty of empty crates",
        "and each one has the same capacity.",
        "How many full crates will we ship?",
        "I just need the crate count",
        "as a number for my packing sheet.",
        "Correction, twelve jars per crate instead.",
    ]),
})


def ground_truth():
    defs = {name: constant(file, name, git) for file, name, git in (
        ("judge.rs", "LISTENS_WITHIN", False), ("judge.rs", "WITHIN", False),
        ("kept.rs", "KEPT_FOR", True), ("capabilities.rs", "HOST_CONTRACT", False),
        ("spoken.rs", "HELD_AT_MOST", False))}
    host = c.read("host", "version")
    page = c.read("web_fetch", c.PAGE)
    if page["results"] != ["Release date: Oct. 7, 2024"]:
        raise ValueError("recheck release fixture")
    expected = {
        "sources": [defs[n]["value"] for n in ("LISTENS_WITHIN", "WITHIN", "KEPT_FOR")],
        "host": [int(host.split("contract ")[-1]), defs["HOST_CONTRACT"]["value"]],
        "web": "2024-10-07",
        "queue": defs["HELD_AT_MOST"]["value"],
        "venue": "indoor hall",
        "crates": 4,
        "access": c.NOTES["Juniper"],
        "timeline": c.NOTES["Oriole"] + " Final release 2024-10-07. Publish 2024-10-21.",
        "rain": c.NOTES["Harbour"],
    }
    return dict(expected=expected, definitions=defs, installed=host, page=page)


def write(path, data):
    tmp = path.with_suffix(".pending")
    tmp.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n")
    tmp.replace(path)


def replay(stack, root, agents, history, key, alone_first):
    category, duration, words = SCENARIOS[key]
    final = " ".join(words)
    arms = {}
    case = dict(category=category, duration_s=duration, final=final, arms=arms)

    def respond(name, brief=None, prep=None):
        a = agents[name]
        trial = c.answer(a, a.ask, name, final, brief, prep)
        arms[name] = trial
        print(key, name, trial["text_s"], trial["answer"], flush=True)

    if alone_first:
        respond("opus_alone")
    spec = stack.enter_context(closing(c.Opus(root / key)))
    case["helper_seed"] = c.seed(spec.ask, history[-60000:])
    log, eos, brief = c.prepare(spec, spec.ask, key, words, duration)
    respond("opus_direct", brief, (log, eos))
    case.update(brief=brief, speech=c.elapsed(log, eos))
    respond("opus_notes", brief)
    if not alone_first:
        respond("opus_alone")
    exchange = {"Heard": final, "Given": arms["opus_direct"]["answer"]}
    chunks, usage = agents["copy"].ask(
        "Store this completed exchange as context. Reply only STORED. No tools.\n" + json.dumps(exchange))
    case["main_copy"] = dict(exchange=exchange, ack="".join(s for _, s in chunks), usage=usage)
    return case


def main():
    os.umask(0o077)
    if os.nice(0) != 19:
        raise RuntimeError("launch at nice 19")
    history = c.history(4400)
    config = dict(history_chars=len(history), history_sha256=hashlib.sha256(history.encode()).hexdigest(),
                  helper_chars=60000, models=dict.fromkeys(ARMS, c.OPUS), truth=ground_truth(),
                  source_sha256={p.name: hashlib.sha256(p.read_bytes()).hexdigest()
                                 for p in (Path(__file__), Path(c.__file__))})
    run = json.loads(RAW.read_text()) if RAW.exists() else dict(config=config, rounds=[])
    if run["config"] != config:
        raise ValueError("source or ground truth changed since checkpoint")
    for r in range(ROUNDS):
        order = list(SCENARIOS)
        random.Random(20261229 + r).shuffle(order)
        if len(run["rounds"]) == r:
            run["rounds"].append(dict(order=order, seeds=[], cases={}))
        block = run["rounds"][r]
        if set(block["cases"]) == set(order):
            continue
        with tempfile.TemporaryDirectory(dir=c.OUT, prefix="paired-opus-") as tmp, ExitStack() as stack:
            root = Path(tmp)
            agents = {}
            seeds = {}
            for name in (*ARMS, "copy"):
                print("round", r + 1, "warming", name, flush=True)
                a = agents[name] = stack.enter_context(closing(c.Opus(root / name)))
                seeds[name] = c.seed(a.ask, history[-60000:] if name == "opus_direct" else history)
            block["seeds"].append(seeds)
            write(RAW, run)
            for i, key in enumerate(order):
                if key in block["cases"]:
                    continue
                print("round", r + 1, "starting", key, flush=True)
                with ExitStack() as turn:
                    case = replay(turn, root, agents, history, key, (r + i) % 2 == 0)
                case["seed_index"] = len(block["seeds"]) - 1
                block["cases"][key] = case
                write(RAW, run)


if __name__ == "__main__":
    main()
