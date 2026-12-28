"""What the scripted worker has played, as a session of the model CLI that can be copied.

The front desk asks a copy of the worker's session. The worker is a script and has none, so this
writes the one a coding CLI would have by now: what it was asked, what it wrote, each tool it ran
with what came back. Every word of it is the lab's own.
"""

import json
import os
import pathlib
import re
import time
import uuid

MODEL = "claude-opus-5-6"


def sessions_of(checkout):
    """Where the model CLI keeps the sessions of this folder."""
    folder = re.sub(r"[^A-Za-z0-9]", "-", str(pathlib.Path(checkout).resolve()))
    return pathlib.Path(os.path.expanduser("~")) / ".claude" / "projects" / folder


def session(played, checkout, home):
    """Writes the session of these events and answers its id, or None before there is any."""
    rows, parent, ident = [], None, str(uuid.uuid4())

    def add(role, content, **more):
        nonlocal parent
        row = {"parentUuid": parent, "isSidechain": False, "userType": "external",
               "cwd": str(checkout), "sessionId": ident, "version": "2.1.321", "gitBranch": "main",
               "type": role, "uuid": str(uuid.uuid4()),
               "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime()),
               "message": {"role": role, "content": content, **more}}
        rows.append(row)
        parent = row["uuid"]

    def wrote(block):
        add("assistant", [block], id=f"msg_{uuid.uuid4().hex[:24]}", type="message", model=MODEL,
            stop_reason=None, stop_sequence=None, usage={"input_tokens": 1, "output_tokens": 1})

    for event in played:
        if event["event"] == "began":
            add("user", event["prompt"])
        elif event["event"] == "said":
            wrote({"type": "text", "text": event["text"]})
        elif event["event"] == "used":
            call = f"toolu_{uuid.uuid4().hex[:24]}"
            wrote({"type": "tool_use", "id": call, "name": event["tool"], "input": event["input"]})
            output = f"Exit code 1\n{event['output']}" if event["failed"] else event["output"]
            add("user", [{"type": "tool_result", "tool_use_id": call, "content": output,
                          "is_error": event["failed"]}])
        elif event["event"] == "stopped":
            add("user", [{"type": "text", "text": "[Request interrupted by user]"}])
    if not rows:
        return None
    folder = pathlib.Path(home) / ".claude" / "projects" / sessions_of(checkout).name
    folder.mkdir(parents=True, exist_ok=True)
    (folder / f"{ident}.jsonl").write_text("".join(json.dumps(row) + "\n" for row in rows))
    return ident
