"""Replay the same queue through consecutive client and Host restarts."""

import json
import os
import signal
import subprocess
import sys
import threading
import time
from argparse import Namespace
from pathlib import Path

from observer import client_stage, observe
from probe import (
    counters,
    fixture,
    isolated,
    netem,
    replay_counters,
    seed,
    tc,
    transcript,
)
from wire import require


def read_message(stream, seconds):
    # Bound even a partial line from a stuck peer. Both callers are the
    # main thread of a dedicated process in the Linux test container.
    def expired(*_):
        raise TimeoutError("handoff controller or driver stopped responding")

    previous = signal.signal(signal.SIGALRM, expired)
    try:
        signal.alarm(seconds)
        line = stream.readline()
        require(line, "handoff peer exited without a result")
        return json.loads(line)
    finally:
        signal.alarm(0)
        signal.signal(signal.SIGALRM, previous)


def run(args):
    """Only this parent has NET_ADMIN. Its child owns both processes it stops."""
    isolated()
    require(os.getuid() == 0, "need the isolated loss fixture")
    active = result = None
    driver = subprocess.Popen(
        [sys.executable, "-B", "-u", "/lab/handoff.py"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        user=65534,
        group=65534,
        extra_groups=[],
        env={"PATH": "/bin:/usr/bin", "HOME": "/world", "LD_LIBRARY_PATH": "/opt/lib"},
    )
    try:
        try:
            driver.stdin.write(json.dumps(vars(args)) + "\n")
            driver.stdin.flush()
            while result is None:
                request = read_message(driver.stdout, 600)
                if request in (20, 100) and active is None:
                    netem(request)
                    active = counters()
                    reply = {}
                elif request == 0 and active is not None:
                    reply = replay_counters(active, counters())
                    tc("qdisc", "del", "dev", "lo", "root")
                    active = None
                else:
                    require(
                        isinstance(request, dict) and "proof" in request and active is None,
                        "unexpected measurement command",
                    )
                    result = request
                    continue
                driver.stdin.write(json.dumps(reply) + "\n")
                driver.stdin.flush()
        finally:
            driver.stdin.close()
            if active is not None:
                tc("qdisc", "del", "dev", "lo", "root")
        require(driver.wait(timeout=30) == 0, "incomplete handoff trial")
    finally:
        driver.stdout.close()
        if driver.poll() is None:
            # No CAP_KILL. Relinquish the controller's privileges after
            # clearing netem, then stop only the child it created.
            os.setgroups([])
            os.setgid(65534)
            os.setuid(65534)
            driver.kill()
            driver.wait(timeout=30)
    print(json.dumps(result, separators=(",", ":")))


def impaired(rate, callback):
    def set_loss(percent):
        print(percent, flush=True)
        return read_message(sys.stdin, 120)

    set_loss(rate)
    try:
        result = callback()
    finally:
        counts = set_loss(0)
    return result, counts


def check_post(message, session, ids, texts, traces, requests):
    # A deduplicating Host can acknowledge a retry even if its text changed.
    # Check the actual payload as well as the row already in the transcript.
    require(message["session"] == session and message["client_msg_id"] in ids, "wrong target or ID")
    ordinal = ids.index(message["client_msg_id"]) + 1
    require(message["text"] == texts[ordinal - 1], "wrong text on send")
    require(message["trace_id"] == traces[ordinal - 1], "wrong trace on send")
    require(requests.setdefault(ordinal, message) == message, "changed retry payload")
    return ordinal


def measure(wire, restart, count):
    identity = wire.get("/pairing/identity")["server_id"]
    session = seed(wire, 1)[0]
    box = Path("/world/lab-outbox/durable-outbox.json")
    texts = [f"Saved message {i} 📨" for i in range(count)]

    def authority():
        require(wire.get("/pairing/identity")["server_id"] == identity, "Host identity changed")
        roster = wire.get("/agents/snapshot")["agents"]
        return next(a["agent_id"] for a in roster if a["session"] == session)

    agent = authority()

    def saved():
        return json.loads(box.read_bytes())

    def check_queue(index, state):
        items = saved()
        require([r["clientMsgID"] for r in items] == ids[index:], "saved identities changed")
        require([r["text"] for r in items] == texts[index:], "saved text or order changed")
        require([r["traceID"] for r in items] == traces[index:], "saved trace changed")
        require(
            all(r["session"] == session and r["rawAgentID"] == agent for r in items),
            "saved target changed",
        )
        expected = [state] + ["prepared"] * (count - index - 1)
        require([r["deliveryDisposition"] for r in items] == expected, "incorrect pending state")
        return len(items)

    def check_history(n):
        deadline = time.monotonic() + 60
        while True:
            rows = wire.get(transcript(session), timeout=45)["turns"]
            users = [(r["id"], r["text"]) for r in rows if r["role"] == "user"]
            if len(users) >= n:
                break
            require(time.monotonic() < deadline, "missing accepted item after restart")
            time.sleep(0.25)
        require(users == list(zip(ids[:n], texts[:n])), "changed, duplicated or reordered history")

    attempts = []
    requests = {}
    stop = None

    def hold(route, payload, status):
        if route != b"/send":
            return False
        message = json.loads(payload)
        require(status == 200, "send did not succeed")
        ordinal = check_post(message, session, ids, texts, traces, requests)
        attempts.append(ordinal)
        if ordinal != stop:
            return False
        arrived.set()
        require(release.wait(120), "unreleased reply")
        return True

    crashes = []
    with observe(wire, hold=hold, track_paths=True) as port:
        scenario = {
            "port": port,
            "token": wire.token,
            "session": session,
            "agent": agent,
            "instance": identity,
            "count": count,
        }
        wire.phase = "offline-save"
        admission, quiet = impaired(100, lambda: client_stage(scenario, "admit"))
        require(admission["remaining"] == count and not any(quiet.values()), "not offline")
        initial = saved()
        ids = [r["clientMsgID"] for r in initial]
        traces = [r["traceID"] for r in initial]
        require(len(set(traces)) == count and all(traces), "invalid saved trace")
        require(len(set(ids)) == len(ids) == count and all(ids), "invalid saved identities")
        check_queue(0, "prepared")

        wire.phase = "blackout"
        first, blocked = impaired(100, lambda: client_stage(scenario, "send"))
        require(
            blocked["drops"] > 0
            and not blocked["packets"]
            and not attempts
            and first["retryable_failures"] == 1
            and first["deferred"] == count - 1,
            "blackout did not hold",
        )
        check_queue(0, "unconfirmed")
        check_history(0)

        # A stable observer address preserves the saved Host identity. Only
        # its upstream source changes. Each new process retries the held ID.
        for path, stop in enumerate((1, count // 3, 2 * count // 3, count), 2):
            wire.source = f"127.0.0.{path}"
            wire.phase = f"hold-{stop}"
            wire.turn = path - 1
            arrived, release = threading.Event(), threading.Event()
            prior = len(attempts)
            try:
                _, loss = impaired(
                    20, lambda ack=arrived: client_stage(scenario, "replay", stop_at=ack)
                )
            finally:
                release.set()
            check_queue(stop - 1, "inFlight")
            wire.note("fault", "held-response-then-client-and-host-restart", down=0, up=0)
            restart()
            require(authority() == agent, "agent identity changed")
            wire.phase = f"post-restart-{stop}"
            check_history(stop)
            remaining = check_queue(stop - 1, "inFlight")
            crashes.append(
                {
                    "accepted": stop,
                    "saved": remaining,
                    "attempts": attempts[prior:],
                    "loss": loss,
                    "route": path,
                }
            )

        stop = None
        wire.source = "127.0.0.6"
        wire.phase = "last-ack"
        wire.turn += 1
        final, last = impaired(20, lambda: client_stage(scenario, "replay"))
        require(
            final["before"] == final["acknowledged"] == 1 and saved() == [],
            "missing final acknowledgement",
        )
        wire.phase = "final-check"
        check_history(count)
        verified = client_stage(scenario, "verify")
        require(verified["before"] == verified["remaining"] == 0, "outbox not empty")

    posts = [r for r in wire.rows if r["kind"] == "client-http" and r["name"] == "/send"]
    return {
        "sent": count,
        "stored": verified["received"],
        "lost": 0,
        "duplicates": 0,
        "ordered": True,
        "crashes": crashes,
        "attempts": attempts,
        "final_counters": last,
        "offline": quiet,
        "blocked": blocked,
        "first_deferred": first["deferred"],
        "impaired_drops": sum(v["loss"]["drops"] for v in crashes) + last["drops"],
        "request_bytes": sum(r["up"] for r in posts),
        "response_bytes": sum(r["down"] for r in posts),
    }


if __name__ == "__main__":
    from analyze import audit

    require(os.getuid() == os.getgid() == 65534, "unexpected fixture account")
    options = Namespace(**read_message(sys.stdin, 120))
    with fixture(options) as (wire, contract, restart):
        proof = measure(wire, restart, options.turns)
    capture = {"options": vars(options), "contract": contract, "proof": proof, "records": wire.rows}
    audit(capture)
    print(json.dumps(capture, separators=(",", ":")))
