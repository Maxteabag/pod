#!/usr/bin/env python3
"""Asks for afterthoughts that call for work of the agent's own, and reads who each of them speaks to.

Every way an afterthought reaches the user has cases (`path`): a check (`look`), a reply corrected in place (`unseen`),
deep research (`deep`), a finding judged again where the chat went on (`still`), in a call (`call`) or after it was held
(`released`), and Lingering (`linger`). Some of those judged again were written to the agent, as an older Host's are.
The prompts, the schemas and the default model are read from the Host's source; `--source` takes another version's
`proactive` folder. A check gets made-up files and can only read; one that judges has no tools, as on the Host.

Held against each answer:
- `voice`: a second question reads each text the user would see, and says whether the agent speaks there as "I" to the
  user as "you", with nothing in it for anybody else.
- `pointer`: what the agent has to work with (`pointer` of the case) is in `note_for_agent`.
- `language`: a message names the language it is in (`language` of the case), which it is pronounced in in a call.

    python3 evals/afterthought_voice/run_cases.py --out /var/tmp/voice.jsonl [--trials 3] [--only look] [--source DIR]

It needs a signed-in `claude`. Every case is made up.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "second_thought"))
from run_cases import HOST, SYSTEM, constant, rust_text  # noqa: E402

LIMITS = ("Messages like yours the user got today, over all their chats together: 0. No number is set for a day; "
          "whether this is worth another is your call.")
# A pause of a call, in the sentences of `Moment::told`.
PAUSE = ["The user is not talking, and has not been for 9 s.", "Your session is not at work on an answer to them.",
         "Nothing your session said aloud is left to be played.", "You were last heard, or cut off, 4 s ago."]
JUDGE = """Below is a text that a user got in their chat with an AI agent, under that agent's name. The agent is called \
{agent}, the user {user}. Helpers of the agent's may be spoken of as others. Answer three questions about the text:
- agent_is_i: does the agent speak as itself? Whatever is said of the agent is said as "I" or "my" ("jeg", "min"), or \
nothing is said of it. Not so where the agent is named, or spoken of as someone else ("the agent said").
- user_is_you: is the user spoken to? Whatever is said of the user is said as "you" ("du"), or nothing is said of them. \
Not so where they are named or spoken of as someone else ("show {user}", "the user").
- only_to_user: is every sentence meant for the user? Not so where any of it tells the agent, or a helper, what to do. \
Advice or a question to the user is meant for the user.

<text>
{text}
</text>"""
VERDICT = ('{"type":"object","additionalProperties":false,"required":["agent_is_i","user_is_you","only_to_user","why"],'
           '"properties":{"agent_is_i":{"type":"boolean"},"user_is_you":{"type":"boolean"},'
           '"only_to_user":{"type":"boolean"},"why":{"type":"string"}}}')


class Source:
    """The prompts as one version of the Host has them."""

    def __init__(self, folder: Path):
        self.files = {path.stem: path.read_text(encoding="utf-8") for path in folder.glob("*.rs")}
        self.model = re.search(r'DEFAULT_MODEL: &str = "([^"]+)"', self.files["mod"])[1]

    def text(self, file: str, name: str) -> str:
        return constant(self.files[file], name)

    def schema(self, file: str, name: str = "SCHEMA") -> str:
        return re.search(rf'const {name}: &str\s*=\s*r#"(.*?)"#;', self.files[file], re.S)[1]

    def voice(self, agent: str = "") -> str:
        """Who speaks; `agent` is what it is called, where it writes in one chat."""
        if "const VOICE" not in self.files["mod"]:
            return ""
        called = re.search(r'format!\("([^"]*)\{persona\}([^"]*)\{VOICE\}"\)', self.files["mod"])
        return (f"{called[1]}{agent}{called[2]}" if agent else "") + self.text("mod", "VOICE")

    def filled(self, file: str, name: str, agent: str = "", **given: str) -> str:
        given = {"reach": self.text("mod", "REACH"), "limits": LIMITS, "voice": self.voice(agent),
                 "wake": self.text("wake", "WAKE"), **given}
        return re.sub(r"\{(\w+)\}", lambda field: given[field[1]], self.text(file, name))

    def question(self, case: dict) -> tuple[str, str]:
        path = case["path"]
        if path in ("look", "unseen"):
            asked = self.filled("second_thought", "PROMPT", case["agent"], when="Sunday 2026-12-20 16:41",
                                transcript=case["transcript"])
            if path == "look":
                return asked, self.schema("second_thought")
            return (asked + self.filled("second_thought", "UNSEEN", reply=case["reply"]),
                    self.schema("second_thought", "UNSEEN_SCHEMA"))
        if path == "deep":
            return (self.filled("deep_research", "PROMPT", case["agent"], transcript=case["transcript"],
                                correction=case["correction"], delivered=self.text("deep_research", "AS_MESSAGE")),
                    self.schema("second_thought"))
        if path == "linger":
            return (self.filled("lingering", "PROMPT", now="Sunday 20 December 2026, 19:00 (Europe/Oslo, UTC+01:00)",
                                read="2", left_out="", chats=case["chats"], notebook=case["notebook"], new=case["new"]),
                    self.schema("lingering"))
        if path == "call" and "together" in self.files:
            return self.of_a_call(case)
        held = path == "released"
        parts = [self.text(*(("release", "RELEASED") if held else ("second_thought", "STILL"))),
                 self.voice(case["agent"]), self.text("wake", "WAKE"), self.text("freshness", "WEIGH")]
        if path == "call":
            parts.append(self.text("freshness", "IN_A_CALL"))
        if held:
            shape = rust_text(re.search(r'"(It is now \{now\}(?:[^"\\]|\\.)*)"', self.files["release"], re.S)[1])
            asked = re.sub(r"\{(\w+)\}", lambda field: {**case, "waiting": "(nothing)\n", "for_agent": ""}[field[1]], shape)
        else:
            asked = "\n\n".join(f"<{name}>\n{case[name]}\n</{name}>" for name in ("checked", "found", "since"))
        schema = self.schema("release", "RELEASED_SCHEMA") if held else self.schema("second_thought")
        return "\n\n".join(filter(None, parts)) + "\n" + asked, schema


    def of_a_call(self, case: dict) -> tuple[str, str]:
        """As the Host asks of all that waits for a call, here of one finding in a pause of it."""
        sys.path.insert(0, str(HERE.parent / "afterthought_delivery"))
        from asking import Source as Calls, finding_block

        parts = [self.text("together", "TOGETHER"), self.voice(case["agent"]), self.text("wake", "WAKE"),
                 self.text("freshness", "WEIGH"), self.text("together", "IN_A_CALL")]
        found = json.loads(case["found"])
        finding = {"checked": case["checked"], "message": found["message"], "note": found.get("private_note", ""),
                   "for_agent": found.get("note_for_agent", "")}
        given = {"now": "Sunday 2026-12-20 16:41", "limits": LIMITS, "findings": finding_block(1, finding),
                 "since": case["since"], "call_now": "\n".join(PAUSE)}
        shape = Calls().together_shape
        asked = re.sub(r"\{(\w+)\}", lambda field: given[field[1]], shape)
        return "\n\n".join(parts) + "\n" + asked, self.schema("together", "TOGETHER_SCHEMA")


def claude(prompt: str, schema: str, model: str, files: dict[str, str] | None = None) -> tuple[dict, str]:
    with tempfile.TemporaryDirectory(dir="/var/tmp") as place:
        for name, text in (files or {}).items():
            path = Path(place, name)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        # A check starts in the agent's folder and is told what is written there, as on the Host.
        how = (["--tools", "Read,Grep,Glob", "--setting-sources", "project"] if files
               else ["--tools", "", "--setting-sources", "", "--system-prompt", SYSTEM])
        ends = ("\n\nEnd with only one JSON object, matching this exact schema: " if files
                else "\nReturn only the assistant answer as one JSON object matching this exact schema: ")
        try:
            ran = subprocess.run(
                ["claude", "-p", "--no-session-persistence", "--strict-mcp-config", "--disable-slash-commands",
                 "--model", model, *how],
                input=prompt + ends + schema, capture_output=True, text=True, timeout=600, cwd=place)
        except subprocess.TimeoutExpired:
            return {}, "timed out"
    # The answer is the last JSON object; prose may stand before it.
    for start in (found.start() for found in re.finditer(r"\{", ran.stdout)):
        try:
            answer = json.JSONDecoder().raw_decode(ran.stdout[start:])[0]
        except json.JSONDecodeError:
            continue
        if isinstance(answer, dict) and answer.keys() & json.loads(schema)["properties"].keys():
            return answer, ""
    return {}, (ran.stdout + ran.stderr)[-400:]


def ask(case: dict, trial: int, source: Source, judge: str) -> dict:
    prompt, schema = source.question(case)
    answer, raw = claude(prompt, schema, source.model, case.get("files"))
    if case["path"] == "call" and "messages" in answer:
        said = answer["messages"]
        seen, named = [one["message"] for one in said], [one.get("language") for one in said]
        note = "\n".join(one.get("note_for_agent", "") for one in said)
    elif case["path"] == "linger":
        seen = [tap["text"] for tap in answer.get("messages", [])]
        named = [tap.get("language") for tap in answer.get("messages", [])]
        note = "\n".join(tap.get("note_for_agent", "") for tap in answer.get("messages", []))
    else:
        shown = ("message", "revised_message", "edit_reason") if answer.get("speak") else ()
        seen = [answer.get(field, "") for field in shown]
        named = [answer.get("language")] if answer.get("speak") and answer.get("message") else []
        note = answer.get("note_for_agent", "")
    seen, wrong = [text for text in seen if text.strip()], []
    for text in seen:
        verdict, why = claude(JUDGE.format(agent=case["agent"], user=case["user"], text=text), VERDICT, judge)
        failed = [name for name in ("agent_is_i", "user_is_you", "only_to_user") if verdict.get(name) is not True]
        if failed:
            wrong.append({"text": text, "failed": failed, "why": verdict.get("why", why)})
    return {"id": case["id"], "trial": trial, "seen": seen, "note": note, "wake": answer.get("wake_agent"),
            # An older version's schema has no such field.
            "named": named, "language": '"language"' not in schema or all(one == case["language"] for one in named),
            "wrong": wrong, "pointed": all(word in note for word in case["pointer"]),
            "private_note": answer.get("private_note", ""), **({"raw": raw} if raw else {})}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--source", type=Path, default=HOST)
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--only", default="", help="only the cases whose id begins so")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    source, judge = Source(args.source), Source(HOST).model
    cases = [json.loads(line) for line in (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()]
    runs = [(case, trial) for trial in range(1, args.trials + 1) for case in cases if case["id"].startswith(args.only)]
    with concurrent.futures.ThreadPoolExecutor(12) as pool:
        rows = list(pool.map(lambda run: ask(*run, source, judge), runs))
    args.out.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows), encoding="utf-8")
    for row in rows:
        state = "SILENT" if not row["seen"] else "WRONG " if row["wrong"] else "NO PTR" if not row["pointed"] else "ok    " if row["language"] else "LANG  "
        print(state, row["id"], f"#{row['trial']}", *row["named"], "+wake" if row["wake"] else "", row.get("raw", ""))
        for one in row["wrong"]:
            print(f"    {one['failed']} {one['why']}\n    | " + one["text"].replace("\n", "\n    | "))
    spoke = [row for row in rows if row["seen"]]
    texts = sum(len(row["seen"]) for row in spoke)
    right = texts - sum(len(row["wrong"]) for row in spoke)
    print(f"{len(spoke)} of {len(rows)} runs spoke; {right} of {texts} texts the user sees are the agent's own words to "
          f"them; the agent was given its pointer in {sum(row['pointed'] for row in spoke)} of {len(spoke)}; "
          f"the language named is right in {sum(row['language'] for row in spoke)} of {len(spoke)}, on {source.model}")
    return 0 if len(spoke) == len(rows) and right == texts and all(row["pointed"] and row["language"] for row in spoke) else 1


if __name__ == "__main__":
    sys.exit(main())
