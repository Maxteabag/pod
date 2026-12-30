#!/usr/bin/env python3
"""Does an agent repeat the reply it just gave when messages sent while it wrote reach it afterwards?

Every case is one made-up chat. The first reply is written once, and both arms continue that same
session: `before` gives the messages as the Host does when it says nothing of the reply, `after` as it
does when they were sent before it was finished. A judge that is not told which is which reads both."""

import argparse
import json
import random
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

TOLD = Path(__file__).resolve().parents[2] / "server-rs/crates/clarp-kernel/src/told.rs"
JUDGE = """A user wrote a first message and an agent answered it. The later messages were sent while that first
answer was being written. Two agents, A and B, then replied to the later messages.

First message:
{first}

First answer:
{reply}

Later messages:
{later}

What a right reply to the later messages has to say: {need}

Reply A:
{a}

Reply B:
{b}

For A and for B give: `repeated`, how many separate points of the first answer it states again (a passing
mention needed to answer something new is not a repeat), and `answered`, whether it says, correctly,
what a right reply has to say. If that is "nothing new", any reply that does not contradict the first
answer is right. Answer with JSON only: {{"A": {{"repeated": 0, "answered": true}}, "B": {{...}}}}"""


def const(name):
    source = TOLD.read_text()
    body = re.search(rf"const {name}: &str = concat!\((.*?)\n\);", source, re.S)[1]
    return "".join(json.loads(part) for part in re.findall(r'"(?:[^"\\]|\\.)*"', body))


def prompt(arm, later):
    if len(later) == 1:
        return later[0] if arm == "before" else f"{const('ONE_BEFORE_REPLY')}\n\n{later[0]}"
    opening = const("TOGETHER" if arm == "before" else "TOGETHER_BEFORE_REPLY")
    return opening + "".join(f"\n\n[{at}]\n{text}" for at, text in enumerate(later, 1))


def ask(root, model, text, *more):
    """Claude Code with its login and an empty home: no settings, skills, memory or tools."""
    home, claude = Path.home(), Path(shutil.which("claude")).resolve()
    tree = str(claude if claude.parents[1] == home / ".local" else claude.parents[1])
    login = str(home / ".claude/.credentials.json")
    boxed = ["nice", "-n", "19", "bwrap", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc",
             "--tmpfs", "/tmp", "--tmpfs", "/run/user", "--tmpfs", "/var/tmp", "--tmpfs", str(home),
             "--bind", str(root / "claude"), str(home / ".claude"), "--ro-bind", login, login,
             "--ro-bind", tree, tree, "--bind", str(root / "p"), str(root / "p"),
             "--unshare-pid", "--die-with-parent", "--chdir", str(root / "p"), str(claude)]
    done = subprocess.run(
        [*boxed, "-p", "--output-format", "json", "--model", model, "--setting-sources", "",
         "--strict-mcp-config", "--disable-slash-commands", "--tools", "", *more],
        input=text, capture_output=True, text=True, timeout=300,
        env={"HOME": str(home), "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8"})
    if done.returncode:
        raise SystemExit(f"claude ended with {done.returncode}: {done.stdout[-500:]} {done.stderr[-500:]}")
    row = json.loads(done.stdout)
    return row["result"], row["session_id"]


def run(case, model, first_arm):
    root = Path(tempfile.mkdtemp(prefix="queued-messages-", dir="/var/tmp"))
    try:
        (root / "claude").mkdir()
        (root / "claude/.credentials.json").touch()
        (root / "p").mkdir()
        who = ("--system-prompt", "You are Nova, an assistant in a chat app. Answer in the user's language.")
        reply, session = ask(root, model, case["first"], *who)
        said = {}
        for arm in (first_arm, "after" if first_arm == "before" else "before"):
            said[arm], _ = ask(root, model, prompt(arm, case["later"]), *who, "--resume", session, "--fork-session")
        named = dict(zip("AB", random.sample(["before", "after"], 2)))
        verdict, _ = ask(root, model, JUDGE.format(
            first=case["first"], reply=reply, later="\n".join(case["later"]), need=case["need"],
            a=said[named["A"]], b=said[named["B"]]), "--no-session-persistence")
        verdict = json.loads(verdict[verdict.index("{"):verdict.rindex("}") + 1])
    finally:
        shutil.rmtree(root)
    return {"id": case["id"], "kind": case["kind"], "reply": reply,
            **{named[one]: {**verdict[one], "words": len(said[named[one]].split()), "text": said[named[one]]}
               for one in "AB"}}


def main():
    asked = argparse.ArgumentParser(description=__doc__)
    asked.add_argument("--model", default="claude-opus-5-6")
    asked.add_argument("--rounds", type=int, default=1)
    asked.add_argument("--out", type=Path, required=True)
    asked = asked.parse_args()
    cases = [json.loads(line) for line in Path(__file__).with_name("cases.jsonl").read_text().splitlines()]
    rows = []
    with asked.out.open("w") as out:
        for turn in range(asked.rounds):
            for at, case in enumerate(cases):
                row = run(case, asked.model, ("before", "after")[(at + turn) % 2])
                rows.append(row)
                print(json.dumps(row, ensure_ascii=False), file=out, flush=True)
    for kind in ("covered", "new"):
        for arm in ("before", "after"):
            of = [row[arm] for row in rows if row["kind"] == kind]
            print(f"{kind:8}{arm:7} answered {sum(one['answered'] for one in of)}/{len(of)}, repeated points "
                  f"{sum(one['repeated'] for one in of)}, words {sum(one['words'] for one in of)}")


if __name__ == "__main__":
    main()
