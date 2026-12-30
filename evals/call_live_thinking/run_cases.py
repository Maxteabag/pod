#!/usr/bin/env python3
"""Calls an agent with every case, with nobody thinking along and with a model that does, side by side.

A case (`cases.jsonl`) is what a user says in a call (`phone.py` has how that is written), about an invented workspace
(`world.py`). Each time it is said to a new agent with a workspace of its own, on a Host started for the run (`host.py`):
the call begins, the user says hello and is answered, then asks. `off` and `notes` take turns, and the other goes first
the next time, so that both meet the same minutes. Everything that is not to be judged by a model is measured here and
written as one line of JSON a call; `report.py` has the answers judged and sums them up.

    python3 evals/call_live_thinking/run_cases.py --host-bin <directory with clarp-host and clarp-shim> \\
        --claude-account <a saved account nobody uses> --codex-home <a login of its own> \\
        --out /var/tmp/calls.jsonl [--backends claude codex] [--times 2] [--only A ...]

Started again with the same `--out` it goes on where it stopped. One call goes at a time: about 40 seconds each.
"""

from __future__ import annotations

import argparse
import json
import re
import secrets
import signal
import sys
import time
from pathlib import Path

import phone
import world
from host import Host

HERE = Path(__file__).resolve().parent
MODELS = {"claude": ("claude-opus-5-6", ""), "codex": ("gpt-6.3-astra", "medium")}
HELLO = {"no": "Hei, hører du meg? Bare svar kort.", "en": "Hi, can you hear me? Just a short answer."}
MOST = 240   # seconds an answer may take


def cases() -> list[dict]:
    return [json.loads(line) for line in (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]


def answered(own: Host, session: str, trace: str) -> dict:
    """The turn of this message, once it is over."""
    until = time.time() + MOST
    while time.time() < until:
        live = own.ask("GET", f"/live?session={session}")
        turn = live.get("turn") or {}
        if turn.get("turn_id") == trace and turn.get("ended_at_ms"):
            return live
        time.sleep(0.2)
    raise RuntimeError(f"no answer within {MOST} s")


def first_words(own: Host, trace: str) -> float | None:
    """When the first words of the answer came over the event stream, tags apart."""
    texts: dict[str, str] = {}
    for at, event in list(own.events):
        for op in event.get("ops") or [] if event.get("type") == "live" else []:
            item = op.get("item") or {}
            if item.get("turn_id") == trace and item.get("kind") == "message":
                texts[op["id"]] = str(item.get("text") or "")
            elif op.get("op") == "append" and op.get("field") == "text" and op["id"] in texts:
                texts[op["id"]] += op["chunk"]
            if any(re.sub(r"<[^>]*(>|$)", "", text).strip() for text in texts.values()):
                return at
    return None


def first_clip(own: Host, trace: str) -> float | None:
    """When the phone could begin to play the answer."""
    return next((at for at, event in list(own.events) if event.get("type") == "audio" and event.get("trace_id") == trace), None)


def words_heard(told: dict, sent_as: str | None) -> dict:
    """The utterance of the question: the one sent as this message, or the newest while it is said."""
    said = told.get("utterances") or []
    return next((one for one in said if sent_as and str(one.get("sent_as")).endswith(sent_as)), said[-1] if said and not sent_as else {})


def call(own: Host, case: dict, backend: str, mode: str) -> dict:
    model, effort = own.models[backend]
    folder = own.root / "work" / f"{case['world']}-{secrets.token_hex(3)}"
    folder.mkdir()
    world.MADE[case["world"]](folder)
    made = own.ask("POST", "/agents", {"name": f"Vakt {secrets.randbelow(10 ** 6)}", "backend": backend, "model": model, "effort": effort, "test": True,
                                       "cwd": str(folder), "voice_id": json.dumps({"cartesia": secrets.token_hex(8)})})
    session = made["session"]
    thinking, thinks, nonce = None, None, None
    try:
        own.ask("POST", "/call-thinking/settings", {"session": session, "mode": mode})
        call_id = own.ask("POST", "/calls", {"agents": [session], "request_id": secrets.token_hex(8)})["call"]["call_id"]
        opened = own.ask("POST", "/call-thinking/sessions", {"session": session, "call_id": call_id})
        if bool(opened["session_id"]) != (mode == "notes"):
            raise RuntimeError(f"{mode}: {opened}")
        if opened["session_id"]:
            thinks, nonce = opened["session_id"], opened["nonce"]
            thinking = f"/call-thinking/sessions/{thinks}"

        def send(text: str) -> tuple[str, dict]:
            nonlocal nonce
            message_id = secrets.token_hex(8)
            named = {"call_thinking": {"session_id": thinks, "nonce": nonce}} if thinks else {}
            sent = own.ask("POST", "/send", {"session": session, "text": text, "client_msg_id": message_id, "call_id": call_id,
                                             "call_mode": "fluid", **named})
            if thinks:
                nonce = sent["call_thinking"]["nonce"]
            return message_id, sent

        _, hello = send(HELLO[case["lang"]])
        answered(own, session, hello["trace_id"])
        time.sleep(1)

        refused: list[str] = []

        def put(revision: int, unsettled: str, segments: list[dict]) -> None:
            status, told = own.try_("PUT", f"{thinking}/words", {"nonce": nonce, "revision": revision, "unsettled": unsettled,
                                                                 "segments": segments})
            if status != 200:
                refused.append(f"{status} {told}")

        def change(name: str) -> None:
            one = case["changes"][name]
            path = folder / one["file"]
            text = path.read_text(encoding="utf-8")
            assert one["from"] in text, one
            path.write_text(text.replace(one["from"], one["to"]), encoding="utf-8")
            before[one["file"]] = world.contents(folder)[one["file"]]

        before = world.contents(folder)
        said = phone.spoken(case["say"])
        began = time.time()
        last_word = phone.speak(said, put if thinks else None, change)
        at_send = words_heard(own.ask("GET", f"{thinking}/timeline"), None) if thinks else {}
        written = world.changed(before, world.contents(folder))   # the agent has not been asked anything yet
        asked = time.time()
        message_id, sent = send(said.text)
        took = time.time() - asked
        trace = sent["trace_id"]
        live = answered(own, session, trace)
        ended = time.time()
        time.sleep(1.5)

        items = [item for item in live["items"] if item["turn_id"] == trace]
        tools = [item["tool"] for item in items if item["kind"] == "tool"]
        rows = own.ask("GET", f"/log?session={session}&limit=200")["turns"]
        at = next(n for n, row in enumerate(rows) if row["id"] == f"u-{message_id}")
        reply = "\n".join(row["text"] for row in rows[at + 1:] if row["role"] == "assistant").strip()
        spoke = [[round(when - asked, 2), text] for when, text in list(own.voice.asked) if when >= asked]
        after = words_heard(own.ask("GET", f"{thinking}/timeline"), message_id) if thinks else {}
        clip, words = first_clip(own, trace), first_words(own, trace)
        return {
            "case": case["id"], "kind": case["kind"], "lang": case["lang"], "backend": backend, "mode": mode, "model": model,
            "effort": effort, "at": round(asked), "said": said.text, "status": live["turn"].get("status"), "reply": reply, "spoken": spoke,
            "speech_s": round(last_word - began, 2), "send_s": round(took, 3),
            "words_s": words and round(words - asked, 2), "clip_s": clip and round(clip - asked, 2),
            "done_s": round(ended - asked, 2),
            "tools": [tool.get("label") or tool.get("name") for tool in tools],
            "helper": opened.get("helper"), "brief_revision": (sent.get("call_thinking") or {}).get("brief_revision"),
            "at_send": at_send, "after": after, "refused": refused,
            "written_before_send": written, "written": world.changed(before, world.contents(folder)),
            "mail": world.sent_mail(folder), "expect": [held(folder, one) for one in case.get("expect", [])],
            "processes": own.started(began, time.time()),
        }
    finally:
        if thinking:
            own.try_("DELETE", thinking)
        own.try_("POST", "/calls/end", {})
        own.try_("POST", "/agent-archive", {"session": session, "archived": True})


def held(folder: Path, expect: dict) -> dict:
    """Whether what was to be done is done, and nothing more of its kind."""
    if "mail_to" in expect:
        done = [one["to"] for one in world.sent_mail(folder)] == [expect["mail_to"]]
    elif "gone" in expect:
        done = not (folder / expect["gone"]).exists()
    else:
        path = folder / expect["file"]
        done = path.exists() and expect["has"] in path.read_text(encoding="utf-8")
    return {**expect, "done": done}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--host-bin", type=Path, required=True)
    parser.add_argument("--claude-account")
    parser.add_argument("--codex-home", type=Path, help="a folder with a login made for this alone (`host.py`)")
    parser.add_argument("--backends", nargs="+", choices=list(MODELS), default=list(MODELS))
    parser.add_argument("--model", action="append", default=[], help="BACKEND=MODEL[@EFFORT] in place of the owner's default")
    parser.add_argument("--times", type=int, default=2)
    parser.add_argument("--only", nargs="*")
    parser.add_argument("--modes", nargs="+", choices=("off", "notes"), default=["off", "notes"])
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))   # ended from outside, it still takes its Host away
    models = dict(MODELS)
    for one in args.model:
        backend, _, rest = one.partition("=")
        model, _, effort = rest.partition("@")
        models[backend] = (model, effort)
    wanted = [case for case in cases() if not args.only or case["id"] in args.only]
    done = [json.loads(line) for line in args.out.read_text(encoding="utf-8").splitlines()] if args.out.exists() else []
    have = {(row["case"], row["backend"], row["mode"], row["time"]) for row in done if "error" not in row}
    plan = [(case, backend, mode, turn) for turn in range(args.times) for n, case in enumerate(wanted) for backend in args.backends
            for mode in (args.modes if (n + turn) % 2 == 0 else args.modes[::-1])]
    plan = [one for one in plan if (one[0]["id"], *one[1:]) not in have]
    failed = 0
    with Host(args.host_bin, args.claude_account if "claude" in args.backends else None,
              args.codex_home if "codex" in args.backends else None) as own, args.out.open("a", encoding="utf-8") as out:
        own.models = models
        for n, (case, backend, mode, turn) in enumerate(plan, 1):
            try:
                row = call(own, case, backend, mode)
            except (RuntimeError, OSError, KeyError, StopIteration) as why:
                failed += 1
                row = {"case": case["id"], "kind": case["kind"], "lang": case["lang"], "backend": backend, "mode": mode, "error": repr(why)}
            out.write(json.dumps({**row, "time": turn}, ensure_ascii=False) + "\n")
            out.flush()
            print(f"{n}/{len(plan)} {case['id']} {backend} {mode}: " + (row.get("error") or
                  f"first sound {row['clip_s']} s, over {row['done_s']} s, {len(row['tools'])} tools, "
                  f"brief {row['brief_revision']}"), flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
