#!/usr/bin/env python3
"""Controlled chat turns only. The Host invokes the real Codex for janitor work."""

import json
import os
import sys
import time
import uuid
from pathlib import Path

if "--version" in sys.argv:
    print("codex-cli 0.167.1")
    sys.exit()
session = os.environ.get("CLARP_SESSION", "")
# Resolve the fixture from the cwd assigned to this agent.
fixture = Path.cwd() / (session + ".turn")
if "--ephemeral" in sys.argv and Path("/tmp/qwen").is_file():
    import local_model

    local_model.once()
    sys.exit()
if not session or not fixture.is_file() or "--ephemeral" in sys.argv:
    os.execv("/usr/local/bin/codex", ["codex", *sys.argv[1:]])
turn = json.loads(fixture.read_bytes())
fork = "fork" in sys.argv
sid = str(uuid.uuid4()) if fork else turn["thread"]
print(json.dumps({"type": "thread.started", "thread_id": sid}), flush=True)
marker = fixture.with_suffix(".fork" if fork else ".main")
marker.write_text(os.environ["CLARP_PROVIDER_TURN"])
if not fork and turn["hold"]:
    for _ in range(1800):
        if not fixture.exists():
            sys.exit(2)
        if fixture.with_suffix(".release").exists():
            break
        time.sleep(0.1)
    else:
        sys.exit(2)
text = turn["fork"] if fork else turn["reply"]
print(
    json.dumps(
        {
            "type": "item.completed",
            "item": {"id": str(uuid.uuid4()), "type": "agent_message", "text": text},
        }
    )
)
print(json.dumps({"type": "turn.completed"}))
