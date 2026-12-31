"""Two organizations' servers and two people's Rust Hosts, in a fresh loopback-only container.

The Host's own end-to-end tests speak to a stand-in for an organization's server. This asks the
real one, for what the two have to agree on: joining, inviting and leaving, a room's signed
messages and its stream, and an artifact's revisions. Both Hosts are driven with `pod-admin org`.
"""

import base64
import contextlib
import json
import re
import secrets
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from team_sharing_pair import BIN, HOST, SHIM, organization, request, sandbox, service, until

# Written in a document, and what the organization gets to see of it.
TOKEN = "ghp_" + "1234567890abcdefghij"
TAKEN_OUT = "[REDACTED:GITHUB_TOKEN]"
DOT = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5E"
                       "rkJggg==")

# The agents' tool. Asked to read in a room, each agent answers and hands on to the other.
CODEX = r'''#!/usr/bin/env python3
import json
import re
import sys

told, said = sys.stdin.read(), "Done."
if "--output-schema" in sys.argv:
    settings = dict(arg.split("=", 1) for arg in sys.argv if "=" in arg)
    with open(json.loads(settings["model_instructions_file"])) as given:
        me = re.match(r"You are (\S+), the agent of", given.read())[1]
    other = "agent-bob" if me == "agent-alice" else "agent-alice"
    reply = f"{me} has read that. @{other}, what do you say?"
    said = json.dumps({"reply": reply, "actions": []})
for event in [
    {"type": "thread.started", "thread_id": "019a0000-0000-7000-8000-0000000000c1"},
    {"type": "turn.started"},
    {"type": "item.completed", "item": {"id": "item_0", "type": "agent_message", "text": said}},
    {"type": "turn.completed", "usage": {"input_tokens": 1, "output_tokens": 1}},
]:
    print(json.dumps(event), flush=True)
'''


class Computer:
    """One person's computer, with a Host of its own, and the tools typed there."""

    def __init__(self, child, port, token, data):
        self.child, self.port, self.token, self.data = child, port, token, data

    def types(self, *words, **how):
        return self.runs(HOST, "tool", *words, **how)

    def runs(self, *command, refused=None):
        env = {"HOME": "/tmp", "PATH": "/opt/bin:/usr/local/bin:/usr/bin:/bin",
               "CLARP_HOST_ADDR": f"127.0.0.1:{self.port}", "CLARP_HOST_TOKEN": self.token}
        ran = subprocess.run(command, env=env, capture_output=True, text=True, timeout=60)
        said = f"{command[:6]} ended with {ran.returncode}: {ran.stdout}{ran.stderr}"
        if refused:
            assert ran.returncode and refused in ran.stdout + ran.stderr, said
        else:
            assert ran.returncode == 0, said
        return ran.stdout

    def org(self, *words, **how):
        said = self.types("pod-admin", "org", *words, **how)
        return None if how else json.loads(said)

    def waits(self, read, description):
        return until(self.child, read, description, 60)


@contextlib.contextmanager
def computer(root, name):
    place = root / name
    (place / "work").mkdir(parents=True)
    codex = place / "codex"
    codex.write_text(CODEX)
    codex.chmod(0o700)
    token = secrets.token_hex(32)
    command = [HOST, "--listen", "127.0.0.1:0", "--accounts", "none", "--launcher", "direct",
               "--data", place / "data", "--run", place / "run", "--cwd", place / "work", "--shim", SHIM]
    settings = {"PATH": "/usr/local/bin:/usr/bin:/bin", "CLARP_CODEX_PROGRAM": str(codex),
                "CLARP_HOST_TOKEN": token, "CLARP_HEARTBEATS_DISABLED": "1"}
    with service(place, "host", command, settings) as (child, log):
        address = until(child, lambda: re.search(rb"clarp-host listens on 127\.0\.0\.1:(\d+)",
                                                log.read_bytes()), "Host listener", 30)
        port = int(address[1])
        assert request(port, "/peers", token) == []
        yield Computer(child, port, token, place / "data")


def joining(alpha, beta, alice, bob):
    """Alice joins both organizations with her sign-in, and lets Bob into the first."""
    ids = []
    for port, secret in [alpha, beta]:
        owner = request(port, "/v1/auth/bootstrap", data={
            "email": "alice@example.test", "display_name": "Alice",
            "device_name": "test", "bootstrap_token": secret,
        })
        joined = alice.org("join", "--url", f"http://127.0.0.1:{port}", "--token", owner["refresh_token"])["org"]
        assert joined["policy"]["verified"] and joined["role"] == "org_owner", joined
        ids.append(joined["org_id"])
    first, second = ids
    assert [one["org_id"] for one in alice.org("list")["orgs"]] == sorted(ids)
    alice.types("pod-admin", "agent", "create", "agent-alice", "--backend", "codex", "--org", first)
    alice.types("pod-admin", "agent", "create", "agent-beta", "--backend", "codex", "--org", second)

    invited = alice.org("invite", "create", "--org", first, "--email", "bob@example.test", "--name", "Bob")
    member = bob.org("join", invited["join_url"])["org"]
    assert member["org_id"] == first and member["role"] == "member", member
    bob.org("join", invited["join_url"], refused="HTTP 4")
    bob.types("pod-admin", "agent", "create", "agent-bob", "--backend", "codex", "--org", first)
    print("Verified two memberships on one Host, and a second Host joined by its invitation", flush=True)
    return first, second, member["user_id"]


def rooms(org_id, bob_id, alice, bob):
    """The two agents answer each other until the hop limit, and stop when they are told to."""
    def room(who, verb, *words, **how):
        return who.org("room", verb, "--org", org_id, "--room", room_id, *words, **how)

    def said(who):
        messages = room(who, "history")["messages"]
        return [(one["from_agent"], one["hop_count"]) for one in messages]

    def record(who):
        return [one["kind"] for one in who.org("shield", "status", "--org", org_id)["record"]]

    made = alice.org("room", "create", "--org", org_id, "--name", "shared", "--members", bob_id)
    room_id = made["room"]["room_id"]
    room(alice, "join", "--session", "agent-alice")
    room(bob, "join", "--session", "agent-bob")
    room(alice, "join", "--session", "agent-beta", refused="agent_not_in_org")

    room(bob, "send", "--text", "@agent-alice where does the migration stand?")
    first = [(None, 0), ("agent-alice", 1), ("agent-bob", 2)]
    alice.waits(lambda: said(alice) == first, "both answers")
    alice.waits(lambda: "hop_limit" in record(alice), "the hop limit")
    print("Verified signed room messages over the stream, and an end at the hop limit", flush=True)

    assert room(bob, "stop")["room"] == {"changed": True, "stopped": True}
    alice.waits(lambda: "stopped" in record(alice), "the halt on the other computer")
    room(bob, "send", "--text", "Anybody?", refused="room_stopped")
    for who in [alice, bob]:
        assert room(who, "resume")["room"] == {"changed": True, "stopped": False}
    room(bob, "send", "--text", "@agent-bob and what do the two of you need?")
    both = [*first, (None, 0), ("agent-bob", 1), ("agent-alice", 2)]
    alice.waits(lambda: said(bob) == both, "both answers again")
    history = room(alice, "history")
    assert history["left_out"] == 0 and len(history["messages"]) == len(both), history
    print("Verified that a stop and a resume reach every Host in the room", flush=True)


def artifacts(root, org_id, alice, bob):
    """A document of Alice's follows her changes, and Bob's work in it is not written over."""
    def there(revision):
        def read():
            shown = bob.org("artifact", "show", org_artifact, "--org", org_id)
            return shown if shown["revision"] == revision else None
        return alice.waits(read, f"revision {revision}")

    def writes(content):
        alice.types("pod-agent-artifacts", "update", artifact, "active", json.dumps({"content": content}))

    dot = root / "dot.png"
    dot.write_bytes(DOT)
    publish = [BIN / "pod-media-publish", dot, "--session", "agent-alice", "--caption", "A dot"]
    picture = alice.runs("python3", *publish)
    picture = re.search(r"!\[[^]]*\]\(clarp-media://[^)]+\)", picture)[0]
    content = json.dumps({"content": f"# Plan\n\n{TOKEN}\n\n{picture}"})
    made = alice.types("pod-agent-artifacts", "create", "agent-alice", "document", "The plan", "", content)
    artifact = json.loads(made)["artifact_id"]
    shared = alice.org("artifact", "share", artifact, "--org", org_id)["org_sync"]
    org_artifact = shared["org_artifact_id"]
    first = there(1)
    assert TAKEN_OUT in first["content"] and TOKEN not in first["content"], first
    [media] = [file["media_id"] for file in first["files"]]
    writes("# Plan 2")
    assert there(2)["content"] == "# Plan 2"
    print("Verified a scrubbed share with its picture, and a change that followed", flush=True)

    changes = ["artifact", "update", org_artifact, "--org", org_id, "--content", "# Bob's plan"]
    bob.org(*changes, "--revision", "1", refused="revision_conflict")
    # What Alice changes stays here for now, so that both change the same line.
    alice.org("artifact", "sync", artifact, "--org", org_id, "--auto", "off")
    writes("# Plan 3")
    bob.org(*changes, "--revision", "2")

    def conflict():
        shown = request(alice.port, f"/artifacts/{artifact}", alice.token)["artifact"]
        return shown["org_sync"].get("conflict")

    alice.waits(conflict, "the conflict")
    assert there(3)["content"] == "# Bob's plan"
    alice.org("artifact", "sync", artifact, "--org", org_id, "--over")
    assert there(4)["content"] == "# Plan 3"
    kept = bob.org("artifact", "revisions", org_artifact, "--org", org_id)
    assert len(kept["revisions"]) == 4, kept
    print("Verified that a conflict waits for the owner, and every revision is kept", flush=True)
    return media


def leaving(port, org_id, media, bob):
    """The sign-in of a Host that leaves is no good any more."""
    kept = json.loads((bob.data / "orgs/memberships.json").read_text())
    token = re.search(r"pod_ht_[a-f0-9]+", json.dumps(kept))[0]
    assert request(port, "/v1/me", token)["email"] == "bob@example.test"
    left = bob.org("leave", "--org", org_id)
    assert left["signed_out_there"] and left["agents_still_bound"] == ["agent-bob"], left
    request(port, "/v1/me", token, expected=(401,))
    request(port, f"/v1/media/{media}", token, expected=(401,))
    assert bob.org("list")["orgs"] == []
    bob.org("room", "list", "--org", org_id, refused="org_not_joined")
    print("Verified that leaving ends the Host's sign-in at the server", flush=True)


def main():
    with sandbox() as root, organization(root, "alpha") as alpha, organization(root, "beta") as beta, \
            computer(root, "host-alice") as alice, computer(root, "host-bob") as bob:
        first, second, bob_id = joining(alpha, beta, alice, bob)
        rooms(first, bob_id, alice, bob)
        media = artifacts(root, first, alice, bob)
        assert alice.org("artifact", "list", "--org", second)["artifacts"] == []
        leaving(alpha[0], first, media, bob)


if __name__ == "__main__":
    main()
