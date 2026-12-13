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
        # Withdrawal queues two independent clears. Let the relay write
        # both responses before the fixture kills its last Host.
        def dismissal(entry):
            body = entry[1]["payload"]
            return body.get("decision_id") == card and body.get("kind") == "read"

        for destination in (target, rotated):
            relay.answered.wait(
                lambda entry: entry[0] == destination and dismissal(entry),
                "response to the withdrawn question's silent clear",
            )
        clears = [entry for entry in relay.accepted.events if dismissal(entry)]
        check(len(clears), 2, "one accepted dismissal per phone")
        require({destination for destination, _ in clears} == {target, rotated}, "stale dismissal address")
        emit("provider-backoff", refusals=1, accepted=2, answered_clears=2, elapsed_s=round(elapsed, 2))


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


def archive_recovery(binary, root, owner, relay):
    """Force both due claims to meet a cold archived actor on exactly the same tick."""
    from unread_push_loopback import launch
    from collections import Counter
    with launch(binary, root, owner, relay) as host:
        desk, phone, tablet = [Client(host.port, host.pair(n)) for n in ("Desktop", "Phone", "Tablet")]
        devices = []
        for index, client in enumerate((phone, tablet), 1):
            token = str(index) * 64
            devices.append(grant(relay, token, index))
            client.register(token, devices[-1])
        require(presence(desk, 1, True), "desk for simultaneous claims")
        cards = {}
        for index in range(8):
            session = host.request("/agents", {"name": f"Elm {index}", "backend": "scripted"})["session"]
            card = ask(host, session, f"cold-{index}")
            wait_for_timer(root, relay, card, escalated=True)
            host.request("/agent-archive", {"session": session, "archived": True})
            cards[card] = session
    # This test changes only the due time of committed records in the
    # stopped disposable Host. --reminders measures the real desk interval.
    with contextlib.closing(sqlite3.connect(root / "data" / "fleet.db")) as db:
        records = db.execute("SELECT key,value FROM kv WHERE tbl='push-reminder'").fetchall()
        check(len(records), len(cards)*len(devices), "recipient list committed before restart")
        for key, value in records:
            record = json.loads(value)
            require(record["decision_id"] in cards, "unexpected reminder")
            record["due_ms"] = 1
            db.execute("UPDATE kv SET value=? WHERE tbl='push-reminder' AND key=?",
                       (json.dumps(record).encode(), key))
        db.commit()
    with launch(binary, root, owner, relay) as host:
        # Wait for claims, then use a fresh decision behind them as the FIFO
        # barrier. Do not access any of the archived chats before delivery.
        deadline = time.monotonic() + 40
        with contextlib.closing(sqlite3.connect((root / "data" / "fleet.db").as_uri() + "?mode=ro", uri=True)) as db:
            while db.execute("SELECT count(*) FROM kv WHERE tbl='push-reminder'").fetchone()[0]:
                require(time.monotonic() < deadline, "archived claims still pending")
                time.sleep(.04)
        marker = host.request("/agents", {"name": "Marker", "backend": "scripted"})["session"]
        barrier = ask(host, marker, "after-claims")
        for target in devices:
            expected_alert(relay, target, barrier, 30)
        expected = Counter((phone, card) for phone in devices for card in cards)
        actual = Counter((phone, item["payload"].get("decision_id")) for phone, item in relay.accepted.events
                         if item["pushType"] == "alert" and item["payload"].get("decision_id") in cards)
        archived = sum(row.get("archived_at") is not None for row in host.request("/agents/snapshot")["agents"]
                       if row["session"] in cards.values())
        emit("archive-recovery", archived=archived, claims=expected.total(), delivered=actual.total(),
             missing=(expected-actual).total(), extra=(actual-expected).total(), forced_due=True)
        check(archived, len(cards), "archived state preserved")
        require(expected == actual, "concurrent cold decision claims lost or duplicated")
        relay.check_unique()


def epoch_retries(binary, root, owner, relay):
    """A clear through an old alert remains necessary after a new process's clear."""
    from unread_push_loopback import launch
    with launch(binary, root, owner, relay) as host:
        keys = [host.pair(n) for n in ("Desktop", "Phone", "Tablet")]
        desk, phone, tablet = [Client(host.port, key) for key in keys]
        target = grant(relay, "a"*64, 1)
        phone.register("a"*64, target)
        session = host.request("/agents", {"backend": "scripted", "name": "June"})["session"]
        with contextlib.closing(Stream(tablet)) as live:
            previous = desk.notice(live, session, "old")
            relay.accepted_for(target, "notification_id", previous["notification_id"])
    with launch(binary, root, owner, relay) as host:
        desk, phone, tablet = [Client(host.port, key) for key in keys]
        relay.configure(target, "read", (429, 0, "push_rate_limited", None))
        old = tablet.mark(session, agent_id=previous["agent_id"], if_latest=1)
        check(old["order_epoch"], previous["order_epoch"], "old receipt")
        refused = relay.requests.wait(lambda r: r[3] == 429 and r[2]["payload"].get("kind") == "read",
                                      "old epoch refusal")
        current = desk.mark(session)
        require(current["order_epoch"] != old["order_epoch"], "expected distinct epochs")
        relay.accepted_read(target, current)
        # A second accepted retry in a separate chat is the time barrier.
        other = host.request("/agents", {"backend": "scripted", "name": "April"})["session"]
        relay.configure(target, "reply", (429, 0, "push_rate_limited", None))
        with contextlib.closing(Stream(phone)) as live:
            marker = desk.notice(live, other, "barrier")
            relay.accepted_for(target, "notification_id", marker["notification_id"])
        hits = [r for r in relay.requests.events if r[2]["payload"].get("kind") == "read"
                and r[2]["payload"].get("session") == session]
        old_hits = [r for r in hits if r[2]["payload"]["order_epoch"] == old["order_epoch"]]
        keys = {r[2]["collapseId"] for r in hits}
        emit("epoch-retry", attempted=len(hits), prior_accepted=sum(r[3] == 200 for r in old_hits),
             collapse_ids=len(keys))
        check(len(old_hits), 2, "old epoch read still owed")
        check(len(keys), 2, "unrelated clear cannot replace prior epoch")
        check(len(hits), 3, "no duplicate accepted clears")
        require(old_hits[-1][0] - refused[0] >= 1.95, "shortened old epoch retry")
        relay.accepted_read(target, old)
        # In one process a newer clear covers both. No retry of its predecessor.
        relay.configure(target, "read", (429, 0, "push_rate_limited", None))
        start = len(relay.requests.events)
        prior = tablet.mark(session)
        relay.requests.wait(lambda r: r[3] == 429, "same epoch refusal", start)
        newer = tablet.mark(session)
        relay.accepted_read(target, newer)
        relay.configure(target, "reply", (429, 0, "push_rate_limited", None))
        with contextlib.closing(Stream(phone)) as live:
            marker = desk.notice(live, other, "second-barrier")
            relay.accepted_for(target, "notification_id", marker["notification_id"])
        check(sum(r[2]["payload"].get("read_through_seq") == prior["read_through_seq"]
                  for r in relay.requests.events[start:]), 1, "covered retry not suppressed")
        emit("same-epoch", covered_retry=1, final_position=newer["chat_cursor"])
        relay.check_unique()


def clear_restart(binary, root, owner, relay):
    """Restore a refused clear and two queued clears without repeating an unknown send."""
    from unread_push_loopback import assert_cursor, launch
    release = threading.Event()
    try:
        with launch(binary, root, owner, relay) as host:
            keys = [host.pair(n) for n in ("Desktop", "Phone", "Tablet")]
            desk, phone, tablet = [Client(host.port, key) for key in keys]
            left, right = grant(relay, "a"*64, 1), grant(relay, "b"*64, 2)
            phone.register("a"*64, left)
            tablet.register("b"*64, right)
            first, second, marker = [host.request("/agents", {"backend": "scripted", "name": name})["session"]
                                     for name in ("Early", "Later", "Barrier")]
            with contextlib.closing(Stream(tablet)) as stream:
                events = [desk.notice(stream, name, name) for name in (first, second)]
                for event in events:
                    for token in (left, right):
                        relay.accepted_for(token, "notification_id", event["notification_id"])
            relay.configure(left, "read", (429, 0, "push_rate_limited", None))
            relay.configure(right, "read", (0, 0, "", release))
            read = desk.mark(first, agent_id=events[0]["agent_id"], if_latest=1)
            relay.requests.wait(lambda r: r[1] == left and r[3] == 429, "first read refused")
            relay.requests.wait(lambda r: r[1] == right and r[3] == 0, "second acknowledgement held")
            queued = desk.mark(second, agent_id=events[1]["agent_id"], if_latest=1)
            assert_cursor(tablet.row(second), 1, 1)
            with contextlib.closing(sqlite3.connect((root / "data" / "fleet.db").as_uri() + "?mode=ro",
                                                   uri=True)) as db:
                pending = [value for value, in db.execute("SELECT value FROM kv WHERE tbl='push-clear'")]
                for blob in pending:
                    require(all(k.encode() not in blob and v.encode() not in blob for k,v in relay.grants.items()),
                            "clear retained a token or grant")
                    require(b"reply " not in blob, "clear retained a preview")
    finally:
        release.set()
    with launch(binary, root, owner, relay) as host:
        desk, phone, tablet = [Client(host.port, key) for key in keys]
        for session, receipt, event in [(first,read,events[0]), (second,queued,events[1])]:
            assert_cursor(phone.row(session), 1, 1)
            check(tablet.mark(session, agent_id=event["agent_id"], if_latest=1), receipt, "original receipt")
        if pending:
            relay.accepted_read(left, read)
            for token in (left, right):
                relay.accepted_read(token, queued)
        barrier = desk.mark(marker)
        for token in (left, right):
            relay.accepted_read(token, barrier)
        cells = [(key, item["payload"]["session"]) for key,item in relay.accepted.events
                 if item["payload"].get("kind") == "read" and item["payload"]["session"] != marker]
        unknown = sum(r[1] == right and r[2]["payload"].get("kind") == "read"
                      and r[2]["payload"]["session"] == first for r in relay.requests.events)
        emit("clear-restart", pending=len(pending), recovered=len(cells), uncertain_attempts=unknown)
        check((len(pending), len(cells), unknown), (3, 3, 1), "unconfirmed and unattempted read recovery")
        require(set(cells) == {(left,first), (left,second), (right,second)}, "wrong restored clear recipient")
        relay.check_unique()


def read_transaction(binary, root, owner, relay):
    """A read must commit its counter, focus and covered reminders together."""
    from unread_push_loopback import assert_cursor, launch
    path = root / "data" / "fleet.db"
    with launch(binary, root, owner, relay) as host:
        keys = [host.pair(name) for name in ("Desktop", "Phone", "Tablet")]
        desk, phone, tablet = [Client(host.port, key) for key in keys]
        token = grant(relay, "a"*64, 1)
        phone.register("a"*64, token)
        name, old = [host.request("/agents", {"backend": "scripted", "name": n})["session"]
                     for n in ("Autumn", "Spring")]
        require(presence(desk, 1, True), "arm the reminder")
        with contextlib.closing(Stream(phone)) as live, contextlib.closing(sqlite3.connect(path)) as db:
            card = ask(host, name, "committed question")
            event = desk.notice(live, name, "newest")
            wait_for_timer(root, relay, card, escalated=True)
            # Sending as a person also moves focus. Switch passively
            # after the reply so the later /select must write focus.
            desk.request("/select", {"session": old, "read": False})
            agent = event["agent_id"]
            mark = {"session": name, "agent_id": agent, "if_latest": 1}

            def rows():
                return db.execute("""
                    SELECT tbl, key, value FROM kv WHERE (tbl='setting' AND key='focus')
                    OR (tbl='chat-cursor' AND key=?) OR tbl IN ('push-reminder','push-clear') ORDER BY tbl,key
                    """, (agent,)).fetchall()

            original = rows()
            check([t for t, _, _ in original], ["chat-cursor", "push-reminder", "setting"], "stored inputs")
            require(original[-1][2] == tablet.row(old)["agent_id"].encode(), "wrong initial focus")
            # Fail the cursor after reminder deletion, then fail the final
            # focus write after both earlier writes would have succeeded.
            for condition, route, body in [
                ("NEW.tbl='chat-cursor'", "/chat-read", mark),
                ("NEW.tbl='setting' AND NEW.key='focus'", "/select", {"session": name}),
            ]:
                db.execute(f"""CREATE TRIGGER no_read BEFORE INSERT ON kv WHEN {condition}
                    BEGIN SELECT RAISE(ABORT, 'fixture read rollback'); END""")
                db.commit()
                try:
                    reply = desk.request(route, body, expected=(503,))
                    require("fixture read rollback" in reply["error"], "wrong refusal")
                    require(rows() == original, "partial transaction on disk")
                    assert_cursor(tablet.row(name), 1, 0)
                finally:
                    db.execute("DROP TRIGGER no_read")
                    db.commit()
            # Barriers through both the stream and Apple sender come after
            # the failed writes. Neither can have announced a successful read.
            boundary = tablet.mark(old)
            relay.accepted_read(token, boundary)
            live.wait(lambda e: e.get("session") == old and e["type"] == "chat-read", "read barrier")
            require(not any(e.get("session") == name and e["type"] in ("agent-focus", "chat-read")
                            for e in live.events), "failed read published")
            require(not any(item["payload"].get("kind") == "read" and item["payload"].get("session") == name
                            for _, item in relay.accepted.events), "a failed read cleared the phone")
    with launch(binary, root, owner, relay) as host:
        desk, phone, tablet = [Client(host.port, key) for key in keys]
        assert_cursor(phone.row(name), 1, 0)
        wait_for_timer(root, relay, card, escalated=True)
        receipt = desk.request("/chat-read", mark)
        relay.accepted_read(token, receipt)
        check(tablet.request("/chat-read", mark), receipt, "idempotent receipt after a retry")
        relay.accepted_read(token, desk.mark(old))
        assert_cursor(phone.row(name), 1, 1)
        with contextlib.closing(sqlite3.connect(path.as_uri()+"?mode=ro", uri=True)) as db:
            check(db.execute("SELECT count(*) FROM kv WHERE tbl='push-reminder'").fetchone()[0], 0,
                  "the recovered read did not cancel its question")
        clears = sum(item["payload"].get("kind") == "read" and item["payload"].get("session") == name
                     for _, item in relay.accepted.events)
        check(clears, 1, "one clear across rollback, recovery and duplicate HTTP read")
        emit("read-transaction", rollbacks=2, early_clears=0, recovered_clears=clears, through=1)


def store_recovery(binary, root, owner, relay):
    """Inject a pre-delete failure for one reminder, without restarting the process."""
    from unread_push_loopback import launch
    with launch(binary, root, owner, relay) as host:
        phone = Client(host.port, host.pair("Phone"))
        desk = Client(host.port, host.pair("Desktop"))
        token = grant(relay, "a"*64, 1)
        phone.register("a"*64, token)
        session = host.request("/agents", {"backend": "scripted", "name": "Summer"})["session"]
        other = host.request("/agents", {"backend": "scripted", "name": "Winter"})["session"]
        with contextlib.closing(sqlite3.connect(root / "data" / "fleet.db")) as db:
            # Fail all three cold claims and wait for their specific errors.
            # The hook never touches a database outside the disposable home.
            db.execute("""CREATE TRIGGER lab_claim BEFORE DELETE ON kv WHEN OLD.tbl = 'push-reminder'
                BEGIN SELECT RAISE(ABORT, 'lab temporary failure'); END""")
            db.commit()
            try:
                retry = ask(host, other, "retry")
                read = ask(host, session, "read")
                closed = ask(host, other, "withdraw")
                # A regular read of a separate chat can pass the blocked
                # claims. It has no outstanding reminders in the test.
                barrier = host.request("/agents", {"backend": "scripted", "name": "Barrier"})["session"]
                relay.accepted_read(token, desk.mark(barrier))
                require(b"lab temporary failure" in (root / "host.log").read_bytes(), "failed delete not observed")
                check(db.execute("SELECT count(*) FROM kv WHERE tbl='push-reminder'").fetchone()[0],
                      3, "fault retained every claim")
                require(not any(r[2]["payload"].get("decision_id") for r in relay.requests.events),
                        "send before local claim")
            finally:
                db.execute("DROP TRIGGER lab_claim")
                db.commit()
            desk.mark(session)
            withdraw(host, other, closed)
            marker = ask(host, barrier, "barrier")
            expected_alert(relay, token, marker, 20)
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                if not db.execute("SELECT count(*) FROM kv WHERE tbl='push-reminder'").fetchone()[0]:
                    break
                time.sleep(.05)
            relay.accepted_read(token, desk.mark(barrier))
            calls = [row[2]["payload"].get("decision_id") for row in relay.requests.events
                     if row[2]["pushType"] == "alert"]
            emit("local-claim", recovered=calls.count(retry), read=calls.count(read),
                 withdrawn=calls.count(closed), restart=False)
            check((calls.count(retry), calls.count(read), calls.count(closed)), (1, 0, 0),
                  "recheck the same durable key and respect cancellation")
            check(db.execute("SELECT count(*) FROM kv WHERE tbl='push-reminder'").fetchone()[0],
                  0, "no orphan timers")
            relay.check_unique()


def helper_snooze(binary, root, owner, relay):
    """Test snooze both before publication and between publication and dispatch."""
    from unread_push_loopback import launch
    with launch(binary, root, owner, relay) as host, contextlib.closing(Stream(host)) as stream:
        phone = Client(host.port, host.pair("Phone"))
        token = grant(relay, "a"*64, 1)
        phone.register("a"*64, token)
        host.request("/notification-settings", {"events": {"helper_report": True}})
        maker = host.request("/agents", {"backend": "scripted", "name": "Maker"})["session"]
        other = host.request("/agents", {"backend": "scripted", "name": "Barrier"})["session"]

        def report(index):
            helper = host.request("/agents", {"name": f"Child {index}", "backend": "scripted",
                                  "parent": maker, "role": "helper"})["session"]
            host.request("/send", {"session": maker, "sender": helper, "origin": "agent",
                                   "text": "Report", "client_msg_id": f"helper-{index}"})
            check(host.request("/agent-helper-state?session=" + helper)["helper_state"], "reported", "report state")
            return helper

        def snooze():
            host.request("/agent-snooze", {"session": maker, "snoozed_until": int(time.time()*1000)+60000})

        enabled = report(1)
        announced = stream.wait(lambda e: e.get("helper_session") == enabled and e.get("event") == "helper_report",
                                "opted-in report")
        require(not announced["unread"] and not announced["badge"], "helper marks")
        relay.accepted_for(token, "notification_id", announced["notification_id"])
        hold = threading.Event()
        relay.configure(token, "reply", (200, 200, "", hold))
        try:
            first = host.notice(stream, other, "hold")
            relay.requests.wait(lambda r: r[2]["payload"].get("notification_id") == first["notification_id"],
                                "held unrelated alert")
            started = report(2)
            stream.wait(lambda e: e.get("helper_session") == started and e.get("event") == "helper_report",
                        "already queued helper")
            snooze()
            muted = report(3)
        finally:
            hold.set()
        receipt = host.mark(other)
        relay.accepted_read(token, receipt)
        stream.wait(lambda e: e.get("type") == "chat-read" and e.get("read_through_seq") == receipt["read_through_seq"],
                    "stream flush")
        alerts = [r[2]["payload"].get("helper_session") for r in relay.requests.events
                  if r[2]["payload"].get("event") == "helper_report"]
        muted_events = sum(e.get("helper_session") == muted and e.get("event") == "helper_report"
                           for e in stream.events)
        row = phone.row(maker)
        emit("helper-snooze", enabled=alerts.count(enabled), after_admission=alerts.count(started),
             muted_alerts=alerts.count(muted), muted_events=muted_events, snoozed=bool(row.get("snoozed_until")))
        check(alerts, [enabled], "only opted-in, awake report")
        check(muted_events, 0, "snoozed SSE")
        require(row.get("snoozed_until") and not row.get("chat_cursor"), "report woke or badged parent")


def set_due(root, at):
    """Change due times in a stopped fixture without changing owner, order or revision."""
    with contextlib.closing(sqlite3.connect(root / "data" / "fleet.db")) as db:
        rows = db.execute("SELECT key,value FROM kv WHERE tbl='push-reminder'").fetchall()
        for key, value in rows:
            row = json.loads(value)
            row["due_ms"] = at[row["decision_id"]]
            db.execute("UPDATE kv SET value=? WHERE tbl='push-reminder' AND key=?",
                       (json.dumps(row).encode(), key))
        db.commit()
        return len(rows)


def intervening_restarts(binary, root, owner, relay):
    """Read two replies after both original processes have gone away."""
    from unread_push_loopback import launch
    with launch(binary, root, owner, relay) as host:
        keys = [host.pair(name) for name in ("Desktop", "Phone", "Tablet")]
        desk, phone, tablet = [Client(host.port, key) for key in keys]
        target = grant(relay, "a"*64, 1)
        phone.register("a"*64, target)
        require(presence(desk, 1, True), "arm first desk")
        earlier, later = [host.request("/agents", {"name": name, "backend": "scripted"})["session"]
                          for name in ("Pine", "Aspen")]
        with contextlib.closing(Stream(tablet)) as live:
            before = ask(host, earlier, "before-restart")
            first = desk.notice(live, later, "before-restart")
        wait_for_timer(root, relay, before, escalated=True, attempt=0)
    with launch(binary, root, owner, relay) as host:
        desk, _, tablet = [Client(host.port, key) for key in keys]
        require(presence(desk, 2, True), "arm second desk")
        with contextlib.closing(Stream(tablet)) as live:
            second = desk.notice(live, earlier, "after-restart")
            after = ask(host, later, "after-restart")
        wait_for_timer(root, relay, after, escalated=True, attempt=0)
        require(first["order_epoch"] != second["order_epoch"], "expected two process epochs")
    with launch(binary, root, owner, relay) as host:
        tablet = Client(host.port, keys[2])
        for session, event in [(earlier, second), (later, first)]:
            read = tablet.mark(session, agent_id=event["agent_id"], if_latest=1)
            check(read["order_epoch"], event["order_epoch"], "read retains the original epoch")
            relay.accepted_read(target, read)
        with contextlib.closing(sqlite3.connect((root / "data" / "fleet.db").as_uri() + "?mode=ro",
                                               uri=True)) as db:
            pending = [json.loads(value)["decision_id"] for value, in db.execute(
                "SELECT value FROM kv WHERE tbl='push-reminder'")]
    # Deliver the remaining timers with the first card ordered before
    # the control. The original dates and identities are left intact.
    check(set_due(root, {before: 1, after: int(time.time()*1000) + 3500}), len(pending), "pending rows")
    with launch(binary, root, owner, relay) as host:
        expected_alert(relay, target, after, 45)
        relay.accepted_read(target, host.mark(later))
        cards = [item["payload"]["decision_id"] for t, item in relay.accepted.events
                 if t == target and item["payload"].get("decision_id") and item["pushType"] == "alert"]
        emit("intervening-restarts", earlier_pending=before in pending, later_pending=after in pending,
             earlier_received=cards.count(before), later_received=cards.count(after))
        check(pending, [after], "a later displayed reply must cover the older question across restarts")
        check(cards, [after], "only the later question is still due")


def covered_refusal(binary, root, owner, relay):
    """Do not resurrect a claimed question after a guarded read through an old reply."""
    from unread_push_loopback import launch
    with launch(binary, root, owner, relay) as host:
        keys = [host.pair(name) for name in ("Desktop", "Phone", "Tablet")]
        desk, phone, tablet = [Client(host.port, key) for key in keys]
        target = grant(relay, "a"*64, 1)
        phone.register("a"*64, target)
        require(presence(desk, 1, True), "arm desk")
        earlier, later = [host.request("/agents", {"name": name, "backend": "scripted"})["session"]
                          for name in ("Earlier", "Later")]
        with contextlib.closing(Stream(tablet)) as live:
            before = ask(host, earlier, "before")
            first = desk.notice(live, earlier, "first")
            second = desk.notice(live, later, "second")
            after = ask(host, later, "after")
        for decision in [before, after]:
            wait_for_timer(root, relay, decision, escalated=True, attempt=0)
    count = set_due(root, {before: 1, after: int(time.time()*1000) + 4500})
    check(count, 2, "two delayed questions")
    release = threading.Event()
    relay.configure(target, "needs_you", (429, 0, "push_rate_limited", release))
    with launch(binary, root, owner, relay) as host:
        tablet = Client(host.port, keys[2])
        try:
            relay.requests.wait(lambda r: r[2]["payload"].get("decision_id") == before and r[3] == 429,
                                "claim the earlier question in the new epoch")
            for session, event in [(earlier, first), (later, second)]:
                read = tablet.mark(session, agent_id=event["agent_id"], if_latest=1)
                check(read["order_epoch"], event["order_epoch"], "original popup epoch")
        finally:
            release.set()
        expected_alert(relay, target, after, 30)
        # Place the time barrier after both the old 2s retry and the later
        # question. Any covered retry has now passed the Apple sender.
        relay.accepted_read(target, host.mark(later))
        offered = [r[2]["payload"].get("decision_id") for r in relay.requests.events
                   if r[2]["pushType"] == "alert"]
        emit("covered-refusal", earlier_attempts=offered.count(before), later_delivered=offered.count(after))
        check(offered.count(before), 1, "prior-epoch receipt failed to cancel a refused claim")
        check(offered.count(after), 1, "read consumed a newer question")
        relay.check_unique()


def connector_card(binary, root, owner, relay, signed=False, *, with_reply=False):
    """A synthetic connector card is open-only even after an archived restart."""
    from unread_push_loopback import launch
    from unread_push_fcm import Fcm

    sample = "fixture-only-argument"
    question = "Allow lab-only to run fixture once?"
    title = "Connector approval"

    def open_only(data):
        require(sample not in json.dumps(data), "the notification included the card context")
        require(not data.get("options") and not data.get("response_type"), "notification offered a direct answer")
        require(not data.get("chat_cursor"), "a question advanced the reply cursor")
        require(not data.get("category") and not data.get("aps", {}).get("category"),
                "question registered a direct answer category")

    with Fcm(relay) as fcm:
        with launch(binary, root, owner, relay) as host, contextlib.closing(Stream(host)) as stream:
            pairings = [host.pair(n) for n in ("Desktop", "Phone", "Android")]
            desktop, phone, android = [Client(host.port, k) for k in pairings]
            target = relay.target if signed else grant(relay, "a" * 64, 1)
            phone.register("a" * 64, target, "sandbox")
            token = "android-disposable-approval"
            fcm.register(android, token)
            session = host.request("/agents", {"name": "Clover", "backend": "scripted"})["session"]
            require(presence(desktop, 1, True), "desk did not become active")
            card = host.request("/decisions", {
                "session": session, "title": title, "question": question,
                "context": json.dumps({"name": sample}), "yes_label": "Allow once", "no_label": "Deny",
                "payload": {"oauth_connector": "lab-only", "tool": "fixture"},
                "expires_at": int(time.time() * 1000) + 900_000,
                "response_type": "approval", "priority_reason": "The fixture is waiting", "blocks_progress": True,
            }, expected=(201,))["artifact"]
            decision = card["decision"]["decision_id"]
            event = stream.wait(lambda e: e["type"] == "user-notification" and e.get("decision_id") == decision,
                                "connector approval on the desk")
            open_only(event)
            check((event["title"], event["preview"]), (title, question), "desktop heading and question")
            wait_for_timer(root, relay, decision, escalated=True)
            host.request("/agent-archive", {"session": session, "archived": True})
        # Accelerate only this isolated fixture, with both Host processes stopped.
        check(set_due(root, {decision: 1}), 2, "pending phone reminders")
        with launch(binary, root, owner, relay) as host:
            apple = relay.accepted_for(target, "decision_id", decision)
            data = fcm.wait(token, apple)[2]
            for text in (apple["aps"]["alert"], data):
                check((text["subtitle"], text["body"]), (title, question), "restored question")
            for frame in (apple, data):
                open_only(frame)
                check(frame["decision_id"], decision, "delivery kept the original question")
                check(frame["artifact_id"], card["artifact_id"], "Open targets the original card")
                check(frame["agent_id"], card["agent_id"], "delivery kept the owner")
                check(int(frame["revision"]), card["decision"]["revision"], "delivery kept the revision")
            emit("connector-reminder", archived=True, recovered=2, direct_buttons=0, context_exposed=False)
            # Answering prompts the scripted agent for a separate reply. Mute
            # it now, before either cold lookup. A mute must not block the
            # dismissal of a question which has already reached both phones.
            require(not host.row(session).get("chat_cursor"), "reminder advanced the reply cursor")
            if not with_reply:
                host.request("/agent-mute", {"session": session, "muted": True})
        # Opening the card must be the first access to this book. A transcript
        # fetch or an earlier resolution can otherwise hide a missing route.
        with launch(binary, root, owner, relay) as host:
            phone = Client(host.port, pairings[1])
            details = phone.request("/artifacts/" + apple["artifact_id"], expected=(200, 404))
            opened = details.get("artifact")
            emit("connector-open", cold=True, opened=bool(opened))
            if opened:
                check(opened["agent_id"], card["agent_id"], "archived card owner")
                check(opened["artifact_id"], apple["artifact_id"], "archived card identity")
                for field in ("decision_id", "revision", "question", "context", "yes_label", "no_label"):
                    check(opened["decision"][field], card["decision"][field], "full card " + field)
                require(phone.row(session).get("archived_at") is not None, "Open restored the archived chat")
        # Resolve before reading a roster or its artifacts on this new Host.
        # This synthetic decision has no external action behind it.
        with launch(binary, root, owner, relay) as host:
            phone = Client(host.port, pairings[1])
            request = "/decisions/" + decision
            reply = phone.request(request + "/resolve", {
                "choice": "rejected", "expected_revision": apple["revision"], "undo_ms": 5000,
            })
            check(reply["changed"], True, "the archived approval was not answered")
            resolved = reply["artifact"]["decision"]
            check(resolved["status"], "rejected", "resolution must not wait for Undo")
            phone.request(request + "/undo", {"expected_revision": resolved["revision"]}, expected=(409,))
            require(phone.row(session).get("archived_at") is not None, "answer restored the chat")

            def dismisses_card(frame):
                return frame.get("kind") == "read" and frame.get("decision_id") == decision

            apple_clear = relay.match(target, dismisses_card)
            android_clear = fcm.calls.wait(
                lambda row: row[1] == token and row[3] == 200 and dismisses_card(row[2]), "Android card clear",
            )[2]
            for frame in (apple_clear, android_clear):
                check(frame["session"], session, "dismissal session")
                require(not ({"chat_cursor", "read_through_seq"} & frame.keys()), "card cleared a reply")
            if with_reply:
                deadline = time.monotonic() + 30
                while not (row := phone.row(session)).get("chat_cursor_message_id"):
                    require(time.monotonic() < deadline, "missing independent agent reply")
                    time.sleep(.05)
                turns = phone.request("/log?session=" + session)["turns"]
                source = next(t for t in turns if t["id"] == row["chat_cursor_message_id"])
                check(source["role"], "assistant", "only the follow-up reply advances the cursor")
                check(source["revision"], row["chat_cursor_message_revision"], "exact follow-up revision")
                check(row["chat_cursor"], {"latest": 1, "read_through": 0}, "one independent reply")
            else:
                require(not phone.row(session).get("chat_cursor"), "answer changed the chat unread position")
            if with_reply:
                check(sum(item["pushType"] == "alert" and item["payload"].get("decision_id") == decision
                          for _, item in relay.accepted.events), 1, "duplicate Apple question")
            else:
                check(relay.check_unique(), 1, "one Apple question")
            check(sum(dismisses_card(row[2]) for row in fcm.calls.events), 1, "one Android card dismissal")
            check(sum(row[2].get("decision_id") == decision and row[2].get("kind") != "read"
                      for row in fcm.calls.events), 1, "duplicate Android question")
            emit("connector-resolution", immediate=True, undo_refused=True, restored=False, targeted_clears=2)
            require(opened, "cold Open could not retrieve the question promised by the alert")


def cold_card(binary, root, owner, relay):
    """A delivered notification remains actionable without opening the archived agent."""
    from unread_push_loopback import launch
    with launch(binary, root, owner, relay) as host:
        keys = [host.pair(name) for name in ("Desktop", "Phone")]
        desk, phone = [Client(host.port, key) for key in keys]
        target = grant(relay, "a"*64, 1)
        phone.register("a"*64, target)
        active, held, typed = [host.request("/agents", {"backend": "scripted", "name": name})["session"]
                               for name in ("Delivered", "Withdrawn", "Typed")]
        delivered = ask(host, active, "decision")
        notice = relay.accepted_for(target, "decision_id", delivered)
        approval = ask(host, typed, "typed")
        prompt = relay.accepted_for(target, "decision_id", approval)
        require(presence(desk, 1, True), "desk before archive")
        pending = ask(host, held, "pending")
        wait_for_timer(root, relay, pending, escalated=True)
        for session in (active, held, typed):
            host.request("/agent-archive", {"session": session, "archived": True})
    with launch(binary, root, owner, relay) as host:
        desk, phone = [Client(host.port, key) for key in keys]
        # Each action is the first access to its archived book since boot.
        choice = {"choice": "accepted", "expected_revision": notice["revision"]}
        answer = phone.request("/decisions/" + delivered + "/resolve", choice, expected=(200, 409))
        taken = host.request("/decisions/" + pending + "/withdraw", {"session": held}, expected=(200, 409))
        # Android verifies the recipient and matches typed text before resolving.
        check(phone.request("/server-info")["server_id"], relay.host, "notification Host")
        check(phone.request("/agents/" + typed)["agent_id"], prompt["agent_id"], "notification owner")
        typed_path = "/decisions/" + approval
        match = phone.request(typed_path + "/match", {"text": "Yes"}, expected=(200, 409))
        emit("cold-actions", resolved=bool(answer.get("changed")), withdrawn=bool(taken.get("changed")),
             matched=match.get("choice") == "accepted")
        require(answer.get("changed") and taken.get("changed"), "cold archived card not found")
        check(match, {"kind": "approval", "choice": "accepted"}, "cold approval match")
        phone.request(typed_path + "/resolve", choice | {"expected_revision": 12}, expected=(409,))
        result = phone.request(typed_path + "/resolve",
                               {"choice": match["choice"], "expected_revision": prompt["revision"]})
        require(result["changed"], "typed answer did not reach the archived agent")
        check(answer["artifact"]["decision"]["status"], "accepted", "one approval")
        phone.request("/decisions/unrelated/match", {"text": "Yes"}, expected=(409,))
        replay = phone.request("/decisions/" + delivered + "/resolve", choice | {"expected_revision": 12})
        check(replay["changed"], False, "the same answer is an idempotent replay")
        phone.request("/decisions/" + delivered + "/resolve", choice | {"choice":"rejected"}, expected=(409,))
        phone.request("/decisions/unrelated/resolve", choice, expected=(409,))
        require(all(desk.row(session).get("archived_at") is not None for session in (active, held, typed)),
                "notification action restored a chat")
        relay.accepted_for(target, "decision_id", pending)
        check(sum(item["payload"].get("decision_id") == pending and item["pushType"] == "alert"
                  for _, item in relay.accepted.events), 0, "withdrawn card alerted")
        relay.check_unique()


def card_clear_restart(binary, root, owner, relay):
    """A withdrawal and a chat read must survive independently behind a slow recipient."""
    from unread_push_loopback import launch
    pause = threading.Event()
    try:
        with launch(binary, root, owner, relay) as host:
            keys = [host.pair(n) for n in ("Desktop", "Phone", "Tablet", "Later phone")]
            desk, phone, tablet, later = [Client(host.port, key) for key in keys]
            targets = [grant(relay, c * 64, n) for n, c in enumerate("abc", 1)]
            for client, c, token in zip((phone, tablet), "ab", targets[:2]):
                client.register(c * 64, token)
            session, slow = [host.request("/agents", {"name": n, "backend": "scripted"})["session"]
                             for n in ("Card", "Busy")]
            card = ask(host, session, "dismissed elsewhere")
            for token in targets[:2]:
                expected_alert(relay, token, card, 40)
            relay.configure(targets[0], "reply", (0, 0, "", pause))
            with contextlib.closing(Stream(tablet)) as live:
                notice = desk.notice(live, slow, "hold-apple")
                relay.requests.wait(lambda r: r[1] == targets[0] and r[3] == 0 and
                                    r[2]["payload"].get("notification_id") == notice["notification_id"],
                                    "block Apple submissions")
                withdraw(host, session, card)
                receipt = desk.mark(session)
                later.register("c" * 64, targets[2])
                with contextlib.closing(sqlite3.connect((root / "data" / "fleet.db").as_uri()+"?mode=ro",
                                                       uri=True)) as db:
                    rows = db.execute("SELECT count(*) FROM kv WHERE tbl='push-clear'").fetchone()[0]
                require(not any(r[2]["payload"].get("kind") == "read" for r in relay.requests.events),
                        "fixture lost its hold before restart")
    finally:
        pause.set()
    with launch(binary, root, owner, relay) as host:
        # A final marker on the same sender orders all the boot claims.
        marker = host.mark(slow)
        for token in targets:
            relay.accepted_read(token, marker)
        if rows:
            for token in targets[:2]:
                relay.accepted_read(token, receipt)
        sent = [(token, item["payload"]) for token, item in relay.accepted.events
                if item["payload"].get("kind") == "read" and item["payload"]["session"] == session]
        cards = [t for t, p in sent if p.get("decision_id") == card]
        chats = [t for t, p in sent if p.get("chat_cursor") == receipt["chat_cursor"]]
        emit("card-clear-restart", pending=rows, decisions=len(cards), chats=len(chats),
             unrelated=sum(t == targets[2] for t, _ in sent))
        check((rows, len(sent), len(cards), len(chats)), (4, 4, 2, 2), "both kinds of dismissal must recover")
        require(set(cards) == set(chats) == set(targets[:2]), "wrong original dismissal recipients")
        require(all("read_through_seq" not in p for _, p in sent if p.get("decision_id") == card),
                "decision dismissal became a chat read")
        relay.check_unique()


def pending_owner(db, card):
    stored = db.execute("SELECT value FROM kv WHERE tbl='kept.decision-owner' AND key=?", (card,)).fetchone()
    if stored is None:
        return None
    return json.loads(stored[0]) if stored[0].startswith(b"{") else {"legacy": True}


def wait_until(check_ready, description, timeout=30):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if check_ready():
            return
        time.sleep(.02)
    raise AssertionError("timeout waiting for " + description)


def interrupted_action(binary, root, owner, relay, after, fail_recovery=False):
    """Kill the Host on either side of the agent commit, before the HTTP receipt."""
    from unread_push_loopback import launch
    from unread_push_fcm import Fcm

    outcome = []

    def take_back():
        try:
            withdraw(host, session, card)
        except OSError:
            outcome.append("disconnected")
        except Exception as error:
            outcome.append(type(error).__name__)
        else:
            outcome.append("acknowledged")

    def apple_clears():
        return [item["payload"] for _, item in relay.accepted.events if item["payload"].get("kind") == "read"
                and item["payload"].get("decision_id") == card]

    def android_clears():
        return [data for _, _, data, status, *_ in fcm.calls.events if status == 200
                and data.get("kind") == "read" and data.get("decision_id") == card]

    with Fcm(relay) as fcm:
        # Keep the database locks until the stopped process has actually exited.
        with contextlib.ExitStack() as locks, launch(binary, root, owner, relay) as host:
            phone, android = [Client(host.port, host.pair(n)) for n in ("Apple", "Android")]
            target = grant(relay, "a" * 64, 1)
            phone.register("a" * 64, target)
            token = "android-disposable-interrupted"
            fcm.register(android, token)
            agent = host.request("/agents", {"backend": "scripted", "name": "Willow"})
            session = agent["session"]
            card = ask(host, session, "unfinished")
            notice = relay.accepted_for(target, "decision_id", card)
            fcm.wait(token, notice)
            path = "/artifacts/" + notice["artifact_id"]
            host.request("/agent-mute", {"session": session, "muted": True})
            host.request("/agent-archive", {"session": session, "archived": True})
            fleet = locks.enter_context(contextlib.closing(sqlite3.connect(root / "data" / "fleet.db")))
            entry = pending_owner(fleet, card)
            require(entry and not entry.get("closing"), "initial question index")
            # The older Host has no preparation step. To reproduce its lost
            # dismissal, hold just the fleet writer while the agent commits.
            legacy = entry.get("legacy", False)
            if legacy:
                require(after, "a before-commit check requires preparation")
                fleet.execute("BEGIN IMMEDIATE")
            else:
                log = root / "data" / "agents" / notice["agent_id"] / "log.db"
                require(log.is_file(), "missing original actor database")
                actor = locks.enter_context(contextlib.closing(sqlite3.connect(log)))
                actor.execute("BEGIN IMMEDIATE")
            worker = threading.Thread(target=take_back, daemon=True)
            worker.start()
            if not legacy:
                wait_until(lambda: bool((pending_owner(fleet, card) or {}).get("closing")),
                           "prepared phone dismissals", 4)
                prepared = pending_owner(fleet, card)["closing"]
                check(len(prepared), 2, "one prepared dismissal per phone")
                require(all(x not in json.dumps(prepared) for x in (token, "a" * 64, target, "unfinished")),
                        "private fields in the durable preparation")
                if after:
                    fleet.execute("BEGIN IMMEDIATE")
                    actor.rollback()
            if after:
                wait_until(lambda: host.request(path)["artifact"]["decision"]["status"] == "cancelled",
                           "agent committed while fleet writer held", 4)
            else:
                check(host.request(path)["artifact"]["decision"]["status"], "pending", "uncommitted decision")
            require(worker.is_alive() and not outcome, "action acknowledged before crash")
            check((apple_clears(), android_clears()), ([], []), "early dismissal")
            emit("approval-crash", committed=after, prepared=not legacy, acknowledged=False, early_clears=0)
        worker.join(10)
        check(outcome, ["disconnected"], "request interrupted by process exit")
        if fail_recovery:
            # Force the first local commit at startup to fail. No submission
            # can be made until both the ownership and clear writes commit.
            with contextlib.closing(sqlite3.connect(root / "data" / "fleet.db")) as db:
                db.execute("""CREATE TRIGGER fail_recovery BEFORE INSERT ON kv WHEN NEW.tbl='push-clear'
                              BEGIN SELECT RAISE(ABORT, 'fixture dismissal unavailable'); END""")
                db.commit()
        with launch(binary, root, owner, relay) as host, contextlib.closing(
                sqlite3.connect((root / "data" / "fleet.db").as_uri() + "?mode=ro", uri=True)) as db:
            if fail_recovery:
                wait_until(lambda: b"fixture dismissal unavailable" in (root / "host.log").read_bytes(),
                           "failure of the first recovered transaction")
                require(pending_owner(db, card).get("closing"), "lost preparation during storage failure")
                check((apple_clears(), android_clears()), ([], []), "submitted before recovery write")
                with contextlib.closing(sqlite3.connect(root / "data" / "fleet.db")) as writable:
                    writable.execute("DROP TRIGGER fail_recovery")
                    writable.commit()
                emit("approval-store-restored", prepared=True, early_submissions=0)
            if after:
                # Only both providers receiving this exact dismissal counts.
                try:
                    wait_until(lambda: apple_clears() and android_clears(), "both recovered dismissals")
                finally:
                    emit("approval-recovery", committed=True, apple=len(apple_clears()), android=len(android_clears()),
                         indexed=pending_owner(db, card) is not None)
                check(pending_owner(db, card), None, "finished owner retired")
            else:
                wait_until(lambda: (row := pending_owner(db, card)) is not None and not row.get("closing"),
                           "uncommitted action released without retiring the owner")
                check(host.request(path)["artifact"]["decision"]["status"], "pending", "open after crash")
                check((apple_clears(), android_clears()), ([], []), "recovery closed an unanswered question")
                emit("approval-recovery", committed=False, apple=0, android=0, indexed=True)
                withdraw(host, session, card)
                wait_until(lambda: apple_clears() and android_clears(), "both dismissals after explicit withdrawal")
            require(host.row(session).get("archived_at") is not None, "recovery restored a chat")
        with launch(binary, root, owner, relay) as host:
            # A subsequent independent read is the delivery barrier on both paths.
            receipt = host.mark(session)
            relay.accepted_read(target, receipt)
            fcm.wait(token, receipt)
            check((len(apple_clears()), len(android_clears())), (1, 1), "duplicate question dismissal")
            check(relay.check_unique(), 1, "question replayed after closure")
            emit("approval-finished", automatic=after, restarts=2, targeted=2, duplicates=0)


def interrupted_undo(binary, root, owner, relay):
    """Interrupt Undo after its commit. A warmed book must not conceal a missing index."""
    from unread_push_loopback import launch
    outcome = []

    def undo():
        try:
            host.request("/decisions/" + card + "/undo", {"expected_revision": held["revision"]})
        except OSError:
            outcome.append("disconnected")
        except Exception as error:
            outcome.append(type(error).__name__)
        else:
            outcome.append("acknowledged")

    with contextlib.ExitStack() as locks, launch(binary, root, owner, relay) as host:
        phone = Client(host.port, host.pair("Apple"))
        target = grant(relay, "a" * 64, 1)
        phone.register("a" * 64, target)
        agent = host.request("/agents", {"backend": "scripted", "name": "Reed"})
        session = agent["session"]
        card = ask(host, session, "take-back")
        notice = relay.accepted_for(target, "decision_id", card)
        path = "/artifacts/" + notice["artifact_id"]
        host.request("/agent-archive", {"session": session, "archived": True})
        reply = host.request("/decisions/" + card + "/resolve", {
            "choice": "rejected", "expected_revision": notice["revision"], "undo_ms": 8000,
        })
        held = reply["artifact"]["decision"]
        until = held["undo_until"]
        relay.match(target, lambda p: p.get("kind") == "read" and p.get("decision_id") == card)
        fleet = locks.enter_context(contextlib.closing(sqlite3.connect(root / "data" / "fleet.db")))
        log = root / "data" / "agents" / notice["agent_id"] / "log.db"
        require(log.is_file(), "missing agent database")
        actor = locks.enter_context(contextlib.closing(sqlite3.connect(log)))
        actor.execute("BEGIN IMMEDIATE")
        worker = threading.Thread(target=undo, daemon=True)
        worker.start()
        wait_until(lambda: bool((pending_owner(fleet, card) or {}).get("closing")), "Undo prepared", 4)
        fleet.execute("BEGIN IMMEDIATE")
        actor.rollback()
        wait_until(lambda: host.request(path)["artifact"]["decision"]["status"] == "pending",
                   "reopened while the writer is held", 4)
        require(worker.is_alive() and time.time() * 1000 < until, "Undo window missed")
        emit("undo-crash", reopened=True, acknowledged=False)
    worker.join(10)
    check(outcome, ["disconnected"], "Undo interrupted before acknowledgement")
    time.sleep(max(0, until / 1000 - time.time()) + .1)
    with launch(binary, root, owner, relay), contextlib.closing(
            sqlite3.connect((root / "data" / "fleet.db").as_uri() + "?mode=ro", uri=True)) as db:
        wait_until(lambda: not (pending_owner(db, card) or {}).get("closing"), "reconcile interrupted Undo")
        row = pending_owner(db, card)
        retained = bool(row and not row["held"])
    # The first recovery can warm the agent view even if it lost the
    # lookup. Stop again without fetching the transcript or the roster.
    with launch(binary, root, owner, relay) as host:
        opened = host.request(path, expected=(200, 404)).get("artifact")
        emit("undo-recovery", indexed=retained, opened=bool(opened), restarts=2)
        require(retained and opened, "reopened question vanished after its former hold elapsed")
        check(opened["decision"]["status"], "pending", "Undo did not survive")
        check(opened["decision"]["revision"], held["revision"] + 1, "reopened revision")
        require(host.row(session).get("archived_at") is not None, "Undo restored the archive")
        check(sum(item["payload"].get("kind") == "read" and item["payload"].get("decision_id") == card
                  for _, item in relay.accepted.events), 1, "another clear for the reopened question")
        withdraw(host, session, card)


def card_expiry(binary, root, owner, relay):
    """An already-delivered question times out while the archived owner is asleep."""
    from unread_push_loopback import launch
    with launch(binary, root, owner, relay) as host:
        phone = Client(host.port, host.pair("Apple"))
        target = grant(relay, "a" * 64, 1)
        phone.register("a" * 64, target)
        session = host.request("/agents", {"backend": "scripted", "name": "Iris"})["session"]
        expires = int(time.time() * 1000) + 15_000
        card = host.request("/decisions", {
            "session": session, "title": "Iris", "question": "Keep the draft?",
            "response_type": "approval", "expires_at": expires,
        }, expected=(201,))["artifact"]["decision"]["decision_id"]
        relay.accepted_for(target, "decision_id", card)
        host.request("/agent-archive", {"session": session, "archived": True})
    with launch(binary, root, owner, relay) as host, contextlib.closing(
            sqlite3.connect((root / "data" / "fleet.db").as_uri() + "?mode=ro", uri=True)) as db:
        require(time.time() * 1000 < expires and pending_owner(db, card), "deadline passed before restart")
        def clears():
            return [at for at, _, item, status, result in relay.requests.events
                    if item["payload"].get("decision_id") == card and item["payload"].get("kind") == "read"
                    and status == result == 200]
        deadline = time.monotonic() + (expires / 1000 - time.time())
        try:
            wait_until(lambda: pending_owner(db, card) is None and clears(), "expiry and targeted dismissal", 45)
        finally:
            emit("approval-expired", indexed=pending_owner(db, card) is not None, clears=len(clears()))
        check(len(clears()), 1, "one expired notice")
        require(clears()[0] >= deadline - .02, "premature expiry")
        require(host.row(session).get("archived_at") is not None, "expiry restored a chat")


def personal_approvals(binary, root, owner, relay):
    """Exercise the actual local approval list without a connector account or an external call."""
    from unread_push_loopback import launch

    route = "/connectors/lab-only/approvals"
    arguments = {"place": "private fixture"}
    with launch(binary, root, owner, relay) as host:
        key = host.pair("Phone")
        phone = Client(host.port, key)
        check(phone.request(route)["approvals"], [], "new personal approvals list")
        session = host.request("/agents", {"backend": "scripted", "name": "Clover"})["session"]
        created = int(time.time() * 1000)
        expires = created + 900_000
        row = host.request("/decisions", {
            "session": session, "title": "Connector approval", "question": "Allow lab-only to run fixture once?",
            "context": json.dumps(arguments), "payload": {"oauth_connector": "lab-only", "tool": "fixture"},
            "response_type": "approval", "expires_at": expires,
        }, expected=(201,))["artifact"]["decision"]
        card = row["decision_id"]
        host.request("/agent-archive", {"session": session, "archived": True})
    # Only simulate the bookkeeping normally done by the local broker after
    # requesting a decision. The displayed arguments must come from the book.
    store = root / "data" / "connectors.sqlite"
    require(store.is_file(), "no local approvals store")
    with contextlib.closing(sqlite3.connect(store)) as db:
        db.execute("""INSERT INTO connector_approvals(
            id,server_id,tool_name,arguments_json,requested_by_user_id,agent_id,status,expires_at,created_at,binding)
            VALUES(?, 'lab-only', 'fixture', '{}', 'owner', ?, 'pending', ?, ?, 'offline fixture')""",
                   (card, session, expires, created))
        db.commit()
    with launch(binary, root, owner, relay) as host:
        phone = Client(host.port, key)
        approvals = phone.request(route)["approvals"]
        emit("personal-approvals", expected=1, visible=len(approvals))
        check(len(approvals), 1, "one archived question on a cold personal Host")
        approval, = approvals
        check((approval["session"], approval["approval_id"], approval["revision"]),
              (session, card, row["revision"]), "original approval identity")
        check(approval["arguments"], arguments, "arguments recovered inside the local app")
        withdraw(host, session, card)
        check(phone.request(route)["approvals"], [], "resolved approval remained in the list")
        require(phone.row(session).get("archived_at") is not None, "list restored the agent")
        emit("personal-list-release", visible=0, restored=False, external_calls=0)


def card_lifetime(binary, root, owner, relay):
    """Use the real desk and expiry intervals with one rotation per platform."""
    from unread_push_fcm import Fcm
    from unread_push_loopback import launch

    with Fcm(relay) as fcm:
        with launch(binary, root, owner, relay) as host:
            desk, phone, android = [Client(host.port, host.pair(n)) for n in ("Desktop", "Apple", "Android")]
            previous = grant(relay, "a" * 64, 1)
            current = grant(relay, "b" * 64, 2)
            phone.register("a" * 64, previous, "sandbox")
            old, token = "android-disposable-before", "android-disposable-renewed"
            fcm.register(android, old)
            session = host.request("/agents", {"backend": "scripted", "name": "Holly"})["session"]
            require(presence(desk, 1, True), "active desk")
            began = time.monotonic()
            expires = int(time.time() * 1000) + 900_000
            card = host.request("/decisions", {
                "session": session, "title": "Connector approval", "question": "Allow lab-only to run fixture once?",
                "context": "offline-example", "response_type": "approval", "expires_at": expires,
                "payload": {"oauth_connector": "lab-only", "tool": "fixture"},
                "urgency": "time_sensitive", "blocks_progress": True, "priority_reason": "Wait for user choice",
            }, expected=(201,))["artifact"]["decision"]["decision_id"]
            timer = wait_for_timer(root, relay, card, escalated=True)
            check(timer["expires_at"], expires, "expiry saved with the desk hold")
            phone.register("b" * 64, current, "production")
            fcm.register(android, token)
            host.request("/agent-archive", {"session": session, "archived": True})
            emit("lifetime-armed", desk_s=180, expiry_s=900, rotated=2)

        def for_card(data, clear):
            return data.get("decision_id") == card and (data.get("kind") == "read") == clear

        def both(clear, timeout):
            start, _, item, status, code = relay.requests.wait(
                lambda row: row[1] == current and for_card(row[2]["payload"], clear),
                "Apple card event", timeout=timeout)
            check((status, code), (200, 200), "Apple acceptance")
            android_at, _, data, _ = fcm.calls.wait(
                lambda row: row[1] == token and row[3] == 200 and for_card(row[2], clear),
                "Android card event", timeout=timeout)
            for frame in (item["payload"], data):
                check(frame["session"], session, "same route after rotation and restart")
                require("offline-example" not in json.dumps(frame), "decision context in notification")
                require(not ({"chat_cursor", "read_through_seq", "options"} & frame.keys()), "incorrect decision scope")
            elapsed = [round(at - began, 3) for at in (start, android_at)]
            expected = 900 if clear else 180
            require(min(elapsed) >= expected - .1, "early delivery")
            emit("lifetime-dismissal" if clear else "lifetime-alert", minimum_s=expected, elapsed_s=elapsed)
            return item["payload"], data

        with launch(binary, root, owner, relay):
            apple, data = both(False, 270)
            check(apple["aps"]["interruption-level"], "time-sensitive", "Apple urgency")
            check(data["interruption_level"], "time-sensitive", "Android urgency")
        with launch(binary, root, owner, relay) as host:
            both(True, max(0, 900 - (time.monotonic() - began)) + 90)
            with contextlib.closing(sqlite3.connect((root / "data" / "fleet.db").as_uri() + "?mode=ro", uri=True)) as db:
                check(pending_owner(db, card), None, "expiry retired the lookup")
            row = host.row(session)
            require(row.get("archived_at") is not None and not row.get("chat_cursor"), "expiry changed the chat")
            receipt = host.mark(session)
            relay.accepted_read(current, receipt)
            fcm.wait(token, receipt)
            apple_rows = [(key, item["payload"].get("kind") == "read")
                          for _, key, item, _, _ in relay.requests.events if item["payload"].get("decision_id") == card]
            google_rows = [(key, data.get("kind") == "read")
                           for _, key, data, _ in fcm.calls.events if data.get("decision_id") == card]
            require(apple_rows == [(current, False), (current, True)], "Apple stale token or duplicate")
            require(google_rows == [(token, False), (token, True)], "Android stale token or duplicate")
            emit("lifetime-complete", rotated=2, alerts=2, clears=2, stale=0, duplicates=0, hard_restarts=2)


def disconnected_withdrawal(binary, root, owner, relay):
    """A lost HTTP waiter must not strand the prepared phone dismissals."""
    import http.client
    from unread_push_loopback import launch
    from unread_push_fcm import Fcm

    with Fcm(relay) as fcm, launch(binary, root, owner, relay) as host:
        phone, android = [Client(host.port, host.pair(n)) for n in ("Apple", "Android")]
        target = grant(relay, "a" * 64, 1)
        phone.register("a" * 64, target)
        token = "android-disposable-disconnect"
        fcm.register(android, token)
        session = host.request("/agents", {"backend": "scripted", "name": "Orchid"})["session"]
        card = ask(host, session, "offline")
        notice = relay.accepted_for(target, "decision_id", card)
        fcm.wait(token, notice)
        path = "/artifacts/" + notice["artifact_id"]
        action = "/decisions/" + card + "/withdraw"
        log = root / "data" / "agents" / notice["agent_id"] / "log.db"
        require(log.is_file(), "agent log is missing")
        with contextlib.closing(sqlite3.connect(log)) as actor, contextlib.closing(
                sqlite3.connect((root / "data" / "fleet.db").as_uri() + "?mode=ro", uri=True)) as db:
            actor.execute("BEGIN IMMEDIATE")
            with contextlib.closing(http.client.HTTPConnection("127.0.0.1", host.port, timeout=10)) as connection:
                connection.request("POST", action, json.dumps({"session": session}), host.headers)
                wait_until(lambda: bool((pending_owner(db, card) or {}).get("closing")), "prepared action", 4)
                check(host.request(path)["artifact"]["decision"]["status"], "pending", "agent commit not held")
            # The request was accepted and prepared. Drop the caller but keep
            # the Host running. Two independent reads pass while the actor waits.
            for _ in range(2):
                check(host.request(path)["artifact"]["decision"]["status"], "pending", "lost the hold")
            actor.rollback()
            wait_until(lambda: host.request(path)["artifact"]["decision"]["status"] == "cancelled", "agent write")
            def count():
                apple = sum(item["payload"].get("kind") == "read" and item["payload"].get("decision_id") == card
                            for _, item in relay.accepted.events)
                google = sum(row[2].get("kind") == "read" and row[2].get("decision_id") == card
                             for row in fcm.calls.events)
                return apple, google
            try:
                wait_until(lambda: count() == (1, 1) and pending_owner(db, card) is None, "disconnected dismissal")
            finally:
                emit("disconnected-action", committed=True, apple=count()[0], android=count()[1],
                     indexed=pending_owner(db, card) is not None)
            check(host.request(action, {"session": session})["changed"], False, "repeated withdrawal")
            receipt = host.mark(session)
            relay.accepted_read(target, receipt)
            fcm.wait(token, receipt)
            check(count(), (1, 1), "duplicate dismissal on a repeated withdrawal")
            emit("disconnect-finished", repeated=True, duplicate_clears=0)
