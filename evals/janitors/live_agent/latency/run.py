#!/usr/bin/env python3
"""How long after somebody asked for a thing did it happen, and where did the time go?

Starts a Host of its own (`host.py`) that knows as many agents, artifacts and commands as a busy owner's
(`world.py`), and lets invented people talk to it through the iOS app's way of sending (`phone.py`). The models are the
real ones, on the included subscriptions. Nothing real is read or done.

    python3 evals/janitors/live_agent/latency/run.py --host-bin <directory with clarp-host and clarp-shim> \\
        --deep claude:<the Deep Janitor Default> --fast agy-acp:<the Fast one> [--in-flight 1 3] [--no-listener]

A run takes about a minute and a half: talks go at the pace of speech.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import signal
import statistics
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]

import host  # noqa: E402
import phone  # noqa: E402
from talks import ALL  # noqa: E402

STAGES = ("speech", "client", "queue", "listener", "handler", "execute")


def stages(asked: phone.Asked, action: dict, client: phone.Client, listened: list[dict], read: list[dict]) -> dict:
    """The seconds between the last word of a request and its being done, by where they went."""
    decided = action["decided_at_ms"] / 1000
    command = (action.get("receipt") or {}).get("command_id")
    done = client.done_at.get(command) or max(decided, action["changed_at_ms"] / 1000)
    reading = min(read, key=lambda one: abs(one["ended"] / 1000 - decided), default=None)
    began = min(reading["began"] / 1000 if reading else decided, decided)
    # The run log names no recording: a listener is the one that ended as the reading it woke began.
    heard = min((one for one in listened if one["outcome"] != "unchanged"),
                key=lambda one: abs(one["ended"] / 1000 - began), default=None)
    if heard and abs(heard["ended"] / 1000 - began) > 0.25:
        heard = None
    posted = min(asked.posted or decided, decided)
    first = heard["began"] / 1000 if heard else began
    return {
        "speech": asked.shown - asked.said, "client": posted - asked.shown, "queue": max(0.0, first - posted),
        "listener": max(0.0, began - max(first, posted)) if heard else 0.0,
        "handler": decided - max(began, posted), "execute": done - decided, "total": done - asked.said,
    }


async def one_talk(own: host.Host, name: str, sends: int, turn: int) -> dict:
    client = phone.Client(own, f"{name}-{sends}-{turn}".replace("_", "-"), phone.talk(ALL[name]), sends)
    await client.run()
    return {"name": name, "sends": sends, "client": client}


def judged(own: host.Host, ran: dict, mine: dict[str, list[dict]]) -> dict:
    client, left = ran["client"], list(ran["client"].actions)
    got = {"talk": ran["name"], "sends": ran["sends"], "posts": client.posts, "most_out": client.most_out, "errors": client.errors,
           "requests": [], "missed": []}
    for asked in client.talk.asked:
        # Done twice, it was done when the last of them was: the first had only half of it.
        match = max((one for one in left if one["do"] == asked.what), key=lambda one: one["decided_at_ms"], default=None)
        if match is None:
            got["missed"].append(asked.what)
            continue
        left.remove(match)
        got["requests"].append({"do": asked.what, "status": match["status"], "with": match.get("params"),
                                **{key: round(value, 2) for key, value in
                                   stages(asked, match, client, mine["live_listener"], mine["live_agent"]).items()}})
    said = {asked.what: asked.said for asked in client.talk.asked}
    got["extra"] = [{"do": one["do"], "with": one.get("params"), "after_the_last_word":
                     round(one["decided_at_ms"] / 1000 - said[one["do"]], 2) if one["do"] in said else None} for one in left]
    return got


async def everything(own: host.Host, args: argparse.Namespace) -> list[dict]:
    own.listen(asyncio.get_running_loop())
    room, results = asyncio.Semaphore(args.parallel), []

    async def go(name: str, sends: int, turn: int) -> None:
        async with room:
            results.append(await one_talk(own, name, sends, turn))
            print(f"{time.time() - args.began:4.0f} s: {name} ({sends} in flight) is over", file=sys.stderr, flush=True)

    await asyncio.gather(*(go(name, sends, turn) for turn in range(args.repeat) for name in args.only or ALL for sends in args.in_flight))
    return results


def spread(values: list[float]) -> str:
    values = sorted(values)
    return (f"p50 {statistics.median(values):.1f}, p95 {values[min(len(values) - 1, round(0.95 * (len(values) - 1)))]:.1f}, "
            f"worst {values[-1]:.1f}") if values else "none"


def told(results: list[dict]) -> str:
    requests = [one for got in results for one in got["requests"]]
    lines = [f"seconds from the last word of a request until it was done ({len(requests)} requests): "
             + spread([one["total"] for one in requests])]
    lines += [f"  {stage}: {spread([one[stage] for one in requests])}" for stage in STAGES]
    lines.append(f"missed {[(got['talk'], got['missed']) for got in results if got['missed']]}, "
                 f"too much {[(got['talk'], [one['do'] for one in got['extra']]) for got in results if got['extra']]}, "
                 f"errors {sum(len(got['errors']) for got in results)}")
    return "\n".join(lines)


def tier(text: str) -> dict:
    backend, _, rest = text.partition(":")
    model, _, effort = rest.partition("@")
    return {"backend": backend, "model": model, "effort": effort}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--host-bin", type=Path, required=True)
    parser.add_argument("--recorded", action="store_true",
                        help="no models: stand-ins that take as long as real readings took (`recorded.py`)")
    parser.add_argument("--deep", type=tier, default="claude:recorded-deep", help="backend:model[@effort] of the model that acts")
    parser.add_argument("--fast", type=tier, default="claude:recorded-fast", help="the same of the one that listens")
    parser.add_argument("--no-listener", action="store_true", help="the model that acts reads everything itself")
    parser.add_argument("--in-flight", type=int, nargs="*", default=[1],
                        help="how many requests the app has out at most; with several, every talk is held with each, side by side")
    parser.add_argument("--only", nargs="*", choices=list(ALL))
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--parallel", type=int, default=6)
    parser.add_argument("--env", action="append", default=[], help="NAME=VALUE for the Host")
    parser.add_argument("--out", type=Path, help="where to keep every request, as JSON")
    args = parser.parse_args()
    started = time.time()
    # Ended from outside, it still takes its Host away.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    bin_, env = args.host_bin.resolve(), dict(one.split("=", 1) for one in args.env)
    if args.recorded:
        env |= {"CLARP_CLAUDE_PROGRAM": str(HERE / "recorded.py")}
    elif not (args.deep["model"] and args.fast["model"]) or "recorded" in args.deep["model"] + args.fast["model"]:
        parser.error("--deep and --fast name the models, unless --recorded stands in for them")
    with host.Host(bin_ / "clarp-host", bin_ / "clarp-shim", args.fast, args.deep, env) as own:
        own.pool = ThreadPoolExecutor(600)
        if args.no_listener:
            own.ask("PATCH", "/modules/recordings/janitors/live_listener", {"enabled": False})
        began = args.began = time.time()
        print(f"the Host is ready after {began - started:.0f} s", flush=True)
        ran = asyncio.run(everything(own, args))
        readings = {name: own.readings(name) for name in ("live_listener", "live_agent")}
        results = [judged(own, one, readings) for one in ran]
        for got in results:
            print(json.dumps(got, ensure_ascii=False))
        for sends in sorted({got["sends"] for got in results}):
            print(f"== requests in flight at most: {sends}")
            print(told([got for got in results if got["sends"] == sends]))
        for name, ran_ in readings.items():
            print(f"{name}: asked {len(ran_)} times, seconds {spread([one['ms'] / 1000 for one in ran_])}, "
                  f"failed {sum(one['outcome'] == 'error' for one in ran_)}")
        print(f"took {time.time() - began:.0f} s")
        if args.out:
            args.out.write_text(json.dumps({"results": results, "readings": readings}, indent=1), encoding="utf-8")
        said = [line for line in own.said if "Live Agent" in line or "listened" in line or "panick" in line]
        print("\n".join(said[-8:]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
