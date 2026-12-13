"""Multi-client regression against an isolated Host and loopback APNs relay.

Run with an unprivileged UID inside a networkless, read-only Docker container.
Pass the path of the freshly built clarp-host, with clarp-shim beside it. The
only network endpoints used here belong to the test itself. The script owns
its agents, synthetic devices, SQLite database, credentials and temporary home.
"""
import argparse
import collections
import contextlib
import hashlib
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import itertools
import json
import os
from pathlib import Path
import re
import secrets
import socket
import subprocess
import tempfile
import threading
import time


def require(condition, why):
    if not condition:
        raise AssertionError(why)


def check(actual, expected, context):
    require(actual == expected, f"{context} expected {expected!r}, got {actual!r}")


def emit(name, **facts):
    print(json.dumps(dict(case=name, **facts), sort_keys=True), flush=True)


class History:
    def __init__(self):
        self.events = []
        self.condition = threading.Condition()

    def record(self, value):
        with self.condition:
            self.events.append(value)
            self.condition.notify_all()

    def wait(self, predicate, what, start=0, timeout=30):
        with self.condition:
            deadline = time.monotonic() + timeout
            while True:
                for item in self.events[start:]:
                    if predicate(item):
                        return item
                start = len(self.events)
                remaining = deadline - time.monotonic()
                require(remaining > 0, f"timeout waiting for {what}")
                self.condition.wait(remaining)


class Capture(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        try:
            self.handle_push()
        except Exception as exc:
            self.server.errors.append(str(exc))
            self.send_error(500)

    def handle_push(self):
        check(self.path, "/v1/push/send", "unexpected relay path")
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            body = bytearray()
            while True:
                size = int(self.rfile.readline().split(b";")[0], 16)
                body.extend(self.rfile.read(size))
                check(self.rfile.read(2), b"\r\n", "chunk boundary")
                if not size:
                    break
        else:
            body = self.rfile.read(int(self.headers["Content-Length"]))
        data = json.loads(body)
        item, = data["notifications"]
        payload = item["payload"]
        token = self.headers["Authorization"].removeprefix("Bearer ")
        require(token in self.server.grants, "invalid synthetic grant")
        check(payload["server_instance_id"], self.server.host, "push identity")
        require(len(json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode()) <= 4096,
                "APNs payload over budget")
        require(len(item["collapseId"].encode()) <= 64, "collapse id over budget")
        kind = payload["kind"]
        silent = kind in ("read", "sync")
        check(item["pushType"], "background" if silent else "alert", "APNs type")
        check(item["priority"], "5" if silent else "10", "APNs priority")
        if silent:
            check(payload["aps"], {"content-available": 1}, "silent aps")
        else:
            require("alert" in payload["aps"], "missing alert")
        rule = self.server.responses.get((token, payload.get("event", kind)))
        status, result, reason, pause = rule.popleft() if rule else (200, 200, "", None)
        self.server.requests.record((time.monotonic(), token, item, status, result))
        if pause is not None:
            require(pause.wait(25), "held APNs response never released")
        if status == 0:
            self.close_connection = True
            return
        if status == 200 and result == 200:
            self.server.accepted.record((token, item))
        body = ({"results": [{"status": result, "reason": reason, "apnsId": "synthetic"}]}
                if status == 200 else {"error": {"code": reason}, "retryAfter": 1})
        wire = json.dumps(body).encode()
        self.send_response(status)
        if status == 429:
            self.send_header("Retry-After", "2")
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(wire)))
        self.end_headers()
        self.wfile.write(wire)
        if status == 200 and result == 200:
            # Acceptance and an HTTP response written back to the Host are
            # different observations. Teardown can race the latter.
            self.server.answered.record((token, item))


class Relay(ThreadingHTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), Capture)
        self.host = None
        self.requests = History()
        self.accepted = History()
        self.answered = History()
        self.errors = []
        self.responses = {}
        self.grants = {}

    def configure(self, grant, event, *rules):
        self.responses[grant, event] = collections.deque(rules)

    def match(self, grant, predicate, start=0, what="matching APNs acceptance"):
        _, item = self.accepted.wait(
            lambda x: x[0] == grant and predicate(x[1]["payload"]), what, start)
        return item["payload"]

    def accepted_for(self, grant, key, value, start=0):
        return self.match(grant, lambda p: p.get(key) == value, start, f"APNs acceptance of {key}={value}")

    def accepted_read(self, grant, receipt, start=0):
        # A process restart resets the sequence. Neither an unrelated session
        # nor a pre-restart read with the same number can satisfy this barrier.
        keys = ("session", "agent_id", "order_epoch", "read_through_seq")
        expected = tuple(receipt[key] for key in keys)
        return self.match(grant, lambda p: p["kind"] == "read" and tuple(p.get(k) for k in keys) == expected,
                          start, "silent read for " + receipt["session"])

    def check_unique(self):
        check(self.errors, [], "relay assertion errors")
        alerts = [(token, item["payload"]["notification_id"]) for token, item in self.accepted.events
                  if item["pushType"] == "alert"]
        check(len(set(alerts)), len(alerts), "unique accepted (grant, notification) pairs")
        devices = {(self.grants[token], notice) for token, notice in alerts}
        check(len(devices), len(alerts), "duplicate across grants for the same device")
        return len(alerts)


class Client:
    def __init__(self, port, auth):
        self.port = port
        self.headers = {"Authorization": "Bearer " + auth, "Content-Type": "application/json"}

    def request(self, path, body=None, *, expected=(200,), headers=None, method=None, tagged=False):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=35)
        try:
            conn.request(method or ("GET" if body is None else "POST"), path,
                         None if body is None else json.dumps(body), self.headers | (headers or {}))
            response = conn.getresponse()
            raw = response.read()
            require(response.status in expected, f"{path} returned HTTP {response.status}")
            # The typed send route returns a plain deserialization error
            # for a guard of the wrong type. No error text leaves the test.
            result = json.loads(raw) if raw and response.status != 422 else None
            return (result, response.getheader("ETag")) if tagged else result
        finally:
            conn.close()

    def pair(self, name):
        code = self.request("/pairing/issue", {"scope": "full", "device_name": name,
                            "url": f"http://127.0.0.1:{self.port}"})["code"]
        device = self.request("/pairing/exchange", {"code": code}, expected=(201,),
                              headers={"Authorization": ""})["device"]
        check(device["scope"], "full", "pairing scope")
        return device["token"]

    def row(self, session):
        return next(row for row in self.request("/agents/snapshot")["agents"] if row["session"] == session)

    def live_tokens(self):
        return [r for r in self.request("/devices/push-tokens")["tokens"] if r["disabled_at"] is None]

    def notice(self, stream, name, mid, **extra):
        self.request("/send", {"session": name, "client_msg_id": mid, "text": "reply " + mid, **extra})
        return stream.wait(lambda e: e.get("cause_message_id") == "u-" + mid and
                           e["type"] in ("user-notification", "chat-unread"), "notification " + mid)

    def mark(self, session, **extra):
        return self.request("/chat-read", {"session": session, **extra})

    def register(self, token, grant, env="production"):
        return self.request("/devices", {"platform": "ios", "token": token,
                            "push_grant": grant, "environment": env})


class Stream(History):
    """Record the real SSE frames, including replays from a saved event cursor."""
    def __init__(self, client, after=None):
        super().__init__()
        self.conn = http.client.HTTPConnection("127.0.0.1", client.port, timeout=90)
        path = "/events" if after is None else f"/events?compact=1&last_event_id={after}"
        self.conn.request("GET", path, headers=client.headers | {"Accept": "text/event-stream"})
        self.socket = self.conn.sock
        self.response = self.conn.getresponse()
        check(self.response.status, 200, "SSE subscription")
        self.worker = threading.Thread(target=self.read, daemon=True)
        self.worker.start()
        self.wait(lambda e: e["type"] == "agent-roster", "SSE roster")

    def read(self):
        try:
            for line in self.response:
                if line.startswith(b"data:"):
                    self.record(json.loads(line[5:]))
        except (OSError, http.client.HTTPException):
            pass

    def close(self):
        if self.socket:
            with contextlib.suppress(OSError):
                self.socket.shutdown(socket.SHUT_RDWR)
        self.worker.join(3)
        self.conn.close()
        require(not self.worker.is_alive(), "SSE reader did not close")


@contextlib.contextmanager
def launch(binary, root, owner, relay):
    shim = binary.with_name("clarp-shim")
    require(shim.is_file() and binary.is_file(), "missing Host/shim")
    work = root / "work"
    work.mkdir(exist_ok=True)
    env = {"HOME": str(root), "PATH": "/usr/bin:/bin", "CLARP_HOST_TOKEN": owner,
           "CLARP_HEARTBEATS_DISABLED": "1", "XDG_CONFIG_HOME": str(root / "empty")}
    # Only the in-container stand-in ever receives a turn. A ready-file
    # handshake lets the fixture exercise /agent-notes from that turn.
    tool = root / "fixture-tool"
    tool.write_text("""#!/bin/sh
set -eu
[ "${CLARP_SESSION:-}" = willow ] || exit 0
IFS= read -r request || true
printf '%s' "$CLARP_PROVIDER_TURN" > turn.tmp
mv turn.tmp turn-ready
while [ ! -f release ]; do sleep 0.05; done
echo '{"type":"system","subtype":"init","session_id":"stand-in","model":"stand-in"}'
echo '{"type":"assistant","session_id":"stand-in","message":{"id":"msg_1","role":"assistant","model":"stand-in","content":[{"type":"text","text":"fixture complete"}]}}'
echo '{"type":"result","subtype":"success","is_error":false,"session_id":"stand-in","result":"fixture complete","num_turns":1}'
""")
    tool.chmod(0o700)
    env["CLARP_CLAUDE_PROGRAM"] = str(tool)
    cmd = [binary, "--data", root / "data", "--run", root / "run", "--cwd", work,
           "--listen", "127.0.0.1:0", "--launcher", "direct", "--accounts", "none",
           "--shim", shim, "--push-relay", f"http://127.0.0.1:{relay.server_port}",
           "--network-down-file", root / "absent", "--no-lane-pressure"]
    if (root / "static").is_dir():
        cmd.extend(["--static", root / "static"])
    if hasattr(relay, "fcm"):
        relay.fcm.prepare(root, cmd, env)
    log = root / "host.log"
    with log.open("wb") as stderr:
        process = subprocess.Popen(cmd, cwd=work, env=env, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.DEVNULL, stderr=stderr)
        try:
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline:
                match = re.search(rb"clarp-host listens on 127\.0\.0\.1:(\d+)", log.read_bytes())
                if match:
                    break
                require(process.poll() is None, "fixture Host exited before startup")
                time.sleep(.05)
            else:
                raise AssertionError("fixture Host startup timed out")
            client = Client(int(match[1]), owner)
            check(client.request("/peers"), [], "fixture peers")
            ident = client.request("/server-info")["server_id"]
            require(ident and ident == (relay.host or ident), "unexpected Host identity")
            relay.host = ident
            if not (root / "known").is_file():
                require(all(row["is_janitor"] for row in client.request("/agents/snapshot")["agents"]),
                        "unexpected non-fixture agents")
                (root / "known").write_text(ident)
            else:
                check((root / "known").read_text(), ident, "identity after restart")
            yield client
        finally:
            process.kill()
            process.wait(timeout=15)
            logged = log.read_bytes()
            require(not any(g.encode() in logged for g in relay.grants), "grant leaked to log")
            require(owner.encode() not in logged, "fixture credential leaked to log")


def grant(relay, token, number):
    key = f"pg1.{'a'*64}.{number:016x}.{'c'*64}"
    relay.grants[key] = token
    return key


def assert_cursor(event, latest, read):
    check(event.get("chat_cursor"), dict(latest=latest, read_through=read),
          f"{event.get('type', event.get('kind', 'receipt'))} chat cursor")


class Replica:
    """Reference fold for one simulated client, deliberately independent of popup order."""
    def __init__(self):
        self.rows = {}

    def accept(self, event):
        stamp = event.get("chat_cursor")
        if stamp:
            agent = event["agent_id"]
            previous = self.rows.get(agent, (0, 0))
            self.rows[agent] = tuple(map(max, previous, (stamp["latest"], stamp["read_through"])))

    def count(self, agent):
        latest, seen = self.rows.get(agent, (0, 0))
        return latest - seen

    def badge(self):
        return sum(self.count(a) > 0 for a in self.rows)


def presence(desk, sequence, active):
    accepted = desk.request("/desktop-presence", {
        "instance_id": "deadbeef-0000-4000-8000-000000000001",
        "sequence": sequence, "active": active, "sent_at_ms": int(time.time() * 1000),
    })
    return accepted["accepted"]


def run_devices(host, relay, keys, baseline):
    desktop, phone, tablet = [Client(host.port, key) for key in keys]
    session = host.request("/agents", {"backend": "scripted", "name": "Oak"})["session"]
    second = host.request("/agents", {"backend": "scripted", "name": "Elm"})["session"]
    aid = desktop.row(session)["agent_id"]
    card = {"session": session, "question": "Which?", "title": "Test", "blocks_progress": True, "urgency": "time_sensitive",
            "priority_reason": "Waiting for a synthetic test choice"}
    a, b, c = ("aa" * 32, "bb" * 32, "cc" * 32)
    old, new, rotated = (grant(relay, a, 1), grant(relay, a, 2), grant(relay, b, 3))
    other = grant(relay, c, 4)
    phone.register(a, old)
    phone.register(a, new, "sandbox")
    phone.register(a.upper(), new, "sandbox")
    check(len(phone.live_tokens()), 1, "idempotent registration")
    tablet.register(c, other)
    with contextlib.closing(Stream(desktop)) as live, contextlib.closing(Stream(tablet)) as absent:
        first = desktop.notice(live, session, "a")
        absent.wait(lambda e: e.get("notification_id") == first["notification_id"], "second stream")
        target, _ = relay.accepted.wait(
            lambda x: x[0] in (old, new) and x[1]["payload"].get("notification_id") == first["notification_id"],
            "re-registered phone")
        stale = tablet.row(session)
        env = phone.live_tokens()[0]["environment"]
        if baseline:
            receipt = desktop.mark(session, agent_id=aid, if_latest=0)
            host.request("/agent-mute", {"session": session, "muted": True})
            muted = desktop.notice(live, session, "baseline-muted")
            emit("baseline", reused_old_grant=target == old, registration_environment=env,
                 had_cursor="chat_cursor" in stale, stale_read_accepted=receipt["ok"],
                 muted_badge=muted["badge"], muted_unread=muted["unread"])
            return
        check(env, "sandbox", "updated device environment")
        require(target == new, "new grant ignored")
        assert_cursor(first, 1, 0)
        assert_cursor(stale, 1, 0)
        check(stale["chat_cursor_message_id"], first["source_message_id"], "snapshot source")
        desktop.request("/select", {"session": session, "read": False})
        desktop.request("/select", {"session": session, "read": "false"}, expected=(400,))
        single = phone.request("/agents/" + session)
        assert_cursor(single, 1, 0)
        check(single["chat_cursor_message_id"], first["source_message_id"], "passive focus")
        push = relay.accepted_for(new, "notification_id", first["notification_id"])
        assert_cursor(push, 1, 0)
        turns = desktop.request("/log?session=" + session)["turns"]
        revision = next(m["revision"] for m in turns if m["id"] == first["source_message_id"])
        require(revision > 0, "missing final reply revision")
        for surface in (first, stale, single, push):
            check(surface["chat_cursor_message_revision"], revision, "same closing row")
        emit("reply-revision", sources=4, revision=revision)
        check(push["event_seq"], first["event_seq"], "SSE and APNs alert order")
        require("sound" not in push["aps"], "ordinary reply buzzed")
        require("badge" not in push["aps"], "per-Host total would overwrite a multi-Host badge")
        emit("registration", same_token_grant_replaced=True, environment=env)
    with contextlib.closing(Stream(desktop)) as live:
        request = dict(session=session, agent_id=aid, if_latest=1)
        before = len(relay.accepted.events)
        saved, tag = tablet.request("/agents/snapshot", tagged=True)
        require(tag and saved.get("revision") is not None, "missing roster validators")
        old_row, row_tag = phone.request("/agents/" + session, tagged=True)
        assert_cursor(old_row, 1, 0)
        require(row_tag, "missing single-agent validator")
        receipt = desktop.request("/chat-read", request)
        assert_cursor(receipt, 1, 1)
        pushed = relay.accepted_read(new, receipt, before)
        seen = live.wait(lambda e: e.get("read_through_seq") == receipt["read_through_seq"], "SSE read")
        check(seen["type"], "chat-read", "read event")
        check(receipt["read_through_seq"], first["event_seq"], "observed reply boundary")
        for key in ("agent_id", "order_epoch", "read_through_ms", "read_through_seq", "chat_cursor"):
            check(seen[key], receipt[key], "SSE receipt " + key)
            check(pushed[key], receipt[key], "silent read " + key)
        check(pushed["kind"], "read", "silent read push")
        refreshed, new_tag = tablet.request("/agents/snapshot", tagged=True, headers={"If-None-Match": tag})
        require(new_tag and new_tag != tag, "unchanged snapshot tag after read")
        delta = tablet.request("/agents/snapshot?after_revision=" + str(saved["revision"]))
        for roster in [refreshed, delta]:
            assert_cursor(next(r for r in roster["agents"] if r["session"] == session), 1, 1)
        updated = phone.request("/agents/" + session, headers={"If-None-Match": row_tag})
        assert_cursor(updated, 1, 1)
        require("chat_cursor_message_id" not in updated and "chat_cursor_message_revision" not in updated,
                "retained a read source")
        emit("read-cache", roster=True, single=True, delta=delta["delta"])
        repeated = tablet.request("/chat-read", request)
        check(repeated["read_through_seq"], receipt["read_through_seq"], "duplicate guarded read")
        second_reply = desktop.notice(live, session, "b")
        assert_cursor(second_reply, 2, 1)
        relay.accepted_for(new, "notification_id", second_reply["notification_id"])
        check(sum(t == new and item["payload"].get("read_through_seq") == receipt["read_through_seq"]
                  for t, item in relay.accepted.events), 1, "one silent read for two acknowledgments")
        newer = tablet.row(session)
        assert_cursor(newer, 2, 1)
        for bad in [request, request | {"if_latest": 8}, request | {"agent_id": "other", "if_latest": 2}]:
            check(desktop.request("/chat-read", bad, expected=(409,))["error"],
                  "chat_cursor_changed", "read fence")
        malformed = [{"if_latest": 2}, {"agent_id": aid}, {"agent_id": aid, "if_latest": True},
                     {"agent_id": aid, "if_latest": -1}, {"agent_id": aid, "if_latest": "2"},
                     {"if_agent_id": ""}, {"if_agent_id": None}, {"if_agent_id": True},
                     {"if_agent_id": aid, "agent_id": aid, "if_latest": 2}]
        for bad in malformed:
            desktop.request("/chat-read", {"session": session, **bad}, expected=(400,))
        assert_cursor(tablet.request("/agents/" + session), 2, 1)
        with contextlib.closing(Stream(tablet, first["event_id"])) as resumed:
            require(not resumed.events[0]["truncated"], "valid cursor lost replay")
            replay = resumed.wait(lambda e: e.get("notification_id") == second_reply["notification_id"],
                                  "reconnect replay")
            assert_cursor(replay, 2, 1)
        frames = (stale, seen, replay, pushed, newer, first)
        for order in itertools.permutations(frames):
            client = Replica()
            for frame in order:
                client.accept(frame)
            check((client.count(aid), client.badge()), (1, 1), "snapshot/SSE/push convergence")
        emit("read-race", permutations=720, ordered_read=True, stale_rejections=3, malformed_rejections=len(malformed))
        desktop.request("/select", {"session": session})
        focus = live.wait(lambda e: e["type"] == "agent-focus" and e["session"] == session, "opened")
        assert_cursor(focus, 2, 2)
        require(presence(desktop, 1, True), "desk not accepted")
        desk_reply = desktop.notice(live, second, "at-desk")
        assert_cursor(desk_reply, 1, 0)
        require(not presence(desktop, 1, False), "duplicate presence was accepted")
        # An ordered silent read is a barrier for the earlier desk-suppressed alert.
        desk_clear = desktop.mark(second)
        relay.accepted_read(other, desk_clear)
        require(presence(desktop, 2, False), "desk release not accepted")
        require(not any(row[2]["payload"].get("notification_id") == desk_reply["notification_id"]
                        for row in relay.requests.events), "push while at a desk")
        emit("presence", foreground_alerts=0, read_cleared=True)
        host.request("/agent-mute", {"session": session, "muted": True})
        muted = desktop.notice(live, session, "muted")
        host.request("/agent-mute", {"session": session, "muted": False})
        host.request("/agent-snooze", {"session": session, "snoozed_until": int(time.time()*1000) + 60000})
        quiet = host.request("/decisions", card | {"reference_id": "quiet"},
                             expected=(201,))["artifact"]["decision"]["decision_id"]
        host.request("/decisions/" + quiet + "/withdraw", {"session": session})
        snoozed = desktop.notice(live, session, "snoozed")
        live.wait(lambda e: e.get("kind") == "snooze-changed" and e.get("snoozed_until") is None,
                  "snooze ended")
        helper = host.request("/agents", {"backend": "scripted", "name": "Child", "role": "helper",
                              "parent": session})["session"]
        delegated = desktop.notice(live, helper, "helper")
        for event in [muted, snoozed, delegated]:
            check([event[k] for k in ("alert", "push", "badge", "unread")], [False] * 4,
                  "suppressed event")
        assert_cursor(phone.row(session), 2, 2)
        require(not phone.row(helper).get("chat_cursor"), "helper gained unread")
        require(not any(e["type"] == "user-notification" and e.get("decision_id") == quiet
                        for e in live.events), "snoozed question announced")
        require(not any(item["pushType"] == "alert" and item["payload"].get("decision_id") == quiet
                        for _, _, item, _, _ in relay.requests.events), "snoozed question pushed")
        emit("quiet-chats", muted=0, snoozed=0, helper=0, decision=0)
        phone.register(b, rotated, "sandbox")
        check([r["token_prefix"] for r in phone.live_tokens()], [b[:12]], "retire rotated token")
        latest = desktop.notice(live, session, "after-rotation")
        assert_cursor(latest, 3, 2)
        relay.accepted_for(rotated, "notification_id", latest["notification_id"])
        for blocks, urgency in [(False, "normal"), (True, "normal"), (False, "time_sensitive")]:
            ordinary = card | {"blocks_progress": blocks, "urgency": urgency,
                               "reference_id": "active-" + str(blocks) + urgency}
            question_id = host.request("/decisions", ordinary, expected=(201,))["artifact"]["decision"]["decision_id"]
            notice = relay.accepted_for(rotated, "decision_id", question_id)
            check(notice["aps"]["sound"], "default", "ordinary decision sound")
            check(notice["aps"]["interruption-level"], "active", "ordinary decision priority")
            host.request("/decisions/" + question_id + "/withdraw", {"session": session})
        challenge = host.request("/decisions", card, expected=(201,))["artifact"]["decision"]
        question = relay.accepted_for(rotated, "decision_id", challenge["decision_id"])
        check(question["aps"]["sound"], "default", "decision sound")
        check(question["aps"]["interruption-level"], "time-sensitive", "decision priority")
        check(question["aps"]["category"], "decision-approval", "decision actions")
        require("chat_cursor" not in question, "card counted as a reply")
        start = len(relay.accepted.events)
        host.request("/decisions/" + challenge["decision_id"] + "/withdraw",
                     {"session": session, "expected_revision": challenge["revision"]})
        clear = relay.accepted_for(rotated, "decision_id", challenge["decision_id"], start)
        check(clear["kind"], "read", "targeted card read")
        require(not ({"chat_cursor", "read_through_seq"} & clear.keys()), "card closed whole chat")
        assert_cursor(desktop.row(session), 3, 2)
        final_read = desktop.mark(session)
        relay.accepted_read(other, final_read)
        emit("decision", targeted_read=True, active=3, time_sensitive=1)
        pending = desktop.notice(live, second, "before-restart")
        relay.accepted_for(rotated, "notification_id", pending["notification_id"])
        relay.accepted_for(other, "notification_id", pending["notification_id"])
        return session, second, aid, latest, rotated, other, final_read, pending


def run_delivery(host, relay, keys, state):
    session, second, aid, prior, rotated, other, prior_read, pending = state
    desktop, phone, tablet = [Client(host.port, key) for key in keys]
    # The offline client missed a read and then lost the old SSE buffer in a restart.
    snapshot = tablet.row(session)
    assert_cursor(snapshot, 3, 3)
    with contextlib.closing(Stream(tablet, prior["event_id"])) as stream:
        require(stream.events[0]["truncated"], "restart replay was not marked truncated")
        row = tablet.row(second)
        check(row["chat_cursor_message_id"], pending["source_message_id"], "source after restart")
        check(row["chat_cursor_message_revision"], pending["chat_cursor_message_revision"],
              "closing revision after restart")
        delayed = tablet.mark(second, agent_id=row["agent_id"], if_latest=row["chat_cursor"]["latest"])
        check(delayed["order_epoch"], pending["order_epoch"], "read through prior epoch")
        check(delayed["read_through_seq"], pending["event_seq"], "prior message boundary")
        relay.accepted_read(other, delayed)
        # The auto-read response may itself have been lost in the restart.
        # Retrying it after a new card cannot advance the popup boundary.
        release = threading.Event()
        for recipient in (rotated, other):
            relay.configure(recipient, "needs_you", (200, 200, "", release))
        title = "Which recipient?"
        card = host.request("/decisions", {"session": session, "question": title,
                            "title": title}, expected=(201,))["artifact"]["decision"]
        decision = card["decision_id"]
        try:
            relay.requests.wait(lambda r: r[2]["payload"].get("decision_id") == decision,
                                "first phone received question")
            again = tablet.mark(session, agent_id=aid, if_latest=3)
            check(again, prior_read, "guarded receipt across process restart")
            read = desktop.mark(session)
            require(read["order_epoch"] != again["order_epoch"], "new read in old epoch")
        finally:
            release.set()
        relay.accepted_read(rotated, read)
        relay.accepted_read(other, read)
        hits = [r for r in relay.requests.events if r[2]["payload"].get("decision_id") == decision]
        check(len(hits), 1, "read while first phone was in flight")
        host.request("/decisions/" + decision + "/withdraw", {"session": session})
        emit("held-decision", accepted=1, cancelled=1, replayed_original_receipt=True)
        after = desktop.notice(stream, session, "restart")
        assert_cursor(after, 4, 3)
        require(after["order_epoch"] != prior["order_epoch"], "Host restart did not change popup epoch")
        for frames in itertools.permutations((prior, snapshot, after)):
            replica = Replica()
            for frame in frames:
                replica.accept(frame)
            check((replica.count(aid), replica.badge()), (1, 1), "cursor across process restart")
        emit("restart", retained_read=True, fresh_popup_epoch=True, permutations=6)
        relay.accepted_for(rotated, "notification_id", after["notification_id"])
        relay.accepted_for(other, "notification_id", after["notification_id"])
        # One phone succeeds immediately, the second backs off independently.
        relay.configure(rotated, "reply", (429, 0, "push_rate_limited", None),
                        (503, 0, "push_unconfigured", None))
        retry = desktop.notice(stream, session, "transient")
        key = retry["notification_id"]
        relay.accepted_for(other, "notification_id", key)
        relay.accepted_for(rotated, "notification_id", key)
        hits = [r for r in relay.requests.events if r[2]["payload"].get("notification_id") == key]
        attempts = [r for r in hits if r[1] == rotated]
        check([(r[3], r[4]) for r in attempts], [(429, 0), (503, 0), (200, 200)], "retry results")
        check(len(hits), 4, "successful phone duplicated")
        waits = [right[0] - left[0] for left, right in zip(attempts, attempts[1:])]
        require(min(waits) >= 1.95, "Retry-After or exponential delay shortened")
        require(next(r[0] for r in hits if r[1] == other) < attempts[1][0],
                "backoff blocked successful peer")
        emit("backoff", rejected=2, accepted=2, delays_ms=[round(x*1000) for x in waits])
        release = threading.Event()
        relay.configure(rotated, "reply", (200, 410, "Unregistered", release))
        held = desktop.notice(stream, session, "held")
        relay.requests.wait(lambda r: r[1] == rotated and
                            r[2]["payload"].get("notification_id") == held["notification_id"], "held request")
        replacement = grant(relay, "bb"*32, 5)
        phone.register("bb"*32, replacement, "sandbox")
        release.set()
        relay.accepted_for(other, "notification_id", held["notification_id"])
        barrier = desktop.mark(session)
        relay.accepted_read(other, barrier)
        check(len(phone.live_tokens()), 1, "late 410 disabled replacement")
        new = desktop.notice(stream, session, "replacement")
        relay.accepted_for(replacement, "notification_id", new["notification_id"])
        relay.accepted_for(other, "notification_id", new["notification_id"])
        relay.configure(replacement, "reply", (200, 410, "Unregistered", None))
        dead = desktop.notice(stream, session, "dead")
        relay.accepted_for(other, "notification_id", dead["notification_id"])
        barrier = desktop.mark(session)
        relay.accepted_read(other, barrier)
        check(phone.live_tokens(), [], "dead token survived")
        emit("rotation", stale_410_ignored=True, current_410_disabled=True)
        relay.configure(other, "reply", (0, 0, "", None))
        lost = desktop.notice(stream, second, "ambiguous")
        relay.requests.wait(lambda r: r[2]["payload"].get("notification_id") == lost["notification_id"],
                            "ambiguous send")
        receipt = desktop.mark(second)
        relay.accepted_read(other, receipt)
        check(sum(r[2]["payload"].get("notification_id") == lost["notification_id"]
                  for r in relay.requests.events), 1, "ambiguous send repeated")
        emit("ambiguous", send_attempts=1, acceptance="unknown")
    return other


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--race", choices=("archive", "archive-click", "claims", "epochs", "helpers", "handoff", "portrait", "choices", "grouping",
                                            "actions", "covered", "exchange", "cold-card", "connector-card", "connector-reply", "generations", "atomic-read",
                                            "clear-restart", "android-clear", "card-clear", "card-before", "card-after",
                                            "card-expiry", "card-undo", "card-recover", "card-list", "card-lifetime",
                                            "card-disconnect", "deleted-clear", "replaced-read", "pairing"),
                        help="Run one isolated dispatch regression")
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--multi-host", action="store_true", help="Pair one simulated phone to two Hosts")
    parser.add_argument("--queue-restart", action="store_true", help="Restart behind a held decision push")
    parser.add_argument("--fcm", action="store_true", help="Compare APNs and FCM delivery and recovery")
    parser.add_argument("--mixed-push", action="store_true",
                        help="Require matched APNs and FCM frames for every concurrent read race")
    parser.add_argument("--worker", type=Path, help="Local Worker with the mobile peer or a decision check")
    parser.add_argument("--mobile", type=Path, help="Portable iOS peer for --desktop or signed decision checks")
    parser.add_argument("--desktop", type=Path, help="Optional chat_cursor integration test binary")
    parser.add_argument("--reminders", action="store_true", help="Exercise real 180s hold across restart")
    parser.add_argument("--provider-backoff", action="store_true",
                        help="Also exercise a real 15-minute APNs refusal across restart")
    parser.add_argument("--soak-until", type=int, help="Start fresh timed runs until this Unix timestamp")
    parser.add_argument("--rounds", type=int, default=0)
    parser.add_argument("--seed", type=int, default=246)
    args = parser.parse_args()
    require(Path("/.dockerenv").exists() and os.getuid() != 0, "unprivileged Docker fixture required")
    check({name for _, name in socket.if_nameindex()}, {"lo"}, "only loopback is permitted")
    require(os.statvfs("/").f_flag & os.ST_RDONLY, "fixture root must be read-only")
    if args.mixed_push:
        require(args.rounds >= 2 and not args.baseline, "mixed delivery needs at least two client races")
    signed_decision = args.worker and args.race in ("choices", "grouping", "connector-card")
    if args.worker:
        require(args.worker == Path("/worker") and ((args.mobile and not args.race) or signed_decision),
                "expected a paired client or decision check with the isolated Worker")
    if args.mobile:
        require(args.mobile == Path("/fixture/unread-ios") and (args.desktop or signed_decision)
                and not (args.baseline or args.soak_until or args.rounds or args.reminders
                         or args.provider_backoff or args.fcm or args.multi_host or args.queue_restart),
                "expected a paired desktop or signed decision check with the mobile peer")
    if args.multi_host:
        require(not (args.fcm or args.queue_restart or args.baseline), "isolated two-Host comparison only")
    if args.race:
        require(not (args.multi_host or args.fcm or args.queue_restart or args.baseline), "one race only")
    archive_click = args.race == "archive-click"
    if archive_click:
        require(args.desktop and not args.mobile, "archive-click needs the paired desktop Engine")
    if args.multi_host or args.fcm or args.queue_restart or args.race:
        require(not (args.soak_until or (args.desktop and not archive_click) or args.rounds
                     or args.reminders or args.provider_backoff),
                "use one specialized fixture at a time")
    if args.soak_until is not None:
        require(not args.baseline and args.soak_until > time.time(), "soak needs a candidate and future end")
        if not args.reminders:
            args.provider_backoff = True
    args.reminders = args.reminders or args.provider_backoff
    binary = args.binary.resolve()
    emit("fixture", transport="loopback", binary=hashlib.sha256(binary.read_bytes()).hexdigest())
    cycle = 0
    began = time.monotonic()
    while True:
        cycle += 1
        emit("cycle", cycle=cycle, seed=args.seed, start_utc=time.strftime("%FT%TZ", time.gmtime()))
        run_once(args, binary)
        if not args.soak_until or time.time() >= args.soak_until:
            break
        args.seed += 1
    emit("finished", cycles=cycle, elapsed_s=round(time.monotonic() - began, 2),
         end_utc=time.strftime("%FT%TZ", time.gmtime()))


def run_once(args, binary):
    from unread_push_clients import exercise_coordination, paired_engine, stress, two_hosts
    if args.worker:
        from unread_push_clients import signed_decisions, signed_clients
        if args.race:
            return signed_decisions(binary, args.worker, args.race, args.mobile)
        return signed_clients(binary, args.desktop.resolve(), args.mobile.resolve(), args.worker)
    if args.multi_host:
        return two_hosts(binary)
    if args.reminders:
        from unread_push_delays import arm_reminders, check_reminders
    with tempfile.TemporaryDirectory() as tmp, Relay() as relay:
        root, owner = Path(tmp), secrets.token_hex(24)
        worker = threading.Thread(target=relay.serve_forever, daemon=True)
        worker.start()
        try:
            if args.mobile:
                with launch(binary, root, owner, relay) as host:
                    keys = [host.pair(name) for name in ("Desktop", "Phone", "Tablet")]
                    phone = Client(host.port, keys[1])
                    target = grant(relay, "aa"*32, 1)
                    phone.register("aa"*32, target)
                    paired_engine(args.desktop.resolve(), host, relay, target, keys, args.mobile.resolve())
                    emit("mobile-complete", distinct_alerts=relay.check_unique())
                return
            if args.race:
                if args.race == "archive-click":
                    from unread_push_clients import paired_archive
                    with launch(binary, root, owner, relay) as host:
                        return paired_archive(args.desktop.resolve(), host, relay)
                from unread_push_delays import (archive_recovery, epoch_retries, helper_snooze, store_recovery,
                                                covered_refusal, cold_card, connector_card, intervening_restarts,
                                                read_transaction, clear_restart, card_clear_restart, interrupted_action,
                                                interrupted_undo, card_expiry, personal_approvals, card_lifetime,
                                                disconnected_withdrawal)
                from unread_push_fcm import (choice_budget, clear_restart as android_clear, deleted_clear, exchange_race,
                                             grouping_budget, portrait_budget, replaced_read, transport_handoff)
                from unread_push_clients import notification_actions, pairing_claim
                races = {"exchange": exchange_race, "choices": choice_budget, "covered": covered_refusal, "cold-card": cold_card,
                         "connector-card": connector_card, "card-expiry": card_expiry,
                         "connector-reply": lambda *parts: connector_card(*parts, with_reply=True),
                         "card-before": lambda *args: interrupted_action(*args, after=False),
                         "card-after": lambda *args: interrupted_action(*args, after=True),
                         "card-recover": lambda *args: interrupted_action(*args, after=True, fail_recovery=True),
                         "card-undo": interrupted_undo, "card-list": personal_approvals,
                         "card-lifetime": card_lifetime,
                         "card-disconnect": disconnected_withdrawal,
                         "actions": notification_actions, "pairing": pairing_claim, "generations": intervening_restarts,
                         "archive": archive_recovery, "epochs": epoch_retries, "claims": store_recovery,
                         "atomic-read": read_transaction, "clear-restart": clear_restart, "android-clear": android_clear,
                         "card-clear": card_clear_restart, "deleted-clear": deleted_clear, "replaced-read": replaced_read,
                         "helpers": helper_snooze, "portrait": portrait_budget, "handoff": transport_handoff,
                         "grouping": grouping_budget}
                return races[args.race](binary, root, owner, relay)
            if args.queue_restart:
                from unread_push_delays import queued_decisions
                if args.fcm:
                    from unread_push_fcm import queued_decisions
                return queued_decisions(binary, root, owner, relay, args.baseline)
            if args.fcm:
                from unread_push_fcm import Fcm, compare
                with Fcm(relay) as fcm, launch(binary, root, owner, relay) as host:
                    keys = [host.pair(name) for name in ("Desktop", "Phone", "Android")]
                    compare(host, relay, keys, fcm, args.baseline)
                emit("android-complete", alerts=relay.check_unique(), fcm_attempts=len(fcm.calls.events))
                return
            with launch(binary, root, owner, relay) as host:
                keys = [host.pair(name) for name in ("Desktop", "Phone", "Tablet")]
                state = run_devices(host, relay, keys, args.baseline)
            if not args.baseline:
                with contextlib.ExitStack() as stack:
                    fcm = None
                    if args.mixed_push:
                        from unread_push_fcm import Fcm
                        fcm = stack.enter_context(Fcm(relay))
                    host = stack.enter_context(launch(binary, root, owner, relay))
                    target = run_delivery(host, relay, keys, state)
                    with contextlib.closing(Stream(host)) as stream:
                        exercise_coordination(host, stream, relay, target, root, state[0])
                    if args.desktop:
                        paired_engine(args.desktop.resolve(), host, relay, target, keys)
                    if args.rounds:
                        stress(host, keys, relay, target, state[:2], args.rounds, args.seed, fcm)
                    if args.reminders:
                        held = arm_reminders(host, root, relay, target, keys, *state[:2],
                                             args.provider_backoff)
                if args.reminders:
                    with launch(binary, root, owner, relay) as host:
                        check_reminders(host, relay, target, held, *state[:2])
            emit("complete", baseline=args.baseline, unique_alerts=relay.check_unique(),
                 silent=sum(item["pushType"] == "background" for _, item in relay.accepted.events),
                 attempts=len(relay.requests.events), host_processes=1 if args.baseline else 2 + int(args.reminders))
        finally:
            relay.shutdown()
            worker.join(5)


if __name__ == "__main__":
    # Isolated Python excludes the script directory. Load only the same
    # read-only fixture files as the launcher, never the working directory.
    import sys
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    sys.modules["unread_push_loopback"] = sys.modules[__name__]
    main()
