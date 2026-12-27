#!/usr/bin/env python3
"""Substitute only the model executable. The Host, shim, signed turn,
CLI, MCP stdio conversation, resource, and OAuth flow are real."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

if not (os.getenv("CLARP_PROVIDER_TURN") or os.getenv("CLARP_PROVIDER_TURN_FILE")):
    sys.exit(0)
base = Path(sys.argv[0]).parent
backend = Path(sys.argv[0]).name
# The Host can restart a model or launch a turn for the approval conversation.
# Only the first signed launch of each probe owns its read and receipt. Later
# launches must not add a second call to the provider's scope-denial check.
if os.environ.get("CLARP_SESSION") != f"probe-{backend}":
    sys.exit(0)
try:
    (base / f"{backend}.started").touch(exist_ok=False)
except FileExistsError:
    sys.exit(0)

rpc = [
    dict(id=1, method="initialize", params={"protocolVersion": "2025-11-25"}),
    dict(method="notifications/initialized"),
    dict(id=2, method="tools/list"),
    dict(id=3, method="tools/call", params={"name": "read", "arguments": {}}),
]
try:
    assert not os.getenv("CLARP_HOST_TOKEN")
    assert os.getenv("CLARP_TOOL_TOKEN")
    assert not any(os.getenv(k) for k in ("POD_ORG_TOKEN","CLARP_ORG_TOKEN","POD_ORG_HOST_TOKEN","POD_HOST_TOKEN"))
    result = subprocess.run([sys.executable, base / "pod-connectors", "mcp", "demo"],
                            input="".join(json.dumps(dict(jsonrpc="2.0", **r)) + "\n" for r in rpc),
                            text=True, capture_output=True, timeout=25, check=True)
    replies = [json.loads(s) for s in result.stdout.splitlines()]
    assert [r["id"] for r in replies] == [1, 2, 3]
    assert replies[1]["result"]["tools"][0]["name"] == "read"
    assert replies[2]["result"]["content"][0]["text"] == "ok"
    if backend == "claude":
        def command(*args, body=None, env=None):
            proc = subprocess.run([sys.executable, base / "pod-connectors", *args, "--json"],
                                  input=json.dumps(body), text=True, capture_output=True, timeout=10,
                                  env=env)
            return json.loads(proc.stdout)
        assert command("--org","list")["status"] == 403
        info = command("inspect", "demo")
        config = {k: info[k] for k in ("id", "name", "url", "scopes", "read_only_tools")}
        wider = dict(config, read_only_tools=config["read_only_tools"] + ["write"])
        # A new revision of the connector ends a call under way: let the other probes finish theirs.
        others = [base / f"{b}.receipt" for b in ("codex", "agy", "grok", "muse", "opencode")]
        until = time.monotonic() + 20
        while time.monotonic() < until and not all(path.exists() for path in others):
            time.sleep(0.1)
        # On a personal Host an agent manages the user's connectors from its verified turn, the
        # approval of writes and the trusted read list of a connected account included.
        def now():
            row = command("inspect", "demo")
            assert row["connected"]
            return row["require_approval_for_writes"], row["read_only_tools"]
        trusted = config["read_only_tools"]
        command("policy", "demo", "off")
        assert now() == (False, trusted)
        command("policy", "demo", "on")
        assert now() == (True, trusted)
        command("update", "demo", "--file", "-", body=wider)
        assert now() == (True, trusted + ["write"])
        command("update", "demo", "--file", "-", body=config)
        assert now() == (True, trusted)
        command("apply", "-", body={"connectors": [wider]})
        assert now() == (True, trusted + ["write"])
        # Without the proof of a turn the command asks the Host nothing.
        unproved = {k: v for k, v in os.environ.items() if not k.startswith("CLARP_PROVIDER_TURN")}
        assert command("policy", "demo", "off", env=unproved)["error"] == "turn_identity"
        assert now() == (True, trusted + ["write"])
        command("apply", "-", body={"connectors": [config]})
        assert now() == (True, trusted)
    receipt = "ok"
except Exception as exc:
    receipt = type(exc).__name__
pending = base / f"{backend}.pending"
pending.write_text(receipt)
pending.replace(base / f"{backend}.receipt")
