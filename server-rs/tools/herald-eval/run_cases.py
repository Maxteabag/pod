#!/usr/bin/env python3
"""Runs the herald's prompt on `cases.jsonl`: what a person says while an agent waits to speak.

The prompt and the schema are read from the Host's source and put together as the Host does for Claude Code
(`Backend::reads`); `--agy` asks Antigravity with the same words. The people and the chats are made up. A case may name other answers that are right too
(`also_right`). A message that would be lost (`deliver` false where it must be true) is counted by itself:
there must be none. `--rule` runs the word lists the Host had until 26 Dec 2026 in place of a model.

    python3 server-rs/tools/herald-eval/run_cases.py --model MODEL [--effort low] [--runs 2] [--out FILE]
    python3 server-rs/tools/herald-eval/run_cases.py --rule
"""

import argparse
import concurrent.futures
import json
import re
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
VOICE = HERE.parents[1] / "crates/clarp-host/src/voice"
SYSTEM = "You are a fast read-only assistant. Follow the user instructions and return only the requested JSON object."

YES = r"yes|yeah|yep|yup|sure|ok|okay|go\s*ahead|go\s*on|go\s*for\s*it|shoot|tell\s*me|talk(?:\s*to\s*me)?|what(?:'s| is)\s*up|what(?:'s| is)\s*it|let(?:'s| us)\s*hear\s*(?:it|you)?|hit\s*me|i'?m\s*listening"
NO = r"not\s*now|later|in\s*a\s*(?:minute|sec(?:ond)?|moment|bit)|hold\s*on|wait|hush|shh+|be\s*quiet|quiet|stop\s*talking"
CALLED = r"what(?:'s| is)?\s*(?:up|it|going\s*on)|go|talk|shoot|tell\s*me"


def by_rule(given: dict) -> dict:
    """The word lists: a yes or a no within three words of a name, in a short utterance, used the words up."""
    text = given["utterance"].lower()
    plain = " ".join(re.sub(r'[.,;:!?"]+', " ", text).split())
    names = {agent["name"].lower(): agent["session"] for agent in given["waiting"]}
    rest = re.sub(rf"(?:^|\s)(?:{YES}|{NO}|{CALLED})(?=\s|$)", " ", plain)
    for name in names:
        rest = re.sub(rf"\b{re.escape(name)}\b", " ", rest)
    play, dismiss, words = [], [], plain.split()
    if len(rest.split()) <= 2:
        for name, session in names.items():
            if name not in words:
                if len(names) == 1 and re.search(rf"(?:^|\s)(?:{NO})(?:\s|$)", plain):
                    dismiss.append(session)
                continue
            at = words.index(name)
            around = " ".join(words[max(0, at - 3):at + 4])
            after = " ".join(words[at + 1:at + 5])
            if re.search(rf"(?:^|\s)(?:{YES})(?:\s|$)", around):
                play.append(session)
            elif re.search(rf"(?:^|\s)(?:{NO})(?:\s|$)", around):
                dismiss.append(session)
            elif re.match(CALLED, after) or re.search(rf"\b{re.escape(name)}\b\s*\?", text):
                play.append(session)
    return {"play": play, "dismiss": dismiss, "deliver": not (play or dismiss)}


def answer_in(text: str) -> dict | None:
    found = re.search(r"\{.*\}", text, re.S)
    try:
        return json.loads(found[0]) if found else None
    except json.JSONDecodeError:
        return None


def asked_of(command: list, **how) -> str:
    """What the tool printed. A tool that fails or hangs gave no answer: the Host delivers the message then,
    and the other cases go on."""
    try:
        ran = subprocess.run(command, capture_output=True, text=True, timeout=120, **how)
    except subprocess.TimeoutExpired:
        print(f"{command[0]}: no answer within 120 s", file=sys.stderr)
        return ""
    if ran.returncode != 0:
        print(f"{command[0]}: exit {ran.returncode}: {(ran.stderr or ran.stdout).strip()[:300]}", file=sys.stderr)
        return ""
    return ran.stdout


def by_model(given: dict, args: argparse.Namespace) -> dict | None:
    prompt = (VOICE / "herald-answer-prompt.txt").read_text(encoding="utf-8")
    source = (VOICE / "herald_answer.rs").read_text(encoding="utf-8")
    schema = re.search(r'const SCHEMA: &str = r#"(.*?)"#;', source, re.S)[1]
    asked = (f"{prompt}\nINPUT:\n{json.dumps(given, ensure_ascii=False, indent=2)}\n"
             f"Return only the assistant answer as one JSON object matching this exact schema: {schema}")
    if args.agy:
        command = ["agy", "-p", f"{SYSTEM}\n\n{asked}", "--model", args.model, "--output-format", "json", "--no-server"]
        with tempfile.TemporaryDirectory(dir="/var/tmp") as empty:
            said = asked_of(command, stdin=subprocess.DEVNULL, cwd=empty)
        try:
            return answer_in(json.loads(said).get("response", ""))
        except json.JSONDecodeError:
            return None
    command = ["claude", "-p", "--no-session-persistence", "--strict-mcp-config", "--tools", "",
               "--disable-slash-commands", "--setting-sources", "", "--system-prompt", SYSTEM, "--model", args.model]
    if args.effort:
        command += ["--effort", args.effort]
    with tempfile.TemporaryDirectory() as empty:
        said = asked_of(command, input=asked, cwd=empty)
    return answer_in(said)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--model")
    parser.add_argument("--effort", default="")
    parser.add_argument("--agy", action="store_true", help="ask Antigravity in place of Claude Code")
    parser.add_argument("--rule", action="store_true")
    parser.add_argument("--runs", type=int, default=2)
    parser.add_argument("--at-once", type=int, default=4)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if not args.rule and not args.model:
        parser.error("name a --model (the Host's Fast tier), or --rule")
    cases = [json.loads(line) for line in (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()]

    def ask(case: dict) -> dict:
        began = time.monotonic()
        answer = by_rule(case["input"]) if args.rule else by_model(case["input"], args)
        seconds = round(time.monotonic() - began, 1)
        right = [case["expected"], *case.get("also_right", [])]
        said = answer and {key: answer.get(key) for key in ("play", "dismiss", "deliver")}
        # The Host delivers what it got no answer for.
        lost = bool(answer) and not answer.get("deliver") and all(one["deliver"] for one in right)
        return {"id": case["id"], "ok": said in right, "lost": lost, "seconds": seconds, "answer": answer}

    jobs = cases * (1 if args.rule else args.runs)
    with concurrent.futures.ThreadPoolExecutor(args.at_once) as pool:
        rows = list(pool.map(ask, jobs))
    for row in rows:
        if not row["ok"]:
            print(f"{'LOST' if row['lost'] else 'MISS'} {row['id']}: {json.dumps(row['answer'], ensure_ascii=False)}")
    if args.out:
        args.out.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows), encoding="utf-8")
    times = sorted(row["seconds"] for row in rows)
    print(f"right: {sum(row['ok'] for row in rows)}/{len(rows)}, messages lost: {sum(row['lost'] for row in rows)}, "
          f"seconds: half within {statistics.median(times)}, nine in ten within {times[int(len(times) * 0.9)]}")
    if all(row["answer"] is None for row in rows):
        print("no case was answered: nothing was measured", file=sys.stderr)
        return 2
    return 1 if any(row["lost"] for row in rows) else 0


if __name__ == "__main__":
    sys.exit(main())
