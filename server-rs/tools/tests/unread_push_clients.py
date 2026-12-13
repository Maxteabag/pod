"""Optional high-volume and desktop Engine scenarios for the loopback lab."""
import concurrent.futures
import contextlib
import json
from pathlib import Path
import secrets
import threading
import random
import re
import selectors
import subprocess
import tempfile
import time

from unread_push_loopback import Client, Replica, Stream, assert_cursor, check, emit, require


class MixedDelivery:
    """Compare both wire representations and rotate one recipient mid-run."""

    def __init__(self, fcm, client, seed):
        self.fcm = fcm
        self.client = client
        # Even a one-digit seed must yield a valid FCM address (at least 20 bytes).
        self.prefix = f"android-mixed-device-{seed}-"
        self.issued = []
        self.alerts = {}
        self.reads = {}
        self.refusal = None
        self.retry_ms = None
        self.rotate()

    def rotate(self):
        self.token = self.prefix + str(len(self.issued))
        self.fcm.register(self.client, self.token)
        self.issued.append(self.token)
        check(len(self.client.live_tokens()), 1, "one active Android address")

    @staticmethod
    def identity(frame):
        if frame.get("kind") == "read":
            return tuple(str(frame[k]) for k in ("session", "agent_id", "order_epoch", "read_through_seq"))
        return frame["notification_id"]

    def deliver(self, apple, rotate=False):
        if rotate:
            # The Apple handset has its reply. Rotate the Android address
            # only once the provider has refused this specific delivery.
            self.refusal = self.fcm.wait(self.token, apple, 429)
            self.rotate()
        when, _, data, _ = self.fcm.wait(self.token, apple)
        if rotate:
            self.retry_ms = round((when - self.refusal[0]) * 1000)
            require(self.retry_ms >= 11950, "registration change bypassed Retry-After")
        fields = ["kind", "session", "agent_id", "server_instance_id", "order_epoch"]
        if apple["kind"] == "read":
            fields += ["read_through_ms", "read_through_seq"]
            expected = self.reads
        else:
            fields += ["notification_id", "message_id", "event_at_ms", "event_seq", "chat_cursor_message_revision"]
            expected = self.alerts
        for field in fields:
            check(data[field], str(apple[field]), "provider mismatch " + field)
        cursor = json.loads(data["chat_cursor"])
        check(cursor, apple["chat_cursor"], "identical cross-platform cursor")
        expected[self.identity(apple)] = self.token
        return {"agent_id": data["agent_id"], "chat_cursor": cursor}

    def finish(self, rounds, host, relay, target, session):
        self.client.request("/devices", {"token": self.token}, method="DELETE")
        check(self.client.live_tokens(), [], "unregistered Android address")
        with contextlib.closing(Stream(host)) as live:
            later = host.notice(live, session, self.prefix + "after-unregister")
            relay.accepted_for(target, "notification_id", later["notification_id"])
            relay.accepted_read(target, host.mark(session))
        check(len(self.alerts), rounds, "all reply ids distinct")
        check(len(self.issued), 2, "one Android rotation")
        failures = [r for r in self.fcm.calls.events if r[1] in self.issued and r[3] != 200]
        check(failures, [self.refusal], "one refusal before registration changed")
        check(sum(r[2].get("notification_id") == later["notification_id"] for r in self.fcm.calls.events),
              0, "post-unregister delivery")
        for kind, expected in (("user-notification", self.alerts), ("read", self.reads)):
            received = [(self.identity(data), token) for _, token, data, status in self.fcm.calls.events
                        if token in self.issued and data["kind"] == kind and status == 200]
            check(len(received), len(expected), f"exact FCM count for {kind}")
            check(dict(received), expected, f"FCM owners for {kind}")
        emit("mixed-delivery", alerts=len(self.alerts), reads=len(self.reads), rotations=1,
             retry_ms=self.retry_ms, refusals=len(failures), after_unregister=0, duplicate_acceptances=0)


def stress(host, keys, relay, target, sessions, rounds, seed, fcm=None):
    """Exercise HTTP and SSE against the real writer on concurrent device reads."""
    rng = random.Random(seed)
    clients = [Client(host.port, key) for key in keys]
    # The first phone's Apple registration was disabled by the definitive
    # rejection in run_delivery. The other handset still receives APNs.
    mixed = MixedDelivery(fcm, clients[1], seed) if fcm else None
    replicas = [Replica() for _ in clients]
    expected = {}
    for session in sessions:
        row = host.row(session)
        cursor = row["chat_cursor"]
        expected[session] = [row["agent_id"], cursor["latest"], cursor["read_through"]]
        for device in replicas:
            device.accept(row)
    conflicts = 0
    with contextlib.closing(Stream(clients[0])) as stream, concurrent.futures.ThreadPoolExecutor(3) as pool:
        for n in range(rounds):
            rotate = mixed is not None and n == rounds // 2
            if rotate:
                fcm.configure(mixed.token, "reply", (429, 12))
            name = rng.choice(sessions)
            agent, latest, seen = expected[name]
            previous = clients[2].row(name)
            start = len(relay.accepted.events)
            notice = clients[n % 3].notice(stream, name, f"case-{seed}-{n}")
            latest += 1
            assert_cursor(notice, latest, seen)
            pushed = relay.accepted_for(target, "notification_id", notice["notification_id"], start)
            assert_cursor(pushed, latest, seen)
            frames = [previous, notice, pushed, notice]
            if mixed:
                frames.append(mixed.deliver(pushed, rotate))
            if rng.randrange(3):
                # Two simultaneous guarded reads of the same visible end,
                # plus one stale tablet. Exactly one silent read is owed.
                old = {"session": name, "agent_id": agent, "if_latest": latest-1}
                attempts = [pool.submit(c.mark, name, agent_id=agent, if_latest=latest) for c in clients[:2]]
                losing = pool.submit(clients[2].request, "/chat-read", old, expected=(409,))
                check(losing.result()["error"], "chat_cursor_changed", "stale device")
                conflicts += 1
                receipt, twin = (attempt.result() for attempt in attempts)
                seen = latest
                check(receipt["read_through_seq"], twin["read_through_seq"], "concurrent duplicate")
                silent = relay.accepted_read(target, receipt, start)
                assert_cursor(silent, latest, seen)
                frames.extend([receipt, twin, silent])
                if mixed:
                    frames.append(mixed.deliver(silent))
            expected[name] = [agent, latest, seen]
            current = clients[2].row(name)
            assert_cursor(current, latest, seen)
            frames.append(current)
            for replica in replicas:
                rng.shuffle(frames)
                for event in frames:
                    replica.accept(event)
                check(replica.count(agent), latest-seen, "replica count")
                check(replica.badge(), sum(a > b for _, a, b in expected.values()), "app badge")
    for session in sessions:
        clear = relay.accepted_read(target, host.mark(session))
        if mixed:
            mixed.deliver(clear)
    if mixed:
        mixed.finish(rounds, host, relay, target, sessions[0])
    emit("client-stress", seed=seed, rounds=rounds, stale_reads=conflicts,
         accepted=relay.check_unique(), devices=len(replicas))


class PairedRelay:
    """Use the Worker with local D1, a signed install and an in-memory HTTP/2 peer."""
    def __init__(self, worker, stack, timeout=90):
        import socket
        self.host = None
        self.grants = {}
        home = stack.enter_context(tempfile.TemporaryDirectory())
        channel, child = socket.socketpair()
        stack.enter_context(channel)
        channel.settimeout(timeout)
        self.reader = stack.enter_context(channel.makefile("rb"))
        self.channel = channel
        with child:
            process = subprocess.Popen(
                ["node", "--import", "tsx", "scripts/push-lab/paired-peer.mjs"],
                cwd=worker, pass_fds=(child.fileno(),), stdin=subprocess.DEVNULL,
                env={"HOME": home, "PATH": "/usr/local/bin:/usr/bin:/bin", "CI": "1",
                     "WRANGLER_SEND_METRICS": "false", "POD_LAB_FD": str(child.fileno())})
        stack.callback(process.wait, timeout=10)
        stack.callback(process.kill)
        self.process = process
        config = self.receive()
        self.server_port = config["port"]
        require(type(self.server_port) is int and 0 < self.server_port < 65536, "fixture port")
        self.target = config["grant"]
        require(self.target.startswith("pg1."), "no signed lab grant")
        self.grants[self.target] = "a"*64

    def receive(self):
        raw = self.reader.readline(1024*1024)
        require(raw.endswith(b"\n"), "incomplete response from the isolated Worker")
        return json.loads(raw)

    def history(self):
        self.channel.sendall(b"history\n")
        rows = self.receive()
        require(all(row["payload"]["server_instance_id"] == self.host for row in rows), "wrong push origin")
        return rows

    def match(self, grant, predicate):
        require(grant == self.target, "wrong fixture phone")
        deadline = time.monotonic()+45
        while time.monotonic() < deadline:
            for item in self.history():
                if predicate(item["payload"]):
                    return item["payload"]
            time.sleep(.05)
        raise AssertionError("signed frame never reached the in-memory peer")

    def accepted_for(self, grant, key, value):
        return self.match(grant, lambda payload: payload.get(key) == value)

    def accepted_read(self, grant, receipt):
        keys = ("session", "agent_id", "order_epoch", "read_through_seq")
        return self.match(grant, lambda p: p.get("kind") == "read" and all(p.get(k) == receipt[k] for k in keys))

    def check_unique(self, rows=None):
        if rows is None:
            rows = self.history()
        alerts = [item["payload"]["notification_id"] for item in rows if item["pushType"] == "alert"]
        check(len(alerts), len(set(alerts)), "unique signed alerts")
        return len(alerts)

    def finish(self, expected=(5, 4), label="signed-mobile"):
        rows = self.history()
        alerts = self.check_unique(rows)
        clears = sum(item["payload"].get("kind") == "read" for item in rows)
        check((alerts, clears), expected, "signed alerts and read clears")
        sync = sum(item["payload"].get("kind") == "sync" for item in rows)
        check(len(rows), alerts+clears+sync, "unclassified signed push")
        self.channel.sendall(b"close\n")
        check(self.process.wait(timeout=30), 0, "Worker fixture exit")
        emit(label, frames=len(rows), distinct_alerts=alerts, cleared=clears,
             ephemeral_install=True, duplicates=0, sync_hints=sync)
        return len(rows)


def signed_decisions(binary, worker, case, mobile=None):
    """Compare the signed Apple frame after the Worker with the actual FCM map."""
    from unread_push_delays import connector_card
    from unread_push_fcm import choice_budget, grouping_budget
    probe, expected, buttons = {
        "choices": (choice_budget, (2, 0), 6),
        "grouping": (grouping_budget, (2, 0), 5),
        "connector-card": (connector_card, (1, 1), 0),
    }[case]
    with contextlib.ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        relay = PairedRelay(worker, stack)
        probe(binary, root, secrets.token_hex(24), relay, signed=True)
        if mobile:
            # Feed the Swift decoder the frames observed after the Worker signed
            # and serialized them. Neither the grant nor a Host login is needed.
            packet = json.dumps({"signed_decisions": relay.history()}, ensure_ascii=False)
            decoded = subprocess.run([mobile], input=(packet + "\n").encode(),
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=90)
            failure = re.fullmatch(rb"LAB_MOBILE failed-(\d+)\n", decoded.stdout)
            if failure:
                raise AssertionError(f"Swift decision check failed at Peer.swift line {int(failure[1])}")
            check(decoded.returncode, 0, "Swift decision decoder exit")
            alerts, clears = expected
            check(decoded.stdout, f"LAB_MOBILE decisions-{alerts}-{buttons}-{clears}\n".encode(),
                  "Swift decision routing and action count")
            emit("ios-decisions", alerts=alerts, choices=buttons, targeted_clears=clears)
        relay.finish(expected, "signed-" + case)


def signed_clients(binary, desktop, mobile, worker):
    from unread_push_loopback import launch
    with contextlib.ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        relay = PairedRelay(worker, stack)
        with launch(binary, root, secrets.token_hex(24), relay) as host:
            keys = [host.pair(name) for name in ("Desktop", "Phone", "Tablet")]
            Client(host.port, keys[1]).register("a"*64, relay.target, "sandbox")
            paired_engine(desktop, host, relay, relay.target, keys, mobile)
        relay.finish()


class PairedProcess:
    """Give a native peer only the disposable pairing via stdin. Log stage names only."""
    def __init__(self, stack, home, label, command):
        self.label = label
        self.process = subprocess.Popen(
            command, env={"PATH": "/usr/bin:/bin", "HOME": home}, cwd=home, bufsize=0,
            stdout=subprocess.PIPE, stdin=subprocess.PIPE, stderr=subprocess.STDOUT)
        stack.callback(self.process.wait, timeout=10)
        stack.callback(self.process.kill)
        self.output = stack.enter_context(selectors.DefaultSelector())
        self.output.register(self.process.stdout, selectors.EVENT_READ)

    def receive(self, stage, *messages):
        for message in messages:
            wire = message if isinstance(message, str) else json.dumps(message)
            self.process.stdin.write((wire + "\n").encode())
        deadline = time.monotonic() + 60
        seen = b""
        while True:
            require(self.output.select(deadline-time.monotonic()), f"{self.label} timeout at {stage}")
            piece = self.process.stdout.read(4096)
            if not piece:
                reason = re.findall(rb"timed out waiting for: [^\n]+|LAB_MOBILE [a-zA-Z0-9-]+", seen)
                raise AssertionError(f"{self.label} stopped at {stage} {reason[-1:]}")
            seen += piece
            if f"LAB_{self.label} {stage}\n".encode() in seen:
                return

    def finished(self):
        check(self.process.wait(timeout=20), 0, self.label + " peer")


def paired_archive(binary, host, relay):
    """The phone holds the last alert for a name after its owner has changed."""
    from unread_push_loopback import grant
    desktop_key, phone_key, tablet_key = [host.pair(name) for name in ("Desktop", "Phone", "Tablet")]
    phone, tablet = Client(host.port, phone_key), Client(host.port, tablet_key)
    target = grant(relay, "ab" * 32, 1)
    phone.register("ab" * 32, target)

    def create(name):
        chat = host.request("/agents", {"backend": "scripted", "name": name, "session": name})
        check(chat["session"], name, "fixture session name")

    def notify(stream, name, mid):
        notice = tablet.notice(stream, name, mid)
        return relay.accepted_for(target, "notification_id", notice["notification_id"])

    with contextlib.ExitStack() as stack:
        for name in ("home", "other"):
            create(name)
        stream = stack.enter_context(contextlib.closing(Stream(tablet)))
        targets = []
        for name in ("snapshot", "archived", "import", "cedar"):
            create(name)
            alert = notify(stream, name, "earlier-" + name)
            assert_cursor(alert, 1, 0)
            host.request("/agent-archive", {"session": name, "archived": True})
            row = phone.row(name)
            require(row.get("archived_at") is not None, "archive did not commit")
            check(row["agent_id"], alert["agent_id"], "phone alert owner")
            targets.append([name, row["agent_id"], row["conversation_id"], alert["message_id"]])
        home = stack.enter_context(tempfile.TemporaryDirectory())
        desktop = PairedProcess(stack, home, "DESKTOP", [
            binary, "--ignored", "--exact", "paired_archive_against_fixture",
            "--nocapture", "--test-threads=1"])
        for i, (name, owner, _, _) in enumerate(targets):
            inputs = [[host.port, desktop_key, "home"], targets] if i == 0 else ["continue"]
            desktop.receive(f"archive-loaded-{i}", *inputs)
            assert_cursor(phone.row(name), 1, 0)
            desktop.receive(f"archive-read-{i}", "show")
            receipt = stream.wait(lambda e: e["type"] == "chat-read" and e.get("session") == name
                                  and e.get("agent_id") == owner, "archived chat read")
            assert_cursor(relay.accepted_read(target, receipt), 1, 1)
            archived = phone.row(name)
            assert_cursor(archived, 1, 1)
            require(archived.get("archived_at") is not None, "opening restored the archive")
            emit("archive-read", index=i, visible=1, read=1, owner_matched=True)
        # Keep the ordinary route for deletion. The other names also name
        # collection routes, and the client must verify them via a full list.
        host.request("/agents/cedar", method="DELETE")
        create("cedar")
        replacement = notify(stream, "cedar", "replacement-cedar")
        require(replacement["agent_id"] != targets[-1][1], "fixture did not replace the owner")
        desktop.receive("old-owner-rejected", "continue")
        desktop.finished()
        assert_cursor(tablet.row("cedar"), 1, 0)
        check(relay.check_unique(), 5, "four original phone alerts and one replacement")
        check(sum(frame["payload"].get("kind") == "read" for _, frame in relay.accepted.events),
              4, "one clear for each displayed archived chat")
        emit("archive-click", guarded_reads=4, reserved_names=3, alerts=5, clears=4,
             stale_rejections=5, replacement_unread=1)


def paired_engine(binary, host, relay, target, keys, mobile=None):
    """Real desktop Engine, optional portable mobile core and a paired tablet."""
    tablet = Client(host.port, keys[2])
    phone = Client(host.port, keys[1])
    with contextlib.ExitStack() as stack:
        folder = stack.enter_context(tempfile.TemporaryDirectory())
        session = host.request("/agents", {"backend": "scripted", "name": "Cedar", "cwd": folder})["session"]
        stream = stack.enter_context(contextlib.closing(Stream(tablet)))

        def reply(key):
            notice = tablet.notice(stream, session, key)
            return relay.accepted_for(target, "notification_id", notice["notification_id"])

        def read(latest):
            event = stream.wait(lambda e: e["type"] == "chat-read" and e["session"] == session
                                and e.get("chat_cursor") == {"latest": latest, "read_through": latest},
                                "automatic read")
            clear = relay.accepted_read(target, event)
            assert_cursor(clear, latest, latest)
            return clear

        first = reply("before-engine")
        home = stack.enter_context(tempfile.TemporaryDirectory())
        desktop = PairedProcess(stack, home, "DESKTOP", [
            binary, "--ignored", "--exact", "paired_desktop_against_fixture",
            "--nocapture", "--test-threads=1"])
        desktop.receive("snapshot", [host.port, keys[0], session])
        assert_cursor(phone.row(session), 1, 0)
        if mobile:
            sandbox = stack.enter_context(tempfile.TemporaryDirectory())
            swift = PairedProcess(stack, sandbox, "MOBILE", [mobile])
            swift.receive("unread", {"port": host.port, "token": keys[1], "session": session}, first)
            assert_cursor(tablet.row(session), 1, 0)
        desktop.receive("loaded", "open")
        assert_cursor(phone.row(session), 1, 0)
        desktop.receive("opened", "show")
        assert_cursor(phone.row(session), 1, 1)
        if mobile:
            swift.receive("cleared", read(1))
        later = reply("during-engine")
        desktop.receive("scrolled-up", later["message_id"])
        assert_cursor(phone.row(session), 2, 1)
        if mobile:
            swift.receive("conflict", later)
            assert_cursor(tablet.row(session), 2, 1)
        desktop.receive("read", "follow")
        assert_cursor(phone.row(session), 2, 2)
        desktop.finished()
        cleared = read(2)
        emit("paired-desktop", snapshot=1, after_open=0, scrolled_up=1, at_bottom=0,
             alerts=sum(e["type"] == "user-notification" and e.get("session") == session for e in stream.events))
        if mobile:
            swift.receive("converged", cleared)
            swift.receive("opened", reply("mobile-tail"))
            read(3)
            # Removing the fixture's empty working directory produces a
            # real launch failure without launching any external provider.
            Path(folder).rmdir()
            swift.receive("marked", reply("failure"))
            read(4)
            host.request("/agents/" + session, method="DELETE")
            replacement = host.request("/agents", {"backend": "scripted", "name": "Cedar"})["session"]
            check(replacement, session, "same name on replacement")
            swift.receive("replaced", reply("replacement"))
            swift.finished()
            assert_cursor(tablet.row(session), 1, 0)
            emit("paired-mobile", host_http=True, app_core=True, draft_rejected=True, stale_conflicts=2,
                 desktop_clears=2, guarded_mobile_reads=1, marked_failure=1, replacement_unread=1)


def exercise_coordination(host, stream, relay, phone, root, sender, observe_note=None):
    """A held, scripted tool lets a real running turn say tell-user exactly once."""
    session = host.request("/agents", {"name": "Willow", "backend": "claude"})["session"]
    receipt = root / "work" / "turn-ready"
    release = root / "work" / "release"
    host.request("/send", {"session": session, "client_msg_id": "coordination", "text": "fixture",
                           "sender": sender, "origin": "agent"})
    deadline = time.monotonic() + 40
    try:
        while not receipt.exists():
            require(time.monotonic() < deadline, "stand-in did not start")
            time.sleep(.04)
        require(not host.row(session).get("chat_cursor"), "working state created unread")
        headers = {"X-Clarp-Turn": receipt.read_text()}
        message = {"session": session, "note_id": "status", "text": "Fixture available"}
        first = host.request("/agent-notes", message, headers=headers)
        require(first["created"] and first["notified"], "first tell-user was not delivered")
        again = host.request("/agent-notes", message, headers=headers)
        require(not again["created"] and not again["notified"], "tell-user duplicate")
        event = stream.wait(lambda e: e.get("source_message_id") == first["message_id"]
                            and e["type"] == "user-notification", "tell-user")
        assert_cursor(event, 1, 0)
        payload = relay.accepted_for(phone, "notification_id", event["notification_id"])
        check(payload["event"], "update", "note event")
        check(payload["needs_response"], False, "ordinary note requires no answer")
        check(payload["aps"]["interruption-level"], "active", "note priority")
        require("sound" not in payload["aps"], "ordinary note requested a sound")
        assert_cursor(payload, 1, 0)
        if observe_note is not None:
            observe_note(event, payload)
    finally:
        release.touch()
    stream.wait(lambda e: e.get("session") == session and e.get("type") == "agent-state"
                and e.get("kind") == "done", "end of coordination")
    # The read is queued on the same fleet thread as notices. A second
    # completion would advance the counter independently of delivery.
    assert_cursor(host.mark(session), 1, 1)
    check(sum(e.get("session") == session and e["type"] == "user-notification"
              for e in stream.events), 1, "coordination completion generated an alert")
    emit("coordination", explicit_notes=1, implicit_alerts=0, duplicate_note_notifications=0)


def two_hosts(binary):
    """Two authenticated instances may share a session and a physical phone."""
    from unread_push_loopback import Relay, grant, launch
    with contextlib.ExitStack() as cleanup:
        homes = []
        for i in range(2):
            root = Path(cleanup.enter_context(tempfile.TemporaryDirectory()))
            relay = cleanup.enter_context(Relay())
            worker = threading.Thread(target=relay.serve_forever, daemon=True)
            worker.start()
            cleanup.callback(worker.join, 5)
            cleanup.callback(relay.shutdown)
            host = cleanup.enter_context(launch(binary, root, secrets.token_hex(24), relay))
            desktop, phone, tablet = [Client(host.port, host.pair(s)) for s in ("Desktop", "Phone", "Tablet")]
            token = "aa"*32
            pushed = grant(relay, token, 11+i)
            phone.register(token, pushed)
            session = host.request("/agents", {"backend":"scripted", "name":"Oak"})["session"]
            stream = cleanup.enter_context(contextlib.closing(Stream(tablet)))
            notice = desktop.notice(stream, session, "same")
            alert = relay.accepted_for(pushed, "notification_id", notice["notification_id"])
            check(alert["server_instance_id"], relay.host, "correct delivery scope")
            homes.append((host, desktop, phone, relay, pushed, alert, stream))

        ids = [config[3].host for config in homes]
        check(len(set(ids)), 2, "two distinct authenticated Hosts")
        sessions = [config[5]["session"] for config in homes]
        check(sessions[0], sessions[1], "same spelling")
        session = sessions[0]
        receipts = []
        collapses = []
        for host, desktop, phone, relay, target, alert, stream in homes:
            read = desktop.mark(session, agent_id=alert["agent_id"], if_latest=1)
            clear = relay.accepted_read(target, read)
            receipts.append(clear)
            collapses.append(next(item["collapseId"] for _, item in relay.accepted.events if item["payload"] == clear))
        check(len(set(collapses)), 2, "same-named clears must not replace one another")
        clients = {key: Replica() for key in ids}
        def badge():
            return sum(c.badge() for c in clients.values())
        counts = []
        for frame in [homes[0][5], homes[1][5], receipts[0], homes[0][5], receipts[1]]:
            clients[frame["server_instance_id"]].accept(frame)
            counts.append(badge())
        check(counts, [1, 2, 1, 1, 0], "aggregate app badge")
        # Delete only the synthetic agent created above. The old conditional
        # request must not read the new agent, even at the very same position.
        host, desktop, phone, relay, target, old, stream = homes[0]
        host.request("/agents/" + session, method="DELETE")
        new = host.request("/agents", {"backend": "scripted", "name": "Oak"})["session"]
        check(new, session, "replacement reuses the old session name")
        require(phone.row(new)["agent_id"] != old["agent_id"], "agent id re-used")
        notice = desktop.notice(stream, new, "replacement")
        relay.accepted_for(target, "notification_id", notice["notification_id"])
        stale = {"agent_id":old["agent_id"], "if_latest":1, "session":new}
        check(desktop.request("/chat-read", stale, expected=(409,))["error"], "chat_cursor_changed", "old identity")
        stale_button = {"if_agent_id":old["agent_id"], "session":new}
        check(phone.request("/chat-read", stale_button, expected=(409,))["error"], "chat_cursor_changed",
              "button on old banner")
        assert_cursor(phone.row(new), 1, 0)
        more = desktop.notice(stream, new, "new-owner")
        relay.accepted_for(target, "notification_id", more["notification_id"])
        opened = phone.mark(new, if_agent_id=notice["agent_id"])
        assert_cursor(opened, 2, 2)
        assert_cursor(relay.accepted_read(target, opened), 2, 2)
        assert_cursor(homes[1][2].row(session), 1, 1)
        for item in homes:
            item[3].check_unique()
        emit("two-hosts", badge=counts, collapse_ids=len(set(collapses)), stale_rejected=True,
             session_reused=(session == new), stale_button_rejected=True, marked_by_new_button=2)


def pairing_claim(binary, root, owner, relay):
    """A token takeover must never inherit another registration's route."""
    from unread_push_loopback import launch, grant
    with launch(binary, root, owner, relay) as host, contextlib.closing(Stream(host)) as live:
        phone, other, desk = [Client(host.port, host.pair(name)) for name in ("Phone", "Control", "Desktop")]
        token, second = "a"*64, "b"*64
        old = grant(relay, token, 1)
        fresh = grant(relay, token, 2)
        control = grant(relay, second, 3)
        session = host.request("/agents", {"name": "Sage", "backend": "scripted"})["session"]
        host.register(token, old)
        other.register(second, control)
        before = desk.notice(live, session, "before-claim")
        for target in [old, control]:
            relay.accepted_for(target, "notification_id", before["notification_id"])

        # The relay here accepts only signed grants. Transferring the raw
        # address to a pairing must leave it without the previous authority.
        start = len(relay.requests.events)
        phone.request("/devices", {"token": token, "platform": "ios"})
        claimed = desk.notice(live, session, "now-owned")
        relay.accepted_for(control, "notification_id", claimed["notification_id"])
        marker = desk.mark(session)
        relay.accepted_read(control, marker)
        check([r[1] for r in relay.requests.events[start:] if r[1] != control], [],
              "unowned grant survived the claim")

        # Supplying a new grant restores this phone. An omitted optional
        # field on the same pairing's renewal must leave that grant intact.
        phone.register(token, fresh)
        phone.request("/devices", {"token": token, "platform": "ios"})
        after = desk.notice(live, session, "confirmed")
        for target in [fresh, control]:
            relay.accepted_for(target, "notification_id", after["notification_id"])
        check(sum(r[1] == old for r in relay.requests.events[start:]), 0, "inherited grant reused")
        check(relay.check_unique(), 5, "two original, one control and two final deliveries")
        emit("pairing-claim", old_after_transfer=0, control_alerts=3, renewed=1, accepted=5)


def notification_actions(binary, root, owner, relay):
    """Keep the original reply button, reuse its session and even its prompt id."""
    from unread_push_loopback import launch, grant
    with launch(binary, root, owner, relay) as host:
        phone = Client(host.port, host.pair("Phone"))
        desk = Client(host.port, host.pair("Desktop"))
        target = grant(relay, "a"*64, 1)
        phone.register("a"*64, target)
        new = {"name": "Action", "backend": "scripted"}
        session = host.request("/agents", new)["session"]
        with contextlib.closing(Stream(desk)) as live:
            notice = desk.notice(live, session, "original")
            alert = relay.accepted_for(target, "notification_id", notice["notification_id"])
            stale = {"session": session, "if_agent_id": alert["agent_id"]}
            host.request("/agents/" + session, method="DELETE")
            check(host.request("/agents", new)["session"], session, "session reused")
            replacement = desk.notice(live, session, "replacement")
            relay.accepted_for(target, "notification_id", replacement["notification_id"])
            updated = {"session": session, "if_agent_id": replacement["agent_id"]}
            require(stale != updated, "agent id must change")
            results = []
            for path, fields in [
                ("/send", {"text": "stale reply", "client_msg_id": "old-click"}),
                ("/agent-mute", {"muted": True}),
                ("/turn-retry", {"message_id": "u-replacement"}),
            ]:
                answer = phone.request(path, stale | fields, expected=(200, 409))
                results.append(answer.get("error") == "notification_target_changed")
            emit("notification-targets", reply_refused=results[0], mute_refused=results[1], retry_refused=results[2])
            require(all(results), "old notification action reached a replacement")
            require("notification_action_target" in host.request("/server-info")["capabilities"]["features"],
                    "missing capability for guarded actions")
            require(not desk.row(session).get("muted"), "replacement muted")
            log = desk.request("/log?session=" + session)["turns"]
            require(not any(t["id"] == "u-old-click" for t in log), "stale words reached another agent")
            for value in ("", None, False):
                for path, fields in [("/send", {"text": "malformed"}), ("/agent-mute", {"muted": True}),
                                     ("/turn-retry", {"message_id": "u-replacement"})]:
                    phone.request(path, fields | {"session": session, "if_agent_id": value}, expected=(400, 422))
            phone.request("/agent-mute", updated | {"muted": True})
            require(desk.row(session).get("muted"), "same-owner mute ignored")
            phone.request("/agent-mute", updated | {"muted": False})
            phone.request("/send", updated | {"text": "chosen reply", "client_msg_id": "new-click"})
            live.wait(lambda e: e.get("cause_message_id") == "u-new-click" and e.get("type") == "user-notification",
                      "same-owner reply")
            assert_cursor(desk.row(session), 2, 0)
            emit("notification-actions", same_owner=True, malformed_refused=9, stale_writes=0)
