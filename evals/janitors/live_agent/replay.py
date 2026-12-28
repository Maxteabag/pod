#!/usr/bin/env python3
"""Lets invented people talk at the pace of speech, and reads along the way the Host does.

`run_cases.py` asks about one moment. This is about a whole talk: is each thing asked for done once,
how long after it was said, and how often was each model asked? A reading takes as long as the model
takes, and the words said meanwhile are in the next one. Nothing is done; what is wanted is taken as
done and shown to the next reading.

    python3 evals/janitors/live_agent/replay.py --model <the Deep Janitor Default> --listener-model <the Fast one>

It takes the options of `run_cases.py`, and about two minutes.
"""

from __future__ import annotations

import concurrent.futures
import json
import re
import sys

import run_cases

WORDS_A_SECOND = 2.5
# In a talk, `|name|` stands where the request for `name` has been said in full.
TALKS = {
    "pier": "The new pier looks good in the drawings, much better than I had feared. Put on the harbor tour while I think about the railing.|open.video| "
            "The old one is rusty, and I am not sure that paint is enough. My brother says it is, but he says that about everything. "
            "If we replace it we should do it before the summer, when the boats come in, and not in the middle of it like last time.",
    "website": "I had three calls about the opening hours today. They are wrong on the website, we close at six in winter, so get Marlow to fix that.|agent.message| "
               "It is my own fault, I never told anybody. We used to close at eight, all year, when there was still a kiosk. "
               "I miss the kiosk a little, it smelled of coffee down there in the morning.",
    "musing": "I keep thinking about how a place changes when nobody uses it. The north shed was full of people once. "
              "Some day I would like to make something of it, a workshop maybe, or a room for the school. Somebody ought to look at the roof first. "
              "I told the council that last year and they nodded. They always nod. If we ever show them the harbor tour we should probably cut the boring parts.",
    "norsk": "Det blåser mye i dag, og jeg blir nok sittende her en stund. Jeg lurer på om vi burde ha gjort drivhuset større. "
             "Åpne oversikten over drivhuset, så får jeg se temperaturen.|open.dashboard| Det er lett å si nå, men da vi bygde det var det ingen som trodde på tomatene. "
             "Nå er det ingen som vil ha noe annet, og det er vel slik det går.",
    "crane": "I watched the crane video again this morning, twice actually. It is wrong in every way, so delete it.|artifact.delete| "
             "We should film a new one in the spring, when the light is better and the crane has been painted. "
             "I would start with the hook, slowly, and then the whole arm against the sky. No music this time.",
    "two": "It is getting late and this screen is blinding, make it dark please.|setting.set| So the fee. We said it goes up in January and nobody complained, which worries me more than complaints would. "
           "Oh, and note that the lamp on the east pier is broken.|lockdown.note_add| Anyway, the fee. Maybe people have not read the letter. "
           "I would not have read it either, it was two pages long.",
    "accounts": "Tomorrow I will sit down with the accounts myself. First the invoices, then the berth fees, and then lunch. "
                "Last year I asked Tilda to do all of it and it took her four minutes, which was a little humbling. But I like to see the numbers go by. "
                "It is like watching the boats come in, you learn who is late and who is always late.",
    "greenhouse": "The seedlings are up already, much too early. Fennel should know that they say frost on Thursday, pass that on.|agent.message| "
                  "My mother covered hers with newspapers, every night in April, and took them off again in the morning. "
                  "I found one of those papers last year in the shed, from the week I was born, with a hole where the tomatoes had pushed through.",
}


def heard(words: list[str], count: int) -> dict:
    """The talk after so many words: the sentences that ended are settled, the last one is not."""
    said = " ".join(words[:count])
    done = [part.strip() for part in re.findall(r"[^.]*\.", said)]
    if count >= len(words):
        return {"stream": done, "unsettled": ""}
    # What was said last has not settled yet, also where it is a whole sentence.
    rest = said[said.rfind(".") + 1:].strip()
    if not rest and done:
        rest = done.pop()
    return {"stream": done, "unsettled": rest.lower().replace(",", "").rstrip(".")}


def talk(name: str, args) -> dict:
    parts = re.split(r"\|([a-z_.]+)\|", TALKS[name])
    words, due = [], []
    for n, part in enumerate(parts):
        if n % 2:
            due.append((part, len(words) / WORDS_A_SECOND))
        else:
            words += part.split()
    clock, done, read_before, last = 1.6, [], None, -1
    got = {"listener": [], "actor": [], "failed": 0}

    def reading(what: str, count: int, **more) -> dict | None:
        listens = what == "listener"
        given = run_cases.shown({**heard(words, count), "done": [
            {**one, "seconds_ago": round(clock - at)} for at, one in done]})
        prefix = "listener_" if listens else ""
        ran = run_cases.answer(*(getattr(args, prefix + key) for key in ("tool", "model", "effort", "instructions")),
                               run_cases.LISTENS if listens else run_cases.SCHEMA, {**given, **more},
                               getattr(args, prefix + "timeout"))
        got[what].append(ran)
        got["failed"] += ran["found"] is None
        return ran

    while last < len(words):
        last = count = min(len(words), round(clock * WORDS_A_SECOND))
        if args.listener_model:
            ran = reading("listener", count, read_before=read_before)
            clock += ran["ms"] / 1000
            if (ran["found"] or {}).get("wake") is False:
                clock = max(clock, (count + 1) / WORDS_A_SECOND)
                continue
            last = count = min(len(words), round(clock * WORDS_A_SECOND))
        ran = reading("actor", count)
        clock += ran["ms"] / 1000
        if ran["found"] is None:
            continue
        now = heard(words, count)
        read_before = {"segment": len(now["stream"]) - 1 if now["stream"] else None, "unsettled": now["unsettled"]}
        tap = {row["do"]: row["tap"] for row in run_cases.CAN}
        for one in ran["found"].get("actions", []):
            waits = one["ask_first"] or tap.get(one["do"], True)
            done.append((clock, {"do": one["do"], "params": json.loads(one["params_json"]), "because": one["because"],
                                 "segment": one["segment"], "status": "waiting" if waits else "applied",
                                 "error": None, "result": {}}))
    left = list(done)
    got["waits"], got["missed"] = [], []
    for what, said_at in due:
        match = next((one for one in left if one[1]["do"] == what), None)
        if match is None:
            got["missed"].append(what)
        else:
            left.remove(match)
            got["waits"].append(match[0] - said_at)
    got["extra"] = [one["do"] for _, one in left]
    return got


def main() -> int:
    args = run_cases.options(__doc__).parse_args()
    names = [name for name in TALKS if not args.only or name in args.only]
    total = {"listener": [], "actor": [], "waits": [], "wrong": 0, "failed": 0}
    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool:
        for name, got in zip(names, pool.map(lambda name: talk(name, args), names)):
            print(f"{name}: missed {got['missed']}, too much {got['extra']}, done after "
                  f"{[round(wait, 1) for wait in got['waits']]} s; listened {len(got['listener'])}, "
                  f"acted {len(got['actor'])}, no answer {got['failed']}", flush=True)
            for key in ("listener", "actor", "waits"):
                total[key] += got[key]
            total["wrong"] += len(got["missed"]) + len(got["extra"])
            total["failed"] += got["failed"]
    for key in ("listener", "actor"):
        print(f"{key}: asked {len(total[key])} times, {sum(one['tokens_in'] for one in total[key])} tokens in, "
              f"{sum(one['tokens_out'] for one in total[key])} out")
    waits = sorted(total["waits"])
    print(f"wrong {total['wrong']}, no answer {total['failed']}, done after a median of "
          f"{waits[len(waits) // 2] if waits else 0:.1f} s, {waits[-1] if waits else 0:.1f} s at most")
    return 0


if __name__ == "__main__":
    sys.exit(main())
