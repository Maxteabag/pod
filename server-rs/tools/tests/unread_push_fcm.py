"""Loopback token exchange and FCM HTTP v1 peer for the three-device lab."""
import collections
import contextlib
import json
import shutil
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from unread_push_loopback import Client, History, Stream, check, emit, grant, require


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, value, wait=None):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        if wait is not None:
            self.send_header("Retry-After", str(wait))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        try:
            self.handle_post()
        except Exception as error:
            self.server.errors.append(type(error).__name__)
            self.send_error(500)

    def handle_post(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/token":
            require(b"&assertion=" in body, "unsigned exchange")
            self.server.exchanges += 1
            self.reply(200, {"access_token": "stand-in", "expires_in": 3600})
            return
        check(self.path, "/v1/projects/sample/messages:send", "unexpected FCM route")
        check(self.headers["Authorization"], "Bearer stand-in", "unexpected credential")
        message = json.loads(body)["message"]
        token = message["token"]
        require(token in self.server.phones, "unregistered fixture device")
        data = message["data"]
        check(data["server_instance_id"], self.server.relay.host, "FCM identity")
        require(all(isinstance(v, str) for v in data.values()), "non-string data field")
        require("notification" not in message, "app cannot suppress system alert")
        silent = data.get("kind") in ("read", "sync")
        check(message["android"]["priority"], "NORMAL" if silent else "HIGH", "FCM priority")
        key = (token, data.get("event", data.get("kind")))
        rules = self.server.responses.get(key)
        status, wait = rules.popleft() if rules else (200, None)
        self.server.calls.record((time.monotonic(), token, data, status))
        if status == 0:
            if isinstance(wait, threading.Event):
                require(wait.wait(30), "FCM response held beyond restart")
            # The peer accepted a complete frame but lost the acknowledgement.
            self.close_connection = True
        elif status == 200:
            self.reply(status, {"name": "projects/sample/messages/1"})
        else:
            code = {401: "UNAUTHENTICATED", 429: "QUOTA_EXCEEDED", 503: "UNAVAILABLE",
                    404: "UNREGISTERED"}[status]
            self.reply(status, {"error": {"code": status, "status": code,
                                          "details": [{"errorCode": code}]}}, wait)


class Fcm(ThreadingHTTPServer):
    def __init__(self, relay):
        super().__init__(("127.0.0.1", 0), Handler)
        self.relay = relay
        self.calls = History()
        self.exchanges = 0
        self.responses = {}
        self.errors = []
        self.phones = set()
        self.worker = threading.Thread(target=self.serve_forever, daemon=True)

    def __enter__(self):
        self.relay.fcm = self
        self.worker.start()
        return self

    def __exit__(self, *_):
        self.shutdown()
        self.worker.join(5)
        self.server_close()
        del self.relay.fcm
        check(self.errors, [], "FCM fixture errors")

    def prepare(self, root, cmd, env):
        pem = root / "android.json"
        if not pem.exists():
            if shutil.which("openssl"):
                generate = ["openssl", "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048"]
            else:
                generate = ["node", "-e",
                            "process.stdout.write(require('node:crypto').generateKeyPairSync('rsa',"
                            "{modulusLength:2048,privateKeyEncoding:{type:'pkcs8',format:'pem'}}).privateKey)"]
            key = subprocess.check_output(generate, stderr=subprocess.DEVNULL, text=True)
            pem.write_text(json.dumps(dict(type="service_account", project_id="sample",
                                           client_email="sender@example.invalid", private_key_id="fixture",
                                           private_key=key)))
            pem.chmod(0o600)
        settings = root / "push.toml"
        settings.write_text(f"[fcm]\nservice_account='{pem}'\n")
        cmd.extend(["--push-keys", settings])
        env["CLARP_FCM_ENDPOINT"] = f"http://127.0.0.1:{self.server_port}"

    def register(self, client, token):
        self.phones.add(token)
        client.request("/devices", {"token": token, "platform": "android", "provider": "fcm"})

    def configure(self, token, event, *rules):
        self.responses[token, event] = collections.deque(rules)

    def wait(self, token, event, status=200, timeout=40):
        if "read_through_seq" in event:
            keys = ("session", "agent_id", "order_epoch", "read_through_seq")
        else:
            keys = ("notification_id",)
        values = tuple(str(event[k]) for k in keys)
        return self.calls.wait(lambda r: r[1] == token and r[3] == status
                               and tuple(r[2].get(k) for k in keys) == values,
                               "Android " + keys[-1], timeout=timeout)


def compare(host, relay, keys, fcm, baseline):
    desk, phone, android = [Client(host.port, key) for key in keys]
    session = host.request("/agents", {"backend": "scripted", "name": "Maple"})["session"]
    apple = grant(relay, "aa"*32, 1)
    phone.register("aa"*32, apple)
    token = "fixture-android-phone-001"
    fcm.register(android, token)
    with contextlib.closing(Stream(desk)) as live:
        first = desk.notice(live, session, "both")
        ios = relay.accepted_for(apple, "notification_id", first["notification_id"])
        _, _, data, _ = fcm.wait(token, first)
        check(json.loads(data["chat_cursor"]), ios["chat_cursor"], "alert cursor")
        for key in ["session", "agent_id", "event_seq", "order_epoch", "message_id"]:
            check(data[key], str(ios[key]), "alert " + key)
        if not baseline:
            check(data["chat_cursor_message_revision"], str(first["chat_cursor_message_revision"]),
                  "Android closing revision")
        read = desk.mark(session)
        ios = relay.accepted_read(apple, read)
        _, _, data, _ = fcm.wait(token, read)
        check(json.loads(data["chat_cursor"]), ios["chat_cursor"], "silent cursor")
        emit("android-wire", notification=True, silent=True, string_data=True)

        fcm.configure(token, "reply", (0, None))
        lost = desk.notice(live, session, "lost-ack")
        fcm.wait(token, lost, 0)
        relay.accepted_for(apple, "notification_id", lost["notification_id"])
        # The next read crosses the same Android conversation lane.
        fcm.wait(token, desk.mark(session))
        attempts = [r for r in fcm.calls.events if r[2].get("notification_id") == lost["notification_id"]]
        emit("android-ambiguous", attempts=len(attempts))
        if baseline:
            return
        check(len(attempts), 1, "lost ACK duplicated Android alert")

        fcm.configure(token, "reply", (429, 12))
        throttled = desk.notice(live, session, "throttled")
        refused = fcm.wait(token, throttled, 429)
        relay.accepted_for(apple, "notification_id", throttled["notification_id"])
        new = "fixture-android-phone-002"
        fcm.register(android, new)
        retry = fcm.wait(new, throttled)
        require(retry[0] - refused[0] >= 11.95, "Android retry was early")
        check(sum(r[2].get("notification_id") == throttled["notification_id"] for r in fcm.calls.events),
              2, "extra Android delivery")
        emit("android-quota", delay_ms=round((retry[0]-refused[0])*1000), rotated=True)

        fcm.configure(new, "reply", (503, 12))
        cancelled = desk.notice(live, session, "cancel")
        rejected = fcm.wait(new, cancelled, 503)
        cleared = fcm.wait(new, desk.mark(session))
        require(cleared[0] - rejected[0] < 12, "a refused alert stalled a later clear")
        before = fcm.exchanges
        fcm.configure(new, "reply", (401, None))
        renewed = desk.notice(live, session, "reauthorize")
        fcm.wait(new, renewed)
        check(fcm.exchanges, before+1, "token refreshed once")
        # A known later retry supplies the deadline for the cancelled one.
        fcm.configure(new, "reply", (503, 15))
        later = desk.notice(live, session, "later")
        fcm.wait(new, later)
        check(sum(r[2].get("notification_id") == cancelled["notification_id"] for r in fcm.calls.events),
              1, "a read could not cancel the Android retry")
        failure_rows(host, desk, live, relay, apple, fcm, new)
        fcm.configure(new, "reply", (404, None))
        dead = desk.notice(live, session, "unregistered")
        fcm.wait(new, dead, 404)
        deadline = time.monotonic() + 30
        while android.live_tokens():
            require(time.monotonic() < deadline, "dead FCM registration survived")
            time.sleep(.05)
        emit("android-recovery", early_silent_read=True, cancelled_retries=1,
             refreshed_credentials=1, removed_dead_tokens=1)


def failure_rows(host, desk, live, relay, apple, fcm, token):
    """The failure row counts as the visible reply. Retry still names the prompt."""
    with tempfile.TemporaryDirectory() as folder:
        session = host.request("/agents", {"name": "Birch", "backend": "scripted", "cwd": folder})["session"]
    for number in (1, 2):
        enabled = number == 1
        if not enabled:
            host.request("/notification-settings", {"events": {"failed": False}})
        event = desk.notice(live, session, f"fail-{number}")
        check(event["event"], "failed", "missing temporary folder")
        check(event["type"], "user-notification" if enabled else "chat-unread", "failure alert switch")
        check(event["chat_cursor"], {"latest": number, "read_through": number - 1}, "failure cursor")
        marker = event["chat_cursor_message_id"]
        row = next(t for t in desk.request("/log?session=" + session)["turns"] if t["id"] == marker)
        require(row.get("error") and marker != event["cause_message_id"], "failure notice must differ from prompt")
        for surface in [event, desk.row(session)]:
            check(surface["chat_cursor_message_id"], marker, "failure row")
            check(surface["chat_cursor_message_revision"], row["revision"], "failure revision")
        if enabled:
            ios = relay.accepted_for(apple, "notification_id", event["notification_id"])
            _, _, android, _ = fcm.wait(token, event)
            for surface in (ios, android):
                check(surface["message_id"], event["cause_message_id"], "retry action")
                check(surface["chat_cursor_message_id"], marker, "read target")
                check(int(surface["chat_cursor_message_revision"]), row["revision"], "failure push revision")
        cleared = desk.mark(session, agent_id=event["agent_id"], if_latest=number)
        fcm.wait(token, cleared)
        relay.accepted_read(apple, cleared)
    require(not any(call[2].get("notification_id") == event["notification_id"] for call in fcm.calls.events),
            "switched-off failure sent to Android")
    require(not any(item["payload"].get("notification_id") == event["notification_id"]
                    for _, _, item, _, _ in relay.requests.events), "switched-off failure sent to APNs")
    emit("failure-rows", displayed=2, alerts=1, silent=1, retry_names_prompt=True)

def queued_decisions(binary, root, owner, relay, baseline):
    """A blocked Android chat lane must keep its later question durable."""
    from unread_push_loopback import launch
    from unread_push_delays import ask, expected_alert
    release = threading.Event()
    with Fcm(relay) as fcm:
        token = "fixture-android-phone-001"
        try:
            with launch(binary, root, owner, relay) as host:
                _, phone, android = [Client(host.port, host.pair(n)) for n in ("Desktop", "Phone", "Android")]
                apple = grant(relay, "aa"*32, 1)
                phone.register("aa"*32, apple)
                fcm.register(android, token)
                session = host.request("/agents", {"backend": "scripted", "name": "Holly"})["session"]
                fcm.configure(token, "needs_you", (0, release))
                first = ask(host, session, "held-android")
                fcm.wait(token, {"notification_id": "decision-"+first}, 0)
                expected_alert(relay, apple, first, 20)
                second = ask(host, session, "queued-android")
                expected_alert(relay, apple, second, 20)
                require(not any(c[2].get("decision_id") == second for c in fcm.calls.events),
                        "Android lane did not hold the later card")
        finally:
            release.set()
        with launch(binary, root, owner, relay) as host:
            if not baseline:
                fcm.wait(token, {"notification_id": "decision-"+second})
            marker = ask(host, session, "android-barrier")
            expected_alert(relay, apple, marker, 40)
            fcm.wait(token, {"notification_id": "decision-"+marker})
            ids = [c[2].get("decision_id") for c in fcm.calls.events]
            check(ids.count(first), 1, "unknown Android submission repeated")
            emit("android-queue", unknown_attempts=ids.count(first), recovered=ids.count(second),
                 apple_accepted=relay.check_unique())
            if not baseline:
                check(ids.count(second), 1, "queued decision after Android restart")
