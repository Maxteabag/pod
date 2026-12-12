"""Profiles-only Oracle delegation through a real Host and a synthetic signed Org.

Run in a network-disabled container with OpenSSL 3 and the sibling shim:
python3 -B /test/oracle_managed_contact.py /opt/bin/clarp-host
"""
import json
import time
from unittest.mock import patch

import oracle_live_loopback as live


REQUEST = "Check the orchard inventory"
RESULT = "Seven pears remain"
POLICY = {"routing": {
    "managed_mode": True,
    "allow_raw_models": False,
    "profiles": [
        {"id": "alternate", "label": "Other"},
        {"id": "europe", "label": "Europe", "default": True},
    ],
}}


class Org(live.Proxy):
    def dispatch(self):
        if self.path != "/v1/chat/completions":
            return super().dispatch()
        assert self.command == "POST"
        assert self.headers.get_all("Authorization") == ["Bearer " + live.ORG]
        assert self.headers["X-Pod-User"] == "fixture"
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert self.headers["X-Pod-Profile"] == body["model"]
        assert any(m["role"] == "user" and REQUEST in m["content"] for m in body["messages"])
        self.server.turns.append((self.headers["X-Pod-Session"], body["model"]))
        self.reply(200, {"choices": [{"message": {"role": "assistant", "content": RESULT}}]})


def outcome(host, f):
    # The tool acknowledgment can precede dispatch. Read the same phone's durable result.
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        rows = host.request("/oracle/delegations?all=1", token=f.phone)["delegations"]
        assert len(rows) <= 1, "duplicate delegation"
        if rows and rows[0]["status"] not in ("accepted", "queued"):
            return rows[0]
        time.sleep(0.05)
    raise AssertionError(f"no terminal delegation after {len(f.turns)} gateway turns")


def delegate(primary, profile=None, refusal=None):
    with patch.object(live, "Proxy", Org), live.launch(org=True, policy=POLICY) as (host, f):
        f.turns = []
        initial = host.request("/oracle/primary")
        assert initial["backend"] == "gateway" and initial["model"] == "europe"
        assert initial["anonymous"] and initial["supported"]
        if primary:
            updated = host.request("/oracle/primary", primary)
            assert updated == host.request("/oracle/primary")
            if profile:
                assert updated["backend"] == "gateway" and updated["model"] == profile
        f.turn = {"toolCall": {"functionCalls": [
            {"id": "call-1", "name": "delegate_to_agent", "args": {"request": REQUEST}}
        ]}}
        with live.dial(host, f, ready=False) as phone:
            routing = phone.expect("oracle_v2.routing_mode")
            assert routing["strategy"] == "direct_contact" and routing["internal_primary"]
            assert not routing["primary_contact"] and not routing["operator_model_called"]
            assert phone.expect("session.started")["session"]["provider"] == "gemini"
            phone.send({"type": "session.input_text.append", "text": REQUEST})
            assert phone.expect("session.input_transcript.delta")["delta"] == REQUEST
            row = outcome(host, f)
            assert row["session"] == "oracle-internal" and REQUEST in row["request_text"]
            if refusal:
                assert row["status"] == "failed" and row["error"] == refusal
                assert not f.turns
            else:
                assert row["status"] == "completed", (row["status"], row["error"], f.turns)
                assert row["result_text"] == RESULT and row["result_message_id"]
                assert f.turns == [("oracle-internal", profile)]
                assert f.answered.wait(5), "missing correlated tool response"
            phone.send({"type": "session.close"})
            phone.expect("session.closed")
            assert f.closed.wait(3)
        assert f.dials == 1
    print("PASS profiles-only Oracle primary", primary or "unset", profile or refusal)


if __name__ == "__main__":
    delegate(None, profile="europe")
    delegate({"backend": "gateway", "model": "alternate"}, profile="alternate")
    delegate({"model": "alternate"}, profile="alternate")
    delegate({"backend": "claude"}, refusal="managed_profile_required")
    delegate({"backend": "gateway", "model": "withdrawn"}, refusal="unknown_model")
