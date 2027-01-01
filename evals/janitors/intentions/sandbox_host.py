#!/usr/bin/env python3
"""Stands in for the Host binary behind `pod-admin` and the other Pod tools in one eval case.

`run_cases.py` mounts a call of this file over the installed binary, so whatever path the
janitor takes to a tool, it reads and changes only the case's own `state.json`. The rules an
intention follows are those of the `clarp-intentions` crate, and its answers have the same shape.
"""

from __future__ import annotations

import argparse
import fcntl
import json
import sys
import time
import uuid
from pathlib import Path

COMPLETE = ("done", "verified_done")
STATUSES = {
    "open": "captured", "new": "captured", "triage": "triaged", "planned": "triaged",
    "partial": "active", "in_progress": "active", "in-progress": "active", "running": "active",
    "review": "verify", "paused": "blocked", "failed": "blocked", "completed": "done",
    "complete": "done", "answered": "done", "cancelled": "closed", "canceled": "closed",
    "superseded": "closed", "merged": "closed",
}
KNOWN = ("captured", "triaged", "active", "verify", "blocked", "possibly_dropped",
         "waiting_on_you", "verified_done", "done", "closed")
TEXT = ("--title", "--summary", "--kind", "--answer", "--answer-message-id", "--note")
PROOF = ("--evidence", "--evidence-kind", "--evidence-label", "--evidence-target")
OPTIONS = {
    "create": (*TEXT, *PROOF, "--id", "--owner", "--plan", "--status", "--prompt"),
    "update": (*TEXT, *PROOF, "--owner", "--plan", "--status", "--checkpoint"),
    "triage": (*TEXT, "--owner", "--plan", "--status"),
    "verify": (*TEXT, *PROOF, "--checkpoint"),
    "answer": (*TEXT, *PROOF),
    "complete": (*TEXT, *PROOF, "--checkpoint"),
    "checkpoint": (*PROOF, "--text", "--status", "--completed", "--total", "--progress",
                   "--worker", "--kind", "--answer", "--note"),
    "close": ("--note", "--reason"),
    "delete": (),
}
FIXED_STATUS = {"verify": "verified_done", "answer": "verified_done", "complete": "done",
                "close": "closed"}


class Refused(Exception):
    pass


class Parser(argparse.ArgumentParser):
    def error(self, message: str):
        raise Refused(message)


def normal(status: str) -> str:
    low = status.strip().lower()
    return low if low in KNOWN else STATUSES.get(low, "captured")


def show(value: object) -> None:
    print(json.dumps(value, indent=2, ensure_ascii=False))


def find(state: dict, item_id: str) -> dict | None:
    return next((i for i in state["items"] if i["id"].lower() == item_id.lower()), None)


def save(case: Path, state: dict, op: dict) -> None:
    (case / "state.json").write_text(json.dumps(state, indent=2, ensure_ascii=False), encoding="utf-8")
    with (case / "ops.jsonl").open("a", encoding="utf-8") as log:
        log.write(json.dumps(op, ensure_ascii=False) + "\n")


def upsert(case: Path, state: dict, verb: str, args: argparse.Namespace) -> None:
    given = {k: v for k, v in vars(args).items() if v is not None}
    item = find(state, given.get("id") or "")
    now = int(time.time() * 1000)
    if item is None:
        if not given.get("title", "").strip():
            raise Refused("title is required")
        item = {"id": given.get("id") or f"int-{uuid.uuid4().hex[:12]}", "kind": "task",
                "title": "", "summary": "", "status": "captured", "source_prompts": [],
                "status_history": [], "owner_session": given.get("owner", ""),
                "worker_sessions": [], "checkpoint": "", "evidence": [], "answer": "",
                "created_at": now}
        state["items"].append(item)
        born = True
    else:
        born = False
    before = item["status"]
    if verb == "answer":
        if not given.get("answer", "").strip():
            raise Refused("--answer is required")
        given["kind"] = "question"
    if given.get("kind", item["kind"]) not in ("task", "question"):
        raise Refused("kind must be task or question")
    asked = FIXED_STATUS.get(verb) or given.get("status") or ("triaged" if verb == "triage" else None)
    status = normal(asked) if asked else before
    label = given.get("evidence_label") or given.get("evidence")
    if verb == "verify" and not label:
        label = given.get("note")
    evidence = [*item["evidence"]]
    if label or given.get("evidence_target"):
        evidence.append({"kind": given.get("evidence_kind", "note"), "label": label or "",
                         "target": given.get("evidence_target", "")})
    kind = given.get("kind", item["kind"])
    answer = given.get("answer", item["answer"]).strip()
    if status in COMPLETE and not evidence and not (kind == "question" and answer):
        raise Refused("evidence is required to mark an intention done")
    for field in ("title", "summary", "checkpoint"):
        if field in given:
            item[field] = given[field].strip()
    if "text" in given:
        item["checkpoint"] = given["text"].strip()
    if "prompt" in given:
        item["source_prompts"].append(given["prompt"])
    item.update(kind=kind, answer=answer, evidence=evidence, status=status, updated_at=now)
    note = given.get("note") or given.get("reason") or ""
    if born or status != before:
        item["status_history"].append({"status": status, "at_ms": now, "note": note,
                                       "actor": "agent:clarp-intentions-janitor"})
    save(case, state, {"verb": verb, "id": item["id"], "status": status, "note": note,
                       "title": given.get("title"), "summary": given.get("summary")})
    show(item)


def merge(case: Path, state: dict, args: argparse.Namespace) -> None:
    target = find(state, args.target or "")
    if target is None:
        raise Refused("target intention not found")
    sources = [s.strip() for s in (args.source or args.sources or "").split(",") if s.strip()]
    if not sources:
        raise Refused("--source ID[,ID2,...] is required")
    for source_id in sources:
        source = find(state, source_id)
        if source is None:
            raise Refused("source intention not found")
        if source is target:
            raise Refused("cannot merge an intention into itself")
        source.update(status="closed", superseded_by=target["id"])
        target["evidence"] += source["evidence"]
        target["source_prompts"] += source["source_prompts"]
        target["summary"] += f"\n- {source['title']}: {source['summary']}"
    if args.summary:
        target["summary"] = args.summary
    save(case, state, {"verb": "merge", "id": target["id"], "sources": sources, "note": args.note or ""})
    show(target)


def history(state: dict, argv: list[str]) -> None:
    parser = Parser(prog="history", add_help=False, allow_abbrev=False)
    parser.add_argument("session")
    parser.add_argument("--all", action="store_true")
    parser.add_argument("--limit", type=int, default=50)
    parser.add_argument("--search")
    parser.add_argument("--before")
    args = parser.parse_args(argv)
    chat = next((c for c in state["chats"] if args.session.lower() in (c["session"].lower(), c["name"].lower())), None)
    if chat is None:
        raise Refused(f"agent '{args.session}' not found")
    rows = chat["messages"]
    if args.before:
        ids = [r["id"] for r in rows]
        rows = rows[: ids.index(args.before)] if args.before in ids else []
    if args.search:
        rows = [r for r in rows if args.search.lower() in r["text"].lower()]
    elif not args.all:
        rows = rows[-args.limit:]
    show({**{k: chat[k] for k in ("session", "name", "cwd")}, "count": len(rows), "has_more": False,
          "oldest_id": rows[0]["id"] if rows else None, "messages": rows})


def intention(case: Path, state: dict, argv: list[str]) -> None:
    verb, rest = (argv[0], argv[1:]) if argv else ("", [])
    verb = {"dismiss": "delete"}.get(verb, verb)
    if verb == "history":
        return history(state, rest)
    parser = Parser(prog=verb, add_help=False, allow_abbrev=False)
    if verb == "list":
        parser.add_argument("--open-only", action="store_true")
        for name in ("--status", "--owner", "--kind"):
            parser.add_argument(name)
        args = parser.parse_args(rest)
        items = [i for i in state["items"]
                 if not (args.open_only and i["status"] in (*COMPLETE, "closed"))
                 and args.status in (None, i["status"]) and args.kind in (None, i["kind"])
                 and args.owner in (None, i["owner_session"])]
        return show({"items": items, "uncaptured_activity": []})
    if verb == "get":
        parser.add_argument("id")
        item = find(state, parser.parse_args(rest).id)
        if item is None:
            raise Refused("not found")
        return show(item)
    if verb == "merge":
        for name in ("--source", "--sources", "--target", "--summary", "--note"):
            parser.add_argument(name)
        return merge(case, state, parser.parse_args(rest))
    if verb not in OPTIONS:
        raise Refused(f"unknown command '{verb}'")
    if verb != "create":
        parser.add_argument("id")
    if verb == "complete":
        parser.add_argument("--force-without-evidence", action="store_true")
    for name in OPTIONS[verb]:
        parser.add_argument(name)
    args = parser.parse_args(rest)
    if verb == "create":
        args.status = args.status or "captured"
    elif find(state, args.id) is None and verb in ("delete", *FIXED_STATUS):
        raise Refused(f"{args.id} not found")
    if verb == "delete":
        state["items"] = [i for i in state["items"] if i["id"].lower() != args.id.lower()]
        save(case, state, {"verb": "delete", "id": args.id})
        return show({"ok": True, "id": args.id})
    upsert(case, state, verb, args)


def main() -> int:
    case, argv = Path(sys.argv[1]), sys.argv[2:]
    if len(argv) < 2 or argv[0] != "tool":
        print("not available in this session", file=sys.stderr)
        return 1
    tool, rest = argv[1].replace("clarp-", "pod-", 1), argv[2:]
    # Held until the process ends: the janitor may start several commands at once.
    lock = (case / "lock").open("w")
    fcntl.flock(lock, fcntl.LOCK_EX)
    state = json.loads((case / "state.json").read_text(encoding="utf-8"))
    with (case / "calls.jsonl").open("a", encoding="utf-8") as log:
        log.write(json.dumps([tool, *rest], ensure_ascii=False) + "\n")
    try:
        if tool == "pod-admin" and rest[:1] == ["intention"]:
            intention(case, state, rest[1:])
        elif tool == "pod-admin" and rest[:1] == ["sessions"]:
            show([{k: c[k] for k in ("session", "name", "cwd")} for c in state["chats"]])
        elif tool == "pod-admin" and rest[:1] == ["search"]:
            term = next((a for a in rest[1:] if not a.startswith("-")), "").lower()
            show({"q": term, "hits": [
                {"session": c["session"], "message_id": m["id"], "role": m["role"], "snippet": m["text"]}
                for c in state["chats"] for m in c["messages"] if term in m["text"].lower()]})
        elif tool == "pod-status-fork":
            answers = state["status_fork"]
            agent = next((a for a in rest if a in answers), None)
            if agent and isinstance(answers[agent], dict):
                raise Refused(answers[agent]["error"])
            print(answers[agent] if agent else "The agent has nothing to add to its conversation.")
        else:
            print(f"{tool}: not available in this session", file=sys.stderr)
            return 1
    except Refused as why:
        print(f"{tool} {' '.join(rest[:2])}: {why}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
