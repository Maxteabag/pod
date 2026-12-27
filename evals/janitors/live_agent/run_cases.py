#!/usr/bin/env python3
"""Asks the judge of a recording's Live Agent about each case of `cases.jsonl`.

Every case is sent as the Host sends it: the prompt, the schema and what the Host itself can do are
read from the Host's source, and `world.json` holds an invented phone and invented agents. Nothing
is done: what the model wants is written as predictions for `run_eval.py`.

    python3 evals/janitors/live_agent/run_cases.py --model <the Deep Janitor Default> --out /var/tmp/loop1.jsonl

It needs a signed-in `claude` and takes about a minute.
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
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
CRATES = HERE.parents[2] / "server-rs/crates"
LIVE = CRATES / "clarp-host/src/features/recordings/live_agent"
WORLD = json.loads((HERE / "world.json").read_text(encoding="utf-8"))


def source(path: Path, pattern: str) -> str:
    return re.search(pattern, path.read_text(encoding="utf-8"), re.S)[1]


def own_commands() -> list[dict]:
    names = dict(re.findall(r'const (\w+): &str = "([^"]+)";', (LIVE / "act.rs").read_text(encoding="utf-8")))
    rows = re.findall(r'own\(\s*act::(\w+),\s*"([^"]+)",\s*json!\((\{.*?\})\),?\s*\)',
                      (LIVE / "judge.rs").read_text(encoding="utf-8"), re.S)
    assert len(rows) == 3, "the Host's own commands were not found in judge.rs"
    return [{"do": names[name], "about": about, "params": json.loads(params), "tap": False}
            for name, about, params in rows]


SCHEMA = source(LIVE / "judge.rs", r'SCHEMA: &str = r#"(.*?)"#;')
SYSTEM = source(CRATES / "clarp-backend/src/claude/mod.rs", r'READ_SYSTEM_PROMPT: &str =\s*"(.*?)";')
CAN = own_commands() + WORLD["can"]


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
        "playable": WORLD["playable"],
        "dashboards": WORLD["dashboards"],
        "lockdown": given.get("lockdown"),
    }


def ask(case: dict, args: argparse.Namespace) -> dict:
    prompt = (f"{args.instructions.read_text(encoding='utf-8')}\n"
              f"INPUT:\n{json.dumps(shown(case['input']), ensure_ascii=False)}\n"
              f"Return only the assistant answer as one JSON object matching this exact schema: {SCHEMA}")
    command = ["claude", "-p", "--no-session-persistence", "--strict-mcp-config", "--tools", "",
               "--disable-slash-commands", "--setting-sources", "", "--system-prompt", SYSTEM,
               "--model", args.model, *(["--effort", args.effort] if args.effort else [])]
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLARP_", "POD_", "CLAUDE"))}
    began = time.monotonic()
    with tempfile.TemporaryDirectory(dir="/var/tmp") as empty:
        try:
            raw = subprocess.run(command, input=prompt, capture_output=True, text=True,
                                 timeout=args.timeout, cwd=empty, env=env).stdout
        except subprocess.TimeoutExpired:
            raw = ""
    got = {"id": case["id"], "latency_ms": round((time.monotonic() - began) * 1000), "raw": raw}
    try:
        wanted = json.loads(raw[raw.index("{"):raw.rindex("}") + 1])["actions"]
        tap = {row["do"]: row["tap"] for row in CAN}
        got["wanted"] = [{"do": one["do"], "params": json.loads(one["params_json"]), "chip": one["chip"],
                          "waits": one["ask_first"] or tap.get(one["do"], True)} for one in wanted]
        got["action"] = "act" if wanted else "silent"
    except (ValueError, KeyError, TypeError):
        got.update(action="error", wanted=[])
    return got


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--model", required=True, help="the model of the Host's Deep Janitor Default")
    parser.add_argument("--effort", default="", help="its effort, where one is set")
    parser.add_argument("--instructions", type=Path, default=LIVE / "prompt.txt",
                        help="the prompt to run, to compare another version of it")
    parser.add_argument("--out", type=Path, required=True, help="predictions JSONL to write")
    parser.add_argument("--only", nargs="*", help="case ids")
    parser.add_argument("--parallel", type=int, default=8)
    parser.add_argument("--timeout", type=int, default=45, help="seconds, as long as the Host waits")
    args = parser.parse_args()
    lines = (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()
    cases = [case for case in map(json.loads, filter(None, lines)) if not args.only or case["id"] in args.only]
    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool, args.out.open("w", encoding="utf-8") as out:
        for got in pool.map(lambda case: ask(case, args), cases):
            print(got["id"], got["action"], *(one["do"] for one in got["wanted"]),
                  f"{got['latency_ms'] / 1000:.1f}s", file=sys.stderr, flush=True)
            out.write(json.dumps(got, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
