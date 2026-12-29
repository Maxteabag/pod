#!/usr/bin/env python3
"""Asks the judge of a recording's Live Agent about each case of `cases.jsonl`.

Every case is sent as the Host sends it: the prompt, the schema and what the Host itself can do are
read from the Host's source, and `world.json` holds an invented phone and invented agents. Nothing
is done: what the model wants is written as predictions for `run_eval.py`.

    python3 evals/janitors/live_agent/run_cases.py --model <the Deep Janitor Default> \\
        --listener-model <the Fast Janitor Default> --out /var/tmp/loop1.jsonl

Without `--listener-model` one model reads every case itself. It needs a signed-in `claude`, and `agy`
for a listener, and takes about a minute.

With `--kept` the model that acts is kept at hand as in a running recording: it has read everything but the words
before, and only its answer to them is timed. `--large` shows it as many agents, artifacts and commands as a busy
owner has (`latency/world.py`). Without `--kept` that is dear: nothing of the question is in the provider's cache.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from kept import Kept, since  # noqa: E402

ALL: list[Kept] = []
CRATES = HERE.parents[2] / "server-rs/crates"
LIVE = CRATES / "clarp-host/src/features/recordings/live_agent"
WORLD = json.loads((HERE / "world.json").read_text(encoding="utf-8"))


def source(path: Path, pattern: str) -> str:
    return re.search(pattern, path.read_text(encoding="utf-8"), re.S)[1]


def own_commands() -> list[dict]:
    names = dict(re.findall(r'const (\w+): &str = "([^"]+)";', (LIVE / "act.rs").read_text(encoding="utf-8")))
    rows = re.findall(r'own\(\s*act::(\w+),\s*"([^"]+)",\s*json!\((\{.*?\})\),?\s*\)',
                      (LIVE / "judge.rs").read_text(encoding="utf-8"), re.S)
    assert len(rows) == 4, "the Host's own commands were not found in judge.rs"
    return [{"do": names[name], "about": about, "params": json.loads(params), "tap": False}
            for name, about, params in rows]


def done_by_the_host() -> set[str]:
    """What the Host does itself. It leaves a phone's command of that name out of what it offers."""
    act = LIVE / "act.rs"
    names = dict(re.findall(r'const (\w+): &str = "([^"]+)";', act.read_text(encoding="utf-8")))
    return {names[name] for name in re.findall(r"\w+", source(act, r"OWN: \[&str; \d+\] =\s*\[(.*?)\]"))}


SCHEMA = source(LIVE / "judge.rs", r'SCHEMA: &str = r#"(.*?)"#;')
SYSTEM = source(CRATES / "clarp-backend/src/claude/mod.rs", r'READ_SYSTEM_PROMPT: &str =\s*"(.*?)";')
LISTENS = source(LIVE / "judge.rs", r'LISTENS: &str = r#"(.*?)"#;')
CAN = own_commands() + [row for row in WORLD["can"] if row["do"] not in done_by_the_host()]
GOES_ON = source(LIVE / "judge.rs", r'GOES_ON: &str = "(.*?)";').replace("\\\n", "")


def enlarge() -> None:
    """Makes the world as large as a busy owner's. What the cases are about stands first, as it was."""
    from latency import world
    known = {row["do"] for row in CAN} | done_by_the_host()
    CAN.extend({"do": one["id"], "about": one["description"], "params": one["params_schema"].get("properties", {}),
                "tap": not one.get("reversible", False)} for one in world.commands() if one["id"] not in known)
    small = {one["session"] for one in WORLD["agents"]}
    WORLD["agents"] += [{"session": one["session"], "name": one["name"], "folder": f"/srv/{one['cwd']}",
                         **({"helper": True} if "parent" in one else {})} for one in world.agents() if one["session"] not in small]
    WORLD["playable"], WORLD["dashboards"] = world.artifacts(), world.dashboards()


def shown(given: dict) -> dict:
    stream = [{"segment": n, "at": f"{n // 6}:{n % 6 * 10:02}", "speaker": None,
               **(said if isinstance(said, dict) else {"text": said})}
              for n, said in enumerate(given["stream"])]
    agents = [{**agent, **given.get("agents", {}).get(agent["session"], {})} for agent in WORLD["agents"]]
    return {
        "local_time": "Tuesday 2026-12-15 10:20",
        "stream": stream,
        "unsettled": given.get("unsettled", ""),
        "saved_seconds_ago": given.get("saved_seconds_ago"),
        "phone": {"now": given.get("now"), "screen": given.get("screen", WORLD["screen"]),
                  "settings": WORLD["settings"]},
        "done": given.get("done", []),
        "can": CAN,
        "agents": agents,
        "tools": WORLD["tools"],
        "playable": WORLD["playable"],
        "dashboards": WORLD["dashboards"],
        "lockdown": given.get("lockdown"),
    }


def answer(tool: str, model: str, effort: str, instructions: Path, schema: str, given: dict, seconds: int) -> dict:
    """One question to a model the way the Host asks it, with nothing it could act with."""
    asked = f"INPUT:\n{json.dumps(given, ensure_ascii=False)}"
    told = instructions.read_text(encoding="utf-8")
    flags = ["--model", model, *(["--effort", effort] if effort else []), "--output-format", "json"]
    if tool == "agy":
        words = f"{told}\n\n{asked}\n\nReturn only a JSON answer matching this schema: {schema}"
        command, words = ["agy", "-p", words, "--no-server", "--mode", "plan", *flags], None
    else:
        words = f"{told}\n{asked}\nReturn only the assistant answer as one JSON object matching this exact schema: {schema}"
        command = ["claude", "-p", "--no-session-persistence", "--strict-mcp-config", "--tools", "",
                   "--disable-slash-commands", "--setting-sources", "", "--system-prompt", SYSTEM, *flags]
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLARP_", "POD_", "CLAUDE"))}
    began = time.monotonic()
    with tempfile.TemporaryDirectory(dir="/var/tmp") as empty:
        try:
            ran = subprocess.run(command, input=words, stdin=None if words else subprocess.DEVNULL, timeout=seconds,
                                 capture_output=True, text=True, cwd=empty, env=env)
            said = json.loads(ran.stdout)
        except (subprocess.TimeoutExpired, ValueError):
            said = {}
    raw = said.get("response" if tool == "agy" else "result") or ""
    usage = said.get("usage") or {}
    read = sum(usage.get(kind) or 0 for kind in ("input_tokens", "cache_creation_input_tokens",
                                                 "cache_read_input_tokens", "cache_read_tokens"))
    try:
        found = json.loads(raw[raw.index("{"):raw.rindex("}") + 1])
    except ValueError:
        found = None
    return {"raw": raw, "found": found, "ms": round((time.monotonic() - began) * 1000),
            "tokens_in": read, "tokens_out": usage.get("output_tokens") or 0}


MINE = threading.local()


def kept_for(args: argparse.Namespace) -> Kept:
    """A model that knows nothing yet. Each thread keeps its `agy`, and has it begin another conversation."""
    if args.tool == "agy" and getattr(MINE, "kept", None):
        MINE.kept.anew()
        return MINE.kept
    told = args.instructions.read_text(encoding="utf-8") + ("" if args.tool == "agy" else f"\n\n{GOES_ON}")
    MINE.kept = Kept(args.tool, args.model, args.effort, told, SCHEMA, SYSTEM)
    ALL.append(MINE.kept)
    return MINE.kept


def answer_kept(args: argparse.Namespace, given: dict) -> dict:
    """The same question to a model that is running already. `claude` has read everything but the words."""
    before, raw, took, found = shown({"stream": []}), "", args.timeout * 1000, None
    try:
        kept = kept_for(args)
        if args.tool == "agy":
            # It has each question in a conversation of its own, and is shown everything.
            raw, took = kept.tell(given, 20)
        else:
            kept.tell(before, args.timeout)
            raw, took = kept.tell(since(before, given), 20)
        found = json.loads(raw[raw.index("{"):raw.rindex("}") + 1])
    except (ValueError, RuntimeError, OSError, EOFError, KeyError) as why:
        raw = raw or repr(why)
    if MINE.kept and (args.tool != "agy" or found is None):
        MINE.kept.end()
        MINE.kept = None
    return {"raw": raw, "found": found, "ms": took}


def ask(case: dict, args: argparse.Namespace) -> dict:
    """What comes of a case: with a listener, the model that acts is asked only where it wakes it."""
    given = shown(case["input"])
    got = {"id": case["id"], "woken": True}
    if args.listener_model:
        heard = answer(args.listener_tool, args.listener_model, args.listener_effort, args.listener_instructions,
                       LISTENS, {**given, "read_before": case["input"].get("read_before")}, args.listener_timeout)
        wake = (heard["found"] or {}).get("wake")
        # As in the Host: a listener that gives no answer wakes the other.
        got.update(listener=heard, listener_failed=not isinstance(wake, bool), woken=wake is not False)
    if not got["woken"]:
        return {**got, "action": "silent", "wanted": [], "latency_ms": got["listener"]["ms"]}
    acted = (answer_kept(args, given) if args.kept else
             answer(args.tool, args.model, args.effort, args.instructions, SCHEMA, given, args.timeout))
    got.update(actor=acted, latency_ms=acted["ms"] + got.get("listener", {}).get("ms", 0))
    try:
        tap = {row["do"]: row["tap"] for row in CAN}
        got["wanted"] = [{"do": one["do"], "params": json.loads(one["params_json"]), "chip": one["chip"],
                          "waits": one["ask_first"] or tap.get(one["do"], True)} for one in acted["found"]["actions"]]
        got["action"] = "act" if got["wanted"] else "silent"
    except (ValueError, KeyError, TypeError):
        got.update(action="error", wanted=[])
    return got


def told_of(cases: list[dict], got: list[dict]) -> str:
    """How often the listener woke the other, and the requests it slept through."""
    due = {case["id"] for case in cases if case["expected"]["action"] == "act"}
    woken = {one["id"] for one in got if one["woken"]}
    failed = [one["id"] for one in got if one.get("listener_failed")]
    return (f"woken for {len(woken)} of {len(got)}; for {len(woken & due)} of {len(due)} requests, "
            f"missed {sorted(due - woken)}; for nothing {sorted(woken - due)}; no answer {failed}")


def options(about: str) -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=about, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--model", required=True, help="the model that acts: that of the Host's Deep Janitor Default")
    parser.add_argument("--tool", choices=("claude", "agy"), default="claude", help="the CLI that runs it")
    parser.add_argument("--effort", default="", help="its effort, where one is set")
    parser.add_argument("--instructions", type=Path, default=LIVE / "prompt.txt",
                        help="the prompt to run, to compare another version of it")
    parser.add_argument("--listener-model", default="",
                        help="the model that listens: that of the Fast Janitor Default. Without it --model reads all")
    parser.add_argument("--listener-tool", choices=("claude", "agy"), default="agy")
    parser.add_argument("--listener-effort", default="")
    parser.add_argument("--listener-instructions", type=Path, default=LIVE / "listener.txt")
    parser.add_argument("--listener-timeout", type=int, default=20, help="seconds, as long as the Host waits")
    parser.add_argument("--only", nargs="*", help="the ids to run, where not all")
    parser.add_argument("--parallel", type=int, default=8)
    parser.add_argument("--timeout", type=int, default=45, help="seconds, as long as the Host waits")
    return parser


def main() -> int:
    parser = options(__doc__)
    parser.add_argument("--out", type=Path, required=True, help="predictions JSONL to write")
    parser.add_argument("--kept", action="store_true", help="the model that acts is kept at hand, as in a recording")
    parser.add_argument("--large", action="store_true", help="show it a busy owner's agents, artifacts and commands")
    args = parser.parse_args()
    if args.large:
        enlarge()
    lines = (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()
    cases = [case for case in map(json.loads, filter(None, lines)) if not args.only or case["id"] in args.only]
    results = []
    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool, args.out.open("w", encoding="utf-8") as out:
        for got in pool.map(lambda case: ask(case, args), cases):
            results.append(got)
            print(got["id"], got["action"], "" if got["woken"] else "(not woken)", *(one["do"] for one in got["wanted"]),
                  f"{got['latency_ms'] / 1000:.1f}s", file=sys.stderr, flush=True)
            out.write(json.dumps(got, ensure_ascii=False) + "\n")
    for kept in ALL:
        kept.end()
    if args.listener_model:
        print(told_of(cases, results), file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
