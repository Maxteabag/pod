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


def stress(host, keys, relay, target, sessions, rounds, seed):
    """Exercise HTTP and SSE against the real writer on concurrent device reads."""
    rng = random.Random(seed)
    clients = [Client(host.port, key) for key in keys]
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
        relay.accepted_read(target, host.mark(session))
    emit("client-stress", seed=seed, rounds=rounds, stale_reads=conflicts,
         accepted=relay.check_unique(), devices=len(replicas))


def paired_engine(binary, host, relay, target, keys):
    """Run the production desktop Engine beside two simulated paired clients."""
    tablet = Client(host.port, keys[2])
    phone = Client(host.port, keys[1])
    session = host.request("/agents", {"backend": "scripted", "name": "Cedar"})["session"]
    with contextlib.closing(Stream(tablet)) as stream:
        initial = tablet.notice(stream, session, "before-engine")
        relay.accepted_for(target, "notification_id", initial["notification_id"])
        with tempfile.TemporaryDirectory() as home, contextlib.ExitStack() as stack:
            process = subprocess.Popen(
                [binary, "--ignored", "--exact", "paired_desktop_against_fixture",
                 "--nocapture", "--test-threads=1"],
                env={"PATH": "/usr/bin:/bin", "HOME": home}, cwd=home, bufsize=0,
                stdout=subprocess.PIPE, stdin=subprocess.PIPE, stderr=subprocess.STDOUT)
            stack.callback(process.wait, timeout=10)
            stack.callback(process.kill)
            output = stack.enter_context(selectors.DefaultSelector())
            output.register(process.stdout, selectors.EVENT_READ)

            def receive(stage, msg):
                process.stdin.write((msg + "\n").encode())
                deadline = time.monotonic() + 60
                seen = b""
                while True:
                    require(output.select(deadline-time.monotonic()), f"desktop timeout at {stage}")
                    piece = process.stdout.read(4096)
                    if not piece:
                        reason = re.findall(rb"timed out waiting for: [^\n]+", seen)
                        raise AssertionError(f"desktop stopped at {stage} {reason[:1]}")
                    seen += piece
                    if f"LAB_DESKTOP {stage}\n".encode() in seen:
                        break

            receive("snapshot", json.dumps([host.port, keys[0], session]))
            assert_cursor(phone.row(session), 1, 0)
            receive("loaded", "open")
            assert_cursor(phone.row(session), 1, 0)
            receive("opened", "show")
            assert_cursor(phone.row(session), 1, 1)
            later = tablet.notice(stream, session, "during-engine")
            receive("scrolled-up", later["source_message_id"])
            assert_cursor(phone.row(session), 2, 1)
            receive("read", "follow")
            assert_cursor(phone.row(session), 2, 2)
            check(process.wait(timeout=20), 0, "desktop engine test")
        events = [e for e in stream.events if e.get("session") == session]
        read = stream.wait(lambda e: e["type"] == "chat-read" and e["session"] == session
                           and e.get("chat_cursor") == {"latest": 2, "read_through": 2},
                           "automatic desktop read")
        silent = relay.accepted_read(target, read)
        assert_cursor(silent, 2, 2)
        emit("paired-desktop", snapshot=1, after_open=0, scrolled_up=1, at_bottom=0,
             alerts=sum(e["type"] == "user-notification" for e in events))


def exercise_coordination(host, stream, relay, phone, root, sender):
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
        assert_cursor(payload, 1, 0)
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
