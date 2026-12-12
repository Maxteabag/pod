"""Optional high-volume and desktop Engine scenarios for the loopback lab."""
import concurrent.futures
import contextlib
import json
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
