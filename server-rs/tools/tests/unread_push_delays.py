"""Real-time escalation and provider refusal scenarios, including a hard restart."""
import contextlib
import json
import sqlite3
import threading
import time

from unread_push_loopback import Client, Stream, check, emit, grant, presence, require


def ask(host, session, which):
    card = {"session": session, "title": "Synthetic choice", "question": "Reply to " + which,
            "reference_id": which, "urgency": "time_sensitive", "blocks_progress": True,
            "priority_reason": "Waiting for disposable host experiment"}
    return host.request("/decisions", card, expected=(201,))["artifact"]["decision"]["decision_id"]


def withdraw(host, session, card):
    host.request("/decisions/" + card + "/withdraw", {"session": session})


def wait_for_timer(root, relay, card, *, escalated, attempt=None):
    """Wait for the actual durable commit before killing the Host."""
    path = root / "data" / "fleet.db"
    with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        end = time.monotonic() + 40
        while time.monotonic() < end:
            rows = db.execute("SELECT value FROM kv WHERE tbl = 'push-reminder'").fetchall()
            for value, in rows:
                row = json.loads(value)
                if row["decision_id"] != card or row["escalated"] != escalated:
                    continue
                if attempt is not None and row["target"]["attempt"] != attempt:
                    continue
                require(not any(k.encode() in value or t.encode() in value for k, t in relay.grants.items()),
                        "timer contains a grant or phone token")
                require(b"Reply to " not in value, "timer contains question")
                return row
            time.sleep(.05)
    raise AssertionError("missing committed decision timer")


def arm_reminders(host, root, relay, target, keys, session, second, provider_backoff):
    desktop, phone = [Client(host.port, key) for key in keys[:2]]
    late = grant(relay, "dd"*32, 6)
    phone.register("dd"*32, late, "sandbox")
    provider = None
    if provider_backoff:
        # An APNs 503 is a different clock from a relay 503. Leave an
        # unrelated desk reminder running at the same time on this Host.
        where = host.request("/agents", {"backend": "scripted", "name": "Beech"})["session"]
        relay.configure(late, "needs_you", (200, 503, "ServiceUnavailable", None))
        started = time.monotonic()
        card = ask(host, where, "provider")
        relay.accepted_for(target, "decision_id", card)
        row = wait_for_timer(root, relay, card, escalated=False, attempt=1)
        check(row["target"]["attempt"], 1, "first provider retry")
        provider = (started, where, card)
        emit("provider-wait", committed=True, minimum_s=900)

    # The second recipient is held while the first has already succeeded.
    # A desk appears before the retry, so only the second phone needs a timer.
    release = threading.Event()
    relay.configure(late, "needs_you", (429, 0, "push_rate_limited", release))
    try:
        partial = ask(host, session, "partial")
        relay.requests.wait(lambda r: r[1] == late and r[2]["payload"].get("decision_id") == partial,
                            "held decision refusal")
        relay.accepted_for(target, "decision_id", partial)
        require(presence(desktop, 10, True), "desk for reminder")
        started = time.monotonic()
    finally:
        release.set()
    row = wait_for_timer(root, relay, partial, escalated=True)
    check(row["target"]["attempt"], 1, "desk retained the retry target")
    require(row["due_ms"] >= (time.time() + 160) * 1000, "partial hold did not start")
    read = ask(host, second, "read")
    desktop.mark(second)
    closed = ask(host, second, "withdrawn")
    withdraw(host, second, closed)
    with contextlib.closing(Stream(desktop)) as stream:
        reply = desktop.notice(stream, second, "delayed-guard")
        # Hold a first automatic read while a later, blocking question
        # appears. The two share a chat and unchanged unread count.
        due = ask(host, second, "pending")
        read_reply = desktop.mark(second, agent_id=reply["agent_id"],
                                  if_latest=reply["chat_cursor"]["latest"])
        check(read_reply["read_through_seq"], reply["event_seq"], "no later card dismissed")
        relay.accepted_read(target, read_reply)
    wait_for_timer(root, relay, due, escalated=True)
    # No request for this chat after restart may warm its empty books.
    host.request("/agent-archive", {"session": second, "archived": True})
    rotated = grant(relay, "ee"*32, 7)
    phone.register("ee"*32, rotated, "production")
    check(len(phone.live_tokens()), 1, "one install after grant and environment rotation")
    emit("desk-wait", pending=2, controls=2, minimum_s=180, phone_rotated=True)
    return started, read, closed, due, partial, rotated, provider


def expected_alert(relay, target, card, timeout):
    _, item = relay.accepted.wait(lambda row: row[0] == target and row[1]["pushType"] == "alert"
                                  and row[1]["payload"].get("decision_id") == card,
                                  "durable decision", timeout=timeout)
    check(item["payload"]["aps"]["interruption-level"], "time-sensitive", "restored urgency")


def check_reminders(host, relay, target, reminders, session, second):
    started, read, closed, due, partial, rotated, provider = reminders
    expected_alert(relay, rotated, partial, 240)
    expected_alert(relay, target, due, 240)
    expected_alert(relay, rotated, due, 30)
    elapsed = time.monotonic() - started
    require(elapsed >= 179.9, "desk hold shortened")
    require(host.row(second).get("archived_at") is not None, "reminder restored archived chat")
    relay.accepted_read(target, host.mark(session))
    relay.accepted_read(rotated, host.mark(second))
    sent = [(t, i["payload"].get("decision_id")) for t, i in relay.accepted.events
            if i["pushType"] == "alert" and i["payload"].get("decision_id") in (read, closed, due, partial)]
    check(len(sent), 4, "accepted decision count")
    require(set(sent) == {(t, d) for t in (target, rotated) for d in (due, partial)},
            "rotated recipient missed or cancelled card pushed")
    require(not any(item["pushType"] == "alert" and item["payload"].get("decision_id") in (read, closed)
                    for _, _, item, _, _ in relay.requests.events), "cancelled card attempted")
    withdraw(host, second, due)
    withdraw(host, session, partial)
    withdraw(host, second, read)
    emit("desk-reminder", delivered=4, cancelled=2, partial_retry=1, archived=True, elapsed_s=round(elapsed, 2))
    if provider:
        began, where, card = provider
        expected_alert(relay, rotated, card, 960)
        elapsed = time.monotonic() - began
        calls = [r for r in relay.requests.events if r[2]["payload"].get("decision_id") == card]
        check([(r[3], r[4]) for r in calls], [(200, 200), (200, 503), (200, 200)], "provider flow")
        require(calls[-1][0] - calls[1][0] >= 899.9, "provider retry too early")
        withdraw(host, where, card)
        emit("provider-backoff", refusals=1, accepted=2, elapsed_s=round(elapsed, 2))


def queued_decisions(binary, root, owner, relay, baseline):
    """Kill a Host while one recipient's response blocks three unattempted sends."""
    from unread_push_loopback import launch
    release = threading.Event()
    try:
        with launch(binary, root, owner, relay) as host:
            desktop, first, second = [Client(host.port, host.pair(n)) for n in ("Desktop", "Phone", "Tablet")]
            left, right = grant(relay, "aa"*32, 8), grant(relay, "bb"*32, 9)
            for client, key in [(first, left), (second, right)]:
                client.register(relay.grants[key], key)
                relay.configure(key, "needs_you", (0, None, "", release))
            session = host.request("/agents", {"backend": "scripted", "name": "Holly"})["session"]
            card = ask(host, session, "in-flight")
            _, recipient, _, _, _ = relay.requests.wait(
                lambda r: r[2]["payload"].get("decision_id") == card, "unacknowledged submission")
            next_card = ask(host, session, "queued")
            # The sender is blocked until after the crash. These requests
            # have been accepted by the HTTP API and have never been handed off.
            path = root / "data" / "fleet.db"
            with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
                pending = [json.loads(row[0]) for row in db.execute(
                    "SELECT value FROM kv WHERE tbl = 'push-reminder'")]
            require(not any(r[2]["payload"].get("decision_id") == next_card for r in relay.requests.events),
                    "second card was submitted before the crash")
            check(desktop.row(session)["agent_id"], host.row(session)["agent_id"], "paired reader identity")
    finally:
        relay.responses.clear()
        release.set()
    with launch(binary, root, owner, relay) as host:
        other = right if recipient == left else left
        if not baseline:
            check(len(pending), 3, "unattempted recipients at crash")
            check(sum(r["decision_id"] == card for r in pending), 1, "remaining first card")
            check(sum(r["decision_id"] == next_card for r in pending), 2, "entire queued card")
            for target, item in [(other, card), (left, next_card), (right, next_card)]:
                expected_alert(relay, target, item, 40)
        # Both phones accept a new decision, proving the sender recovered.
        marker = ask(host, session, "barrier")
        for target in (left, right):
            expected_alert(relay, target, marker, 40)
        hits = [row for row in relay.requests.events if row[2]["payload"].get("decision_id") in (card, next_card)]
        recovered = sum(r[3] == 200 and r[4] == 200 for r in hits)
        unknown_attempts = sum(r[1] == recipient and r[2]["payload"].get("decision_id") == card for r in hits)
        emit("decision-queue", committed=len(pending), recovered=recovered, unknown_attempts=unknown_attempts)
        if not baseline:
            check((recovered, unknown_attempts), (3, 1), "recover unsent work only")
        relay.check_unique()
