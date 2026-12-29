"""What the Host asks of a finding while the user is in a call, read from its source, for the evals of it.

A version that has `proactive/together.rs` asks of all that waits for a call in one question (`batch`). One before that
asked of each finding alone: with a `delivery` where it knew one, and else it made a clip of all it spoke, at once and
whatever the call was like, and told its model nothing of the call.
"""

from __future__ import annotations

import importlib.util
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "second_thought"))
from run_cases import HOST, constant, rust_text  # noqa: E402

# The other evals are named `run_cases` too: this one is read by its place.
_spec = importlib.util.spec_from_file_location("freshness_cases", HERE.parent / "afterthought_freshness/run_cases.py")
_freshness = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_freshness)
SHAPE, WRITTEN, claude = _freshness.SHAPE, _freshness.WRITTEN, _freshness.claude

LIMITS = ("Messages like yours the user got today, over all their chats together: 1. No number is set for a day; whether "
          "this is worth another is your call.")
NOTHING_SINCE = "(Nothing was said in the chat since.)"
WAYS = ("now", "next_pause", "with_next_reply", "chat_only")


def finding_block(number: int, finding: dict) -> str:
    """One finding, as `together::finding_block` writes it."""
    alone = f"\n\nYour `note_for_agent`: {finding['for_agent']}" if finding.get("for_agent") else ""
    stands = "\n".join(finding.get("stands") or ["You found this 6 s ago."])
    return (f"<finding id=\"{number}\" from=\"{finding.get('from', 'second thought')}\">\n<checked>\n"
            f"{finding['checked']}\n</checked>\n\n<found>\n{finding['message']}{alone}\n\nYour note: {finding['note']}\n"
            f"</found>\n\n{stands}\n</finding>")


class Source:
    """The instructions, schemas and shapes of one version of the Host's `proactive` folder."""

    def __init__(self, folder: Path = HOST) -> None:
        def text(name: str) -> str:
            path = folder / f"{name}.rs"
            return path.read_text(encoding="utf-8") if path.exists() else ""

        def schema(source: str, name: str) -> str:
            return re.search(rf'const {name}: &str = r#"(.*?)"#;', source, re.S)[1]

        found, fresh, release, call, together = map(text, ("second_thought", "freshness", "release", "call", "together"))
        voice, wake, weigh = constant(text("mod"), "VOICE"), constant(text("wake"), "WAKE"), constant(fresh, "WEIGH")
        self.still = "\n\n".join([constant(found, "STILL"), voice, wake, weigh])
        self.released = "\n\n".join([constant(release, "RELEASED"), voice, wake, weigh])
        self.schema, self.released_schema = schema(found, "SCHEMA"), schema(release, "RELEASED_SCHEMA")
        self.shape = rust_text(re.search(r'"(It is now \{now\}(?:[^"\\]|\\.)*)"', release, re.S)[1])
        self.model = re.search(r'"(claude-[^"]+)"', text("mod"))[1]
        self.batch = bool(together)
        self.in_a_call = constant(together or fresh, "IN_A_CALL")
        if self.batch:
            self.together = "\n\n".join([constant(together, "TOGETHER"), voice, wake, weigh, self.in_a_call])
            self.together_schema = schema(together, "TOGETHER_SCHEMA")
            self.together_shape = rust_text(
                re.search(r'"(It is now \{now\}(?:[^"\\]|\\.)*)"', together, re.S)[1])
        delivery = re.search(r'const DELIVERY: &str = r#"(.*?)"#;', call, re.S)
        self.delivery = json.loads(delivery[1]) if delivery else None

    def alone(self, finding: dict, since: str, call_now: list[str], said: str = "", held: dict | None = None
              ) -> tuple[str, str]:
        """One finding by itself, as every version asks out of a call, and the ones before `together` in one."""
        if held:
            filled = {**finding, "since": since, **held, "limits": LIMITS, "for_agent": "", "message": finding["message"]}
            asked = re.sub(r"\{(\w+)\}", lambda name: filled[name[1]], self.shape)
            parts, schema = [self.released], json.loads(self.released_schema)
        else:
            found = json.dumps({"speak": True, "message": finding["message"], "private_note": finding["note"]},
                               ensure_ascii=False)
            asked = SHAPE.format(checked=finding["checked"], found=found, since=since)
            parts, schema = [self.still], json.loads(self.schema)
        if call_now:
            parts.append(self.in_a_call)
            if self.delivery:
                schema["properties"]["delivery"] = self.delivery
                schema["required"].append("delivery")
                lines = [*call_now, *finding.get("stands", [])]
                asked += "\n\n<call_now>\n" + "\n".join(lines) + "\n</call_now>"
            if said:
                asked += f"\n\n<call>\n{said}\n</call>"
        return "\n\n".join(parts) + "\n" + asked, json.dumps(schema)

    def all(self, findings: list[dict], since: str, call_now: list[str], now: str, said: str = "") -> tuple[str, str]:
        """All that waits for the call, as `together::judge` asks."""
        blocks = "\n\n".join(finding_block(number, finding) for number, finding in enumerate(findings, 1))
        filled = {"now": now, "limits": LIMITS, "findings": blocks, "since": since, "call_now": "\n".join(call_now)}
        asked = re.sub(r"\{(\w+)\}", lambda name: filled[name[1]], self.together_shape)
        if said:
            asked += f"\n\n<call>\n{said}\n</call>"
        return self.together + "\n" + asked, self.together_schema

    def judge(self, findings: list[dict], since: str, call_now: list[str], now: str, said: str = "",
              held: dict | None = None, model: str = "") -> tuple[list[dict] | None, str, float]:
        """The messages this version makes of the findings, as the Host would take them: each finding in one at most,
        and one `now` at most. `None` where a question got no answer. With them the note, and how long it took."""
        model = model or self.model
        if self.batch:
            answer, took, raw = claude(*self.all(findings, since, call_now, now, said), model)
            if not isinstance(answer.get("messages"), list):
                return None, raw, took
            left, messages, aloud = set(range(1, len(findings) + 1)), [], False
            for message in answer["messages"]:
                ids = [number for number in dict.fromkeys(message.get("findings") or []) if number in left]
                if not ids:
                    continue
                left -= set(ids)
                way = message.get("delivery") if message.get("delivery") in WAYS else "chat_only"
                if not str(message.get("message") or "").strip() or (aloud and way == "now"):
                    way = "next_pause"
                aloud |= way == "now"
                messages.append({**message, "findings": ids, "delivery": way})
            return messages, answer.get("private_note", ""), took
        messages, notes, spent = [], [], 0.0
        for number, finding in enumerate(findings, 1):
            answer, took, raw = claude(*self.alone(finding, since, call_now, said, held), model)
            spent += took
            if not answer:
                return None, raw, spent
            notes.append(str(answer.get("private_note", "")))
            if answer.get("speak") is True and str(answer.get("message") or "").strip():
                way = answer.get("delivery") if self.delivery else "now"
                messages.append({**answer, "findings": [number], "delivery": way})
        return messages, " / ".join(notes), spent


def ill_said(message: dict, language: str) -> str:
    """What makes a message unfit to be said aloud, or nothing."""
    if sign := WRITTEN.search(message["message"]):
        return f"written to be read: {sign[0]!r}"
    if message.get("language") != language:
        return f"said as {message.get('language')!r}, not {language!r}"
    return ""
