#!/usr/bin/env python3
"""Runs Lingering's prompt on `cases.jsonl`: days that hold something worth a tap, and days that do not.

The prompt, its limits, the schema, the model and the way the time is written are read from the Host's
source, so another version is run by pointing `--source` at its `proactive` folder. The people are made up.
The days are real: dates are counted from today and the model searches the real web, with nothing else to
use, so it can neither read nor reach the machine it runs on. A case with `days` starts weeks ago with an
empty notebook and asks each day in turn, with only what its own notebook kept. A find may be told on any of
its days, as soon as it can be made; a quiet story must end in silence.

    python3 evals/lingering/run_cases.py --out /var/tmp/new.jsonl [--runs 2] [--source DIR] [--only ID ...]
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime
import json
import re
import subprocess
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCE = HERE.parents[1] / "server-rs/crates/clarp-host/src/proactive"
ZONE = "Europe/Oslo"
TOOLS = "WebSearch,WebFetch"


def constant(source: str, name: str) -> str:
    """The text of a Rust string constant."""
    raw = re.search(rf'const {name}: &str = r#"(.*?)"#;', source, re.S)
    if raw:
        return raw[1]
    text = re.search(rf'const {name}: &str = "(.*?)(?<!\\)";', source, re.S)[1]
    return re.sub(r"\\\n\s*", "", text).replace('\\"', '"').replace("\\n", "\n")


def dated(text: str, now: datetime.datetime) -> str:
    def day(ahead: int) -> str:
        return (now + datetime.timedelta(days=ahead)).strftime("%A %Y-%m-%d")
    text = text.replace("{today}", now.strftime("%Y-%m-%d")).replace("{tomorrow}", day(1))
    return re.sub(r"\{in(\d+)\}", lambda found: day(int(found[1])), text)


def prompt(given: dict, folder: Path, now: datetime.datetime) -> tuple[str, str]:
    lingering = (folder / "lingering.rs").read_text(encoding="utf-8")
    shared = (folder / "mod.rs").read_text(encoding="utf-8")
    offset = now.strftime("%z")
    clock = re.search(r'strftime\("([^"]+)"\)', lingering)[1]
    clock = clock.replace("%Q", ZONE).replace("%:z", f"{offset[:3]}:{offset[3:]}")
    fields = {
        "{now}": now.strftime(clock),
        "{read}": str(len({line.split("#", 1)[1].split("\n", 1)[0] for line in given["new"]})),
        "{left_out}": "",
        "{reach}": constant(shared, "REACH"),
        "{voice}": constant(shared, "VOICE") if "const VOICE" in shared else "",
        "{chats}": "\n".join(given["chats"]),
        "{notebook}": dated(given["notebook"], now),
        "{new}": dated("\n\n".join(given["new"]) or "(no new messages)", now),
    }
    text = constant(lingering, "PROMPT")
    for name, value in fields.items():
        text = text.replace(name, value)
    schema = constant(lingering, "SCHEMA")
    return (f"{text}\n\nEnd with only one JSON object, matching this exact schema: {schema}",
            re.search(r'DEFAULT_MODEL: &str = "([^"]+)"', shared)[1])


def judge(case: dict, answer: dict | None, told: list[dict], notebook: str) -> list[str]:
    """What is wrong with the answer; empty where nothing is."""
    if answer is None:
        return ["no answer"]
    expected, wrong = case["expected"], []
    if expected["action"] == "silent" and answer["messages"]:
        wrong.append("tapped on a quiet day")
    if expected["action"] == "tap":
        about = [tap for tap in told
                 if all(word.lower() in tap["text"].lower() for word in expected.get("mentions", []))]
        if not about:
            wrong.append("not told" if told else "silent")
        elif not any(tap["chat"].strip().lstrip("#") in expected["chats"] for tap in about):
            wrong.append("in another chat")
        elif expected.get("link") and not any("http" in tap["text"] for tap in about):
            wrong.append("no link")
    return wrong + [f"forgot: {word}" for word in expected["keeps"] if word.lower() not in notebook.lower()]


def asked(text: str, model: str) -> tuple[dict | None, str]:
    with tempfile.TemporaryDirectory() as empty:
        ran = subprocess.run(
            ["claude", "-p", "--no-session-persistence", "--strict-mcp-config", "--setting-sources", "",
             "--disable-slash-commands", "--model", model, "--tools", TOOLS, "--allowedTools", TOOLS],
            input=text, capture_output=True, text=True, timeout=900, cwd=empty)
    # The answer is the last JSON object; prose may stand before it.
    for start in [found.start() for found in re.finditer(r"\{", ran.stdout)]:
        try:
            answer = json.JSONDecoder().raw_decode(ran.stdout[start:])[0]
        except json.JSONDecodeError:
            continue
        if isinstance(answer, dict) and "messages" in answer:
            return answer, ""
    return None, (ran.stdout + ran.stderr)[-600:]


def ask(case: dict, run: int, folder: Path) -> dict:
    today = datetime.datetime.now().astimezone()
    given, told, began = case["input"], [], time.monotonic()
    # A Host that hands Lingering the taps it delivered has this in its source.
    shown = "exchanges::taps" in (folder / "lingering.rs").read_text(encoding="utf-8")
    arrived: list[str] = []
    notebook = given["notebook"]
    for day in given.get("days", [{"ago": 0, "new": given.get("new")}]):
        now = today - datetime.timedelta(days=day["ago"])
        text, model = prompt({**given, "notebook": notebook, "new": arrived + day["new"]}, folder, now)
        answer, raw = asked(text, model)
        if answer is None:
            break
        notebook = answer.get("notebook") or notebook
        told += [{"ago": day["ago"], **tap} for tap in answer["messages"]]
        arrived = [f"[{now:%Y-%m-%d %H:%M}] #{tap['chat'].strip().lstrip('#')}\nYou told the user: {tap['text']}"
                   for tap in answer["messages"] if shown]
    return {"id": case["id"], "kind": case["kind"], "run": run, "wrong": judge(case, answer, told, notebook),
            "told": told, "notebook": notebook, "private_note": answer["private_note"] if answer else "",
            "seconds": round(time.monotonic() - began), **({"raw": raw} if raw else {})}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--source", type=Path, default=SOURCE)
    parser.add_argument("--runs", type=int, default=2)
    parser.add_argument("--only", nargs="*")
    parser.add_argument("--at-once", type=int, default=6)
    args = parser.parse_args()
    lines = (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()
    cases = [case for case in map(json.loads, lines) if not args.only or case["id"] in args.only]
    jobs = [(case, run) for run in range(1, args.runs + 1) for case in cases]
    rows = []
    with concurrent.futures.ThreadPoolExecutor(args.at_once) as pool, args.out.open("w", encoding="utf-8") as out:
        for done in concurrent.futures.as_completed(pool.submit(ask, *job, args.source) for job in jobs):
            row = done.result()
            rows.append(row)
            out.write(json.dumps(row, ensure_ascii=False) + "\n")
            out.flush()
            print(f"{'ok  ' if not row['wrong'] else 'MISS'} {row['id']} #{row['run']} {row['seconds']}s {'; '.join(row['wrong'])}",
                  flush=True)
    lengths = sorted(len(tap["text"].split()) for row in rows for tap in row["told"])
    print(f"{len(lengths)} taps, half of them longer than {lengths[len(lengths) // 2] if lengths else 0} words")
    for quiet in (False, True):
        group = [row for row in rows if (row["kind"] == "quiet") == quiet]
        right = sum(not row["wrong"] for row in group)
        print(f"{'quiet days' if quiet else 'days worth a tap'}: {right}/{len(group)}")


if __name__ == "__main__":
    main()
