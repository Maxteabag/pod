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
            if self.server.exchange_hold:
                started, release = self.server.exchange_hold
                self.server.exchange_hold = None
                started.set()
                require(release.wait(9), "fixture did not release the access token")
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
        rules = self.server.responses.get((*key, data.get("session"))) or self.server.responses.get(key)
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
        self.exchange_hold = None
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

    def configure(self, token, event, *rules, session=None):
        key = (token, event) if session is None else (token, event, session)
        self.responses[key] = collections.deque(rules)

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


def transport_handoff(binary, root, owner, relay):
    """Hold one provider while the other advances, then rotate a queued recipient."""
    from unread_push_loopback import launch
    with Fcm(relay) as fcm, launch(binary, root, owner, relay) as host, contextlib.closing(Stream(host)) as live:
        desk, phone, android = [Client(host.port, host.pair(n)) for n in ("Desktop", "Phone", "Android")]
        apple = grant(relay, "a"*64, 1)
        phone.register("a"*64, apple)
        token, fresh, stranger = ("android-fixture-device-" + str(n) for n in range(3))
        fcm.register(android, token)
        slow, urgent = [host.request("/agents", {"name": n, "backend": "scripted"})["session"]
                        for n in ("Slow", "Urgent")]
        held = threading.Event()
        relay.configure(apple, "reply", (200, 200, "", held))
        try:
            notice = desk.notice(live, slow, "slow-apple")
            relay.requests.wait(lambda r: r[2]["payload"].get("notification_id") == notice["notification_id"],
                                "Apple response held")
            expires = int(time.time()*1000) + 5000
            card = host.request("/decisions", {"session": urgent, "question": "Choose?", "blocks_progress": True,
                                "title": "Prompt", "urgency": "time_sensitive", "priority_reason": "Synthetic test",
                                "expires_at": expires}, expected=(201,))["artifact"]["decision"]["decision_id"]
            ordinary = host.request("/decisions", {"session": urgent, "question": "Later?", "title": "Control",
                                    "expires_at": expires}, expected=(201,))["artifact"]["decision"]["decision_id"]
            # Keep the Apple request unanswered through the question's
            # entire lifetime, even if the Android response is immediate.
            with fcm.calls.condition:
                while (remaining := (expires + 100)/1000 - time.time()) > 0:
                    fcm.calls.condition.wait(remaining)
            before = list(fcm.calls.events)
            # An expiry can also send a silent, targeted dismissal during
            # this observation. Only visible alerts count as deliveries.
            alerts = [data for _, target, data, status in before
                      if target == token and status == 200 and data.get("kind") == "user-notification"]
            urgent_count = sum(data.get("decision_id") == card for data in alerts)
            reply_count = sum(data.get("notification_id") == notice["notification_id"] for data in alerts)
            apple_count = sum(item["payload"].get("decision_id") == card and item["pushType"] == "alert"
                              for _, item in relay.accepted.events)
            ordinary_count = sum(data.get("decision_id") == ordinary for data in alerts)
            emit("provider-independence", while_apple_blocked=True, android_priority=urgent_count,
                 android_replies=reply_count, apple_priority=apple_count, android_normal=ordinary_count,
                 lifetime_ms=5000)
        finally:
            held.set()
        relay.accepted_for(apple, "notification_id", notice["notification_id"])
        fcm.wait(token, notice)
        for decision in (card, ordinary):
            fcm.calls.wait(lambda row: row[1] == token and row[2].get("kind") == "read"
                           and row[2].get("decision_id") == decision and row[3] == 200, "Android expiry")
        # Now block an Android response, admit a clear followed by a reply
        # to the same chat, then rotate this pairing before the lane drains.
        release = threading.Event()
        # An expired question can prompt its own scripted reply. Only hold
        # the selected lane and prove an intervening reply cannot take it.
        fcm.configure(token, "reply", (0, release), session=slow)
        try:
            other = desk.notice(live, urgent, "other-conversation")
            fcm.wait(token, other)
            waiting = desk.notice(live, slow, "paused-android")
            fcm.wait(token, waiting, 0)
            check([data.get("notification_id") for _, address, data, status in fcm.calls.events
                   if address == token and status == 0], [waiting["notification_id"]], "exact held reply")
            emit("handoff-interleaving", unrelated_delivered=True, selected_held=True)
            read = desk.mark(slow)
            relay.accepted_read(apple, read)
            later = desk.notice(live, slow, "after-read")
            relay.accepted_for(apple, "notification_id", later["notification_id"])
            # The Apple FIFO and the independent FCM conversation both
            # cross a barrier before the registration changes.
            other = host.request("/agents", {"name": "Other", "backend": "scripted"})["session"]
            marker = desk.mark(other)
            relay.accepted_read(apple, marker)
            fcm.wait(token, marker)
            fcm.register(android, fresh)
            fcm.register(Client(host.port, host.pair("Stranger")), stranger)
        finally:
            release.set()
        last = desk.notice(live, slow, "handoff-barrier")
        fcm.wait(fresh, last)
        fcm.wait(stranger, last)
        relay.accepted_for(apple, "notification_id", last["notification_id"])
        actions = [(address, data.get("kind")) for _, address, data, _ in fcm.calls.events
                   if data.get("notification_id") == later["notification_id"] or
                   (data.get("kind") == "read" and data.get("session") == slow
                    and data.get("read_through_seq") == str(read["read_through_seq"]))]
        emit("lane-rotation", new_address=sum(t == fresh for t, _ in actions),
             wrong_pairing=sum(t != fresh for t, _ in actions), order=[kind for _, kind in actions])
        check(actions, [(fresh, "read"), (fresh, "user-notification")], "only the rotated Android pairing")
        for decision in (card, ordinary):
            frames = [data for _, _, data, status in fcm.calls.events
                      if status == 200 and data.get("decision_id") == decision]
            check([data.get("kind") for data in frames], ["user-notification", "read"],
                  "one Android alert followed by one expiry")
            require(not ({"chat_cursor", "read_through_seq"} & frames[1].keys()), "expiry cleared a chat")
        emit("handoff-expiry", alerts=2, dismissals=2, duplicate_alerts=0)
        check((urgent_count, reply_count, ordinary_count), (1, 1, 1), "Apple must not block Android")
        check(apple_count, 1, "expiring question stalled behind an ordinary Apple response")
        check(sum(r[2]["payload"].get("decision_id") == card and r[2]["pushType"] == "alert"
                  for r in relay.requests.events), 1, "expired card pushed again after release")
        require(not any(r[2]["payload"].get("decision_id") == ordinary and r[2]["pushType"] == "alert"
                        for r in relay.requests.events), "expired ordinary card pushed after release")
        relay.check_unique()


def portrait_budget(binary, root, owner, relay):
    """Use an oversized optional portrait URL and compare both final wire formats."""
    from unread_push_loopback import launch
    from unread_push_delays import ask
    pictures = root / "static" / "avatars"
    pictures.mkdir(parents=True)
    (pictures / "portrait.png").write_bytes(b"fixture thumbnail")
    with Fcm(relay) as fcm, launch(binary, root, owner, relay) as host:
        phone, android = [Client(host.port, host.pair(n)) for n in ("Phone", "Android")]
        grant_key = grant(relay, "a"*64, 1)
        token = "android-fixture-portrait-1"
        fcm.phones.add(token)
        session = host.request("/agents", {"name": "Portrait", "backend": "scripted"})["session"]
        for index, path in enumerate(("small", "p"*8192)):
            base = "https://portrait.invalid/" + path
            phone.request("/devices", {"platform": "ios", "token": "a"*64, "push_grant": grant_key, "base_url": base})
            android.request("/devices", {"platform": "android", "provider": "fcm", "token": token, "base_url": base})
            card = ask(host, session, f"portrait-{index}")
            apple = relay.accepted_for(grant_key, "decision_id", card)
            # A same-conversation FIFO clear follows the card on both paths.
            # Wait for provider admission before clearing a still-pending question.
            with fcm.calls.condition:
                fcm.calls.condition.wait_for(lambda: any(c[2].get("decision_id") == card
                                                        for c in fcm.calls.events), 10)
            hits = [c[2] for c in fcm.calls.events if c[2].get("decision_id") == card]
            emit("portrait-budget", base_size=len(base), android=len(hits),
                 apple_avatar="avatar_url" in apple, android_avatar=bool(hits and "avatar_url" in hits[0]))
            check(len(hits), 1, "oversized portrait dropped Android decision")
            data = hits[0]
            for payload in (apple, data):
                check("avatar_url" in payload, index == 0, "retain only a fitting portrait")
                require(len(json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode()) <= 4096,
                        "provider budget exceeded")
            for key in ["server_instance_id", "agent_id", "decision_id", "artifact_id", "revision", "response_type"]:
                check(data[key], str(apple[key]), "same decision " + key)
            check(json.loads(data["options"]), apple["options"], "complete button labels")
        relay.check_unique()


def budget_phones(host, relay, fcm, signed):
    phone, android = [Client(host.port, host.pair(n)) for n in ("Phone", "Android")]
    key = relay.target if signed else grant(relay, "a" * 64, 1)
    phone.register("a" * 64, key, "sandbox")
    token = "android-fixture-options"
    fcm.register(android, token)
    return key, token


def choice_budget(binary, root, owner, relay, signed=False):
    """A long body must give way before any of the three complete answers."""
    from unread_push_loopback import launch

    def size(data):
        return len(json.dumps(data, ensure_ascii=False, separators=(",", ":")).encode())

    with Fcm(relay) as fcm, launch(binary, root, owner, relay) as host:
        key, token = budget_phones(host, relay, fcm, signed)
        session = host.request("/agents", {"name": "Orchard", "backend": "scripted"})["session"]
        options = [{"id": f"option-{i}", "label": f"{i + 1}. " + icon * 190}
                   for i, icon in enumerate(("🥭", "🍏", "🍒"))]
        for n, suffix in enumerate(("", "🌳" * 430 + '"\n\\' * 15)):
            question = "Which row should we plant? " + suffix
            card = host.request("/decisions", {
                "session": session, "title": "Orchard", "response_type": "single_choice",
                "question": question, "options": options, "reference_id": f"choice-{n}",
                "urgency": "time_sensitive", "blocks_progress": True,
                "priority_reason": "Waiting for an answer on the disposable Host"
            }, expected=(201,))["artifact"]["decision"]["decision_id"]
            apple = relay.accepted_for(key, "decision_id", card)
            data = fcm.wait(token, apple)[2]
            aps = apple["aps"]
            check(aps["interruption-level"], "time-sensitive", "signed Apple urgency")
            check(data["interruption_level"], "time-sensitive", "Android urgency")
            emit("choice-budget", long=bool(suffix), apple_bytes=size(apple), android_bytes=size(data),
                 apple_buttons=len(apple.get("options", [])),
                 android_buttons=len(json.loads(data.get("options", "[]"))))
            for payload in (apple, data):
                require(size(payload) <= 4096, "decision over budget")
            for name in ("server_instance_id", "session", "agent_id", "artifact_id", "decision_id",
                         "revision", "order_epoch", "event_seq"):
                check(data[name], str(apple[name]), "choice identity " + name)
            for body in (aps["alert"]["body"], data["body"]):
                if suffix:
                    require(body.endswith("…") and question.startswith(body[:-1])
                            and body.startswith("Which row"), "safe visible prefix")
                else:
                    check(body, question.strip(), "short preview stays intact")
            for payload in (aps, data):
                check(payload.get("category"), "decision-choice-3", "question buttons")
            check(apple.get("options"), options, "original Apple choices")
            check(json.loads(data["options"]), options, "original Android choices")
        check(relay.check_unique(), 2, "one alert per decision")
        check(len([r for r in fcm.calls.events if r[2].get("event") == "needs_you"]), 2, "FCM copies")


def grouping_budget(binary, root, owner, relay, signed=False):
    """A second copy of the session name is optional. The route itself is exact."""
    from unread_push_loopback import launch
    with Fcm(relay) as fcm, launch(binary, root, owner, relay) as host:
        key, token = budget_phones(host, relay, fcm, signed)
        results = []
        for width, name in ((250, "Plum"), (700, "Pear")):
            session = "界" * width
            agent = host.request("/agents", {"name": name, "session": session, "backend": "scripted"})
            check(agent["session"], session, "Host accepted the complete explicit session")
            body = {"session": session, "title": "Fruit", "question": "Which?",
                    "reference_id": name, "urgency": "time_sensitive", "blocks_progress": True,
                    "priority_reason": "Local test"}
            if width == 250:
                body["response_type"] = "single_choice"
                body["options"] = [{"id": letter, "label": icon * 200}
                                   for letter, icon in zip("abc", ("🥭", "🍏", "🍒"))]
            card = host.request("/decisions", body, expected=(201,))["artifact"]["decision"]["decision_id"]
            apple = relay.accepted_for(key, "decision_id", card)
            check(apple["session"], session, "Apple route")
            require("thread-id" not in apple["aps"], "oversized Apple grouping field")
            with fcm.calls.condition:
                fcm.calls.condition.wait_for(lambda: any(r[2].get("decision_id") == card
                                                        for r in fcm.calls.events), 20)
            sent = [r[2] for r in fcm.calls.events if r[2].get("decision_id") == card]
            data = sent[0] if sent else {}
            emit("grouping-budget", session_bytes=len(session.encode()), android=len(sent),
                 apple_buttons=len(apple["options"]), android_buttons=len(json.loads(data.get("options", "[]"))),
                 duplicate_session="thread_id" in data)
            results.append((apple, sent))
        for apple, sent in results:
            check(len(sent), 1, "Android accepted each critical decision once")
            data = sent[0]
            check(apple["aps"]["interruption-level"], "time-sensitive", "Apple urgency")
            check(data["interruption_level"], "time-sensitive", "Android urgency")
            for field in ("session", "agent_id", "server_instance_id", "decision_id", "artifact_id", "revision"):
                check(data[field], str(apple[field]), "same destination " + field)
            require("thread_id" not in data, "redundant Android grouping field exceeded the budget")
            check(json.loads(data["options"]), apple["options"], "all Apple and Android choices")
            check(data["category"], apple["aps"]["category"], "action category")
            check(data["body"], "Which?", "the question text")
            require(len(json.dumps(data, ensure_ascii=False, separators=(",", ":")).encode()) <= 4096,
                    "Android over budget")
        check(relay.check_unique(), 2, "exact Apple delivery count")


def exchange_race(binary, root, owner, relay):
    """Pause the initial authorization and each 401 refresh before the next provider frame."""
    from unread_push_loopback import launch
    from unread_push_delays import ask, withdraw
    with Fcm(relay) as fcm, launch(binary, root, owner, relay) as host, contextlib.closing(Stream(host)) as live:
        desk, android = [Client(host.port, host.pair(n)) for n in ("Desktop", "Phone")]
        session = host.request("/agents", {"backend": "scripted", "name": "Spruce"})["session"]
        tokens = [f"exchange-android-token-{n}" for n in range(4)]
        fcm.register(android, tokens[0])

        def accepted(notice):
            return [r[1] for r in fcm.calls.events if r[3] == 200 and
                    r[2].get("notification_id") == notice["notification_id"]]

        def hold(event, token, issue, during):
            if token is not None:
                fcm.configure(token, event, (401, None))
            start, release = threading.Event(), threading.Event()
            fcm.exchange_hold = (start, release)
            try:
                record = issue()
                require(start.wait(20), "token exchange did not start")
                during()
            finally:
                release.set()
            return record

        rotation = []
        for index in (0, 1):
            alert = hold("reply", None if index == 0 else tokens[index],
                         lambda: desk.notice(live, session, f"rotate-{index}"),
                         lambda: fcm.register(android, tokens[index+1]))
            # Ordered read receipts are barriers for chat delivery. A healthy
            # new registration must also receive the next ordinary reply.
            barrier = desk.notice(live, session, f"barrier-{index}")
            fcm.wait(tokens[index+1], barrier)
            rotation.append(accepted(alert) == [tokens[index+1]])
        current = tokens[2]
        read = []
        alert = hold("reply", current, lambda: desk.notice(live, session, "covered"),
                     lambda: read.append(desk.mark(session)))
        fcm.wait(current, read[0])
        covered = len(accepted(alert))
        question = []
        def issue():
            card = ask(host, session, "withdraw-during-auth")
            question.append(card)
            return {"notification_id": "decision-" + card}
        dismissed = hold("needs_you", current, issue, lambda: withdraw(host, session, question[0]))
        fcm.wait(current, desk.mark(session))
        withdrew = len(accepted(dismissed))
        host.request("/notification-settings", {"events": {"helper_report": True}})
        maker = host.request("/agents", {"backend": "scripted", "name": "Parent"})["session"]
        child = host.request("/agents", {"backend": "scripted", "name": "Helper",
                                        "parent": maker, "role": "helper"})["session"]

        def report():
            host.request("/send", {"session": maker, "sender": child, "origin": "agent",
                                   "text": "Report", "client_msg_id": "helper-auth"})
            return live.wait(lambda e: e.get("helper_session") == child and e.get("event") == "helper_report",
                             "report before the FCM refresh")

        def snooze():
            host.request("/agent-snooze", {"session": maker, "snoozed_until": int(time.time()*1000)+60000})

        pending = hold("helper_report", current, report, snooze)
        fcm.wait(current, desk.mark(maker))
        slept = len(accepted(pending))

        def remove():
            android.request("/devices", {"token": current}, method="DELETE")
            fcm.register(Client(host.port, host.pair("Other")), tokens[3])
        revoked = hold("reply", current, lambda: desk.notice(live, session, "revoked"), remove)
        fcm.wait(tokens[3], desk.notice(live, session, "final-barrier"))
        stale = len(accepted(revoked))
        emit("exchange-race", rotation=rotation, after_read=covered, after_withdraw=withdrew,
             after_revocation=stale, after_snooze=slept, exchanges=fcm.exchanges)
        check(rotation, [True, True], "rotation during initial exchange and refresh")
        check((covered, withdrew, stale, slept), (0, 0, 0, 0), "eligibility changed during token exchange")


def clear_restart(binary, root, owner, relay):
    """A newer read overtakes a refused clear on an Android lane held across a crash."""
    import sqlite3
    from unread_push_loopback import launch
    with Fcm(relay) as fcm:
        left, right, moved, joined = [f"badge-android-{i}-token" for i in range(4)]
        release = threading.Event()
        try:
            with launch(binary, root, owner, relay) as host, contextlib.closing(Stream(host)) as live:
                keys = [host.pair(n) for n in ("Desktop", "Phone", "Tablet")]
                desk, phone, tablet = [Client(host.port, key) for key in keys]
                fcm.register(phone, left)
                fcm.register(tablet, right)
                name = host.request("/agents", {"backend":"scripted","name":"Orchid"})["session"]
                event = desk.notice(live, name, "before-android-stall")
                for token in (left, right):
                    fcm.wait(token, event)
                newcomer = Client(host.port, host.pair("Unrelated registration"))
                fcm.configure(left, "read", (429, 12))
                fcm.configure(right, "read", (0, release))
                first = desk.mark(name, agent_id=event["agent_id"], if_latest=1)
                fcm.wait(left, first, 429)
                fcm.wait(right, first, 0)
                # The client already displayed this answer. An explicit
                # Mark Read can move its popup boundary farther without
                # launching another turn during the 10 s provider hold.
                queued = desk.mark(name, if_agent_id=event["agent_id"])
                require(queued["read_through_seq"] > first["read_through_seq"], "newer read required")
                fcm.register(tablet, moved)
                fcm.register(newcomer, joined)
                with contextlib.closing(sqlite3.connect((root / "data" / "fleet.db").as_uri()+"?mode=ro",
                                                       uri=True)) as db:
                    rows = db.execute("SELECT value FROM kv WHERE tbl='push-clear'").fetchall()
                    for data, in rows:
                        require(not any(t.encode() in data for t in (left,right,moved,joined)), "stored FCM token")
                require(not any(data.get("kind") == "read" and status == 200
                                for _,_,data,status in fcm.calls.events), "fixture lost its hold before restart")
        finally:
            release.set()
        restart_at = len(fcm.calls.events)
        with launch(binary, root, owner, relay) as host, contextlib.closing(Stream(host)) as live:
            desk = Client(host.port, keys[0])
            check(desk.row(name)["chat_cursor"], {"latest":1, "read_through":1}, "restored cursor")
            if rows:
                for token in (left, moved):
                    data = fcm.wait(token, queued)[2]
                    check(json.loads(data["chat_cursor"]), queued["chat_cursor"], "same restored position")
            end = desk.notice(live, name, "android-restarted")
            for token in (left, moved, joined):
                fcm.wait(token, end)
            cleared = [(token, data["read_through_seq"]) for _,token,data,status in fcm.calls.events[restart_at:]
                       if data.get("kind") == "read" and status == 200]
            emit("android-clear-restart", pending=len(rows), recovered=len(cleared),
                 old_attempts=sum(data.get("read_through_seq")==str(first["read_through_seq"])
                                  for _,_,data,_ in fcm.calls.events),
                 excluded_joiner=not any(token == joined for token, _ in cleared))
            check(len(rows), 2, "one clear per original recipient")
            check(sorted(cleared), [(token,str(queued["read_through_seq"])) for token in (left,moved)],
                  "only the newest read survives, with the rotated registration")
            check(sum(data.get("kind") == "read" for _,_,data,_ in fcm.calls.events), 4,
                  "two original attempts and two recovered clears")


def replaced_read(binary, root, owner, relay):
    """The replacement's read must never consume a clear for the previous owner."""
    from unread_push_loopback import assert_cursor, launch
    with Fcm(relay) as fcm, launch(binary, root, owner, relay) as host, contextlib.closing(Stream(host)) as live:
        desk, phone, tablet = [Client(host.port, host.pair(n)) for n in ("Desktop", "Phone", "Android")]
        token, apple = "synthetic-android-reuse-phone", grant(relay, "a"*64, 1)
        fcm.register(tablet, token)
        phone.register("a"*64, apple)

        def create(name):
            return host.request("/agents", {"backend": "scripted", "name": name})["session"]

        session = create("Elm")
        control = create("Yew")
        first = desk.notice(live, session, "first-owner")
        relay.accepted_for(apple, "notification_id", first["notification_id"])
        fcm.wait(token, first)
        held = threading.Event()
        # The last refusal gives a later provider deadline independent of
        # both owners. Android receives all three clears during the Apple hold.
        refused = (429, 0, "push_rate_limited")
        relay.configure(apple, "read", (*refused, held), (200, 200, "", None), (*refused, None))
        try:
            old = desk.mark(session, agent_id=first["agent_id"], if_latest=1)
            relay.requests.wait(lambda r: r[1] == apple and r[3] == 429, "first clear at provider")
            fcm.wait(token, old)
            host.request("/agents/" + session, method="DELETE")
            check(create("Elm"), session, "reused name")
            second = desk.notice(live, session, "second-owner")
            fcm.wait(token, second)
            new = desk.mark(session, agent_id=second["agent_id"], if_latest=1)
            require(old["agent_id"] != new["agent_id"], "new immutable owner")
            check(old["order_epoch"], new["order_epoch"], "one process")
            require(old["read_through_seq"] < new["read_through_seq"], "replacement read must be later")
            fcm.wait(token, new)
            marker = desk.mark(control)
            fcm.wait(token, marker)
        finally:
            held.set()
        relay.accepted_read(apple, new)
        relay.accepted_read(apple, marker)
        latest = desk.notice(live, session, "still-unread")
        relay.accepted_for(apple, "notification_id", latest["notification_id"])
        fcm.wait(token, latest)
        assert_cursor(desk.row(session), 2, 1)

        def reads():
            return [item for t, item in relay.accepted.events if t == apple and item["payload"]["kind"] == "read"]

        emit("replacement-barrier", reads=len(reads()),
             old=sum(item["payload"]["agent_id"] == old["agent_id"] for item in reads()),
             attempts=sum(item[2]["payload"]["kind"] == "read" for item in relay.requests.events))
        # Do not infer loss from the relative order of two independent timers.
        relay.accepted_read(apple, old)
        check(len(reads()), 3, "one accepted Apple clear per owner")
        check(len({r["collapseId"] for r in reads()}), 3, "independent read collapse identifiers")
        check(sum(data.get("kind") == "read" for _, _, data, _ in fcm.calls.events), 3, "unique Android clears")
        check(sum(r[2]["payload"]["kind"] == "read" for r in relay.requests.events), 5, "two refusals")
        relay.check_unique()
        emit("replaced-read", apple=3, android=3, refusals=2, new_unread=1)


def deleted_clear(binary, root, owner, relay):
    """A refused clear has its own identity even after the original chat is deleted."""
    import sqlite3
    from unread_push_loopback import assert_cursor, launch
    path = root / "data" / "fleet.db"

    def pending():
        with contextlib.closing(sqlite3.connect(path.as_uri()+"?mode=ro", uri=True)) as db:
            return db.execute("SELECT key,value FROM kv WHERE tbl='push-clear'").fetchall()

    with Fcm(relay) as fcm:
        with launch(binary, root, owner, relay) as host, contextlib.closing(Stream(host)) as live:
            keys = [host.pair(n) for n in ("Desktop", "Phone", "Android")]
            desk, phone, tablet = [Client(host.port, key) for key in keys]
            token, apple = "android-deletion-token", grant(relay, "a"*64, 1)
            fcm.register(tablet, token)
            phone.register("a"*64, apple)
            def new_chat():
                return host.request("/agents", {"backend":"scripted", "name":"Lotus"})["session"]
            session = new_chat()
            first = desk.notice(live, session, "old-owner")
            relay.accepted_for(apple, "notification_id", first["notification_id"])
            fcm.wait(token, first)
            relay.configure(apple, "read", (200, 503, "ServiceUnavailable", None))
            fcm.configure(token, "read", (429, 900))
            read = desk.mark(session, agent_id=first["agent_id"], if_latest=1)
            relay.requests.wait(lambda r:r[1] == apple and r[4] == 503, "refused APNs clear")
            fcm.wait(token, read, 429)
            horizon = time.monotonic()+30
            while time.monotonic() < horizon:
                rows = pending()
                if len(rows) == 2 and all(json.loads(value)["target"]["attempt"] == 1 for _, value in rows):
                    break
                time.sleep(.05)
            require(len(rows)==2 and all(json.loads(value)["target"]["attempt"] == 1 for _,value in rows),
                    "refused clears were not durable")
            host.request("/agents/" + session, method="DELETE")
            check(new_chat(), session, "replacement name")
            replacement = desk.notice(live, session, "new-owner")
            require(replacement["agent_id"] != first["agent_id"], "new owner required")
            relay.accepted_for(apple,"notification_id",replacement["notification_id"])
            fcm.wait(token, replacement)
        # Advance only the two confirmed refusal timers in the stopped fixture.
        check(len(pending()),2,"deletion discarded an outstanding read")
        with contextlib.closing(sqlite3.connect(path)) as db:
            for key, value in pending():
                item=json.loads(value)
                check(item["agent_id"], first["agent_id"], "clear owner changed on disk")
                item["due_ms"]=1
                db.execute("UPDATE kv SET value=? WHERE tbl='push-clear' AND key=?", (json.dumps(item).encode(), key))
            db.commit()
        with launch(binary, root, owner, relay) as host, contextlib.closing(Stream(host)) as live:
            # New alerts in the same addressable chat must not be dismissed.
            barrier = host.notice(live, session, "delivery-barrier")
            relay.accepted_for(apple, "notification_id", barrier["notification_id"])
            fcm.wait(token, barrier)
            old = first["agent_id"]
            clears = [item["payload"] for t,item in relay.accepted.events
                      if t == apple and item["payload"].get("kind") == "read"]
            android = [frame for _,t,frame,status in fcm.calls.events
                       if t == token and frame.get("kind") == "read" and status == 200]
            emit("deleted-clear", apple=len(clears), android=len(android), pending=len(pending()),
                 new_unread=host.row(session)["chat_cursor"]["latest"])
            check((len(clears),len(android)), (1,1), "the two phones still need the original clear")
            for delivered in clears + android:
                check(delivered["agent_id"],old,"old agent only")
                check(delivered["order_epoch"],read["order_epoch"],"original epoch only")
            assert_cursor(host.row(session),2,0)
            check(len(pending()),0,"orphaned clear")
            relay.check_unique()
