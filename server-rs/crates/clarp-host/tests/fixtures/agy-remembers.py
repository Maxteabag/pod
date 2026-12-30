#!/usr/bin/env python3
"""Antigravity as a test needs it for a handoff: its conversations are SQLite files, as the real
one's are, and it knows what stands in the file it was given and nothing else. It answers
`Noted.`, and asked for a handoff every sentence it was told to remember, after more words than
the driver repeats at the end of a turn. Files beside it: `hold-handoff` (until
`release-handoff`), `fail-handoff`, `empty-handoff`, `hold-turn` (until `release-turn`). Every
prompt is noted in `served` with the process that took it."""
import json
import os
import re
import sqlite3
import sys
import uuid

import fake_acp as peer


def profile():
    if "--gemini-dir" in sys.argv:
        return sys.argv[sys.argv.index("--gemini-dir") + 1]
    return os.path.join(os.environ["HOME"], ".gemini")


def there(name):
    return os.path.exists(os.path.join(peer.here, name))


def prompt(mid, sid, words):
    with open(os.path.join(peer.here, "served"), "a") as out:
        print(json.dumps({"pid": os.getpid(), "session": sid}), file=out)
    store = os.path.join(profile(), "antigravity-cli", "conversations", sid + ".db")
    db = sqlite3.connect(store)
    db.execute("PRAGMA journal_mode=WAL")
    db.execute("CREATE TABLE IF NOT EXISTS steps (said TEXT)")
    known = [row[0] for row in db.execute("SELECT said FROM steps ORDER BY rowid")]
    db.execute("INSERT INTO steps VALUES (?)", (words,))
    db.commit()
    if "about to be replaced by a new one" not in words:
        if there("hold-turn"):
            peer.touch("turn-held")
            peer.wait_file("release-turn")
        peer.text(sid, "agent_message_chunk", "Noted.")
        return peer.result(mid, {"stopReason": "end_turn"})
    with open(os.path.join(peer.here, "handoffs"), "a") as out:
        print(json.dumps({"store": store, "session": sid, "argv": sys.argv[1:], "known": len(known)}), file=out)
    if there("hold-handoff"):
        peer.wait_file("release-handoff")
    if there("fail-handoff"):
        return peer.error(mid, -32603, "the model is out of order")
    if not there("empty-handoff"):
        remembered = re.findall(r"Remember: [^.]*\.", "\n".join(known))
        peer.text(sid, "agent_message_chunk", "Handoff.\n" + "detail " * 900 + "\n")
        peer.text(sid, "agent_message_chunk", "\n".join(remembered) + "\nEnd of handoff.")
    return peer.result(mid, {"stopReason": "end_turn"})


if __name__ == "__main__":
    peer.serve(on_prompt=prompt, new_id=lambda: "conv-" + uuid.uuid4().hex)
