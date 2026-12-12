"""Scripted lab only. There is no URL, token or data-directory option."""

import argparse
import concurrent.futures
import hashlib
import json
import os
import queue
import resource
import secrets
import signal
import socket
import subprocess
import sys
import threading
import time
from contextlib import contextmanager, nullcontext
from pathlib import Path

from wire import Wire, require

SNAP = "/agents/snapshot?include_archived=0"
ART = "/artifacts?limit=100&offset=0&representation=summary-v1"


def isolated():
    require(Path("/.dockerenv").exists() and str(Path.cwd()) == "/world", "not in lab")
    require(socket.if_nameindex() == [(1, "lo")], "unexpected network")
    require(not list(Path("/world").iterdir()), "world not empty")
    mounts = Path("/proc/self/mounts").read_text().splitlines()
    require(any(s.split()[1:3] == ["/world", "tmpfs"] for s in mounts), "not a disposable volume")
    for name in ("clarp-host", "clarp-shim"):
        require(
            any(
                s.split()[1] == "/opt/bin/" + name and "ro" in s.split()[3].split(",")
                for s in mounts
            ),
            "binary not read-only",
        )


@contextmanager
def host(args, voice_port=None):
    with fixture(args, voice_port) as (wire, contract, _):
        yield wire, contract


@contextmanager
def fixture(args, voice_port=None):
    isolated()
    token = secrets.token_hex(24)
    cmd = [
        "/opt/bin/clarp-host",
        "--data",
        "/world/data",
        "--run",
        "/world/run",
        "--listen",
        "127.0.0.1:0",
        "--launcher",
        "direct",
        "--shim",
        "/opt/bin/clarp-shim",
        "--cwd",
        "/world",
        "--accounts",
        "none",
        "--network-down-file",
        "/world/down",
        "--lane-limits-default",
        "fixed",
        "--no-lane-pressure",
    ]
    voice = (
        {}
        if voice_port is None
        else {
            "OPENAI_API_KEY": "fixture-only",
            "CLARP_LIVE_ENDPOINT": f"ws://127.0.0.1:{voice_port}",
        }
    )
    env = dict(
        HOME="/world",
        PATH="/bin:/usr/bin",
        SHELL="/bin/sh",
        CLARP_HOST_TOKEN=secrets.token_hex(24),
        CLARP_HOST_TOKEN_ALIASES=token,
        **voice,
    )

    def launch():
        return subprocess.Popen(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
            **({"user": 65534, "group": 65534, "extra_groups": []} if os.getuid() == 0 else {}),
        )

    def listener(stderr):
        ready = queue.SimpleQueue()

        def drain():
            try:
                for line in stderr:
                    if line.startswith("clarp-host listens on "):
                        ready.put(line)
                        break
                for _ in stderr:
                    pass
            finally:
                ready.put(None)

        threading.Thread(target=drain, daemon=True).start()
        try:
            line = ready.get(timeout=60)
        except queue.Empty as error:
            raise TimeoutError("fixture did not start listening") from error
        require(line is not None, "fixture failed before listen")
        addr, port = line.strip().split()[-1].rsplit(":", 1)
        require(addr == "127.0.0.1", "unexpected listener")
        return addr, int(port)

    child = launch()
    try:
        wire = Wire(listener(child.stderr), token, args.mobile)
        require(wire.get("/peers") == [], "peers not empty")
        boot = wire.get("/agents/snapshot")["agents"]
        require(
            all(
                agent["session"].startswith("clarp-") and agent["cwd"] == "/world" for agent in boot
            ),
            f"unknown bootstrap fleet ({len(boot)})",
        )
        info = wire.get("/server-info")
        contract = info["contract"]["host"]
        require(not args.mobile or contract >= 246, "new Host required")

        def restart():
            # Only the same-uid supervisor owns this disposable child. The
            # observing socket stays open while the Host obtains a new port.
            nonlocal child
            require(
                args.handoff
                and os.getuid() == 65534
                and child.poll() is None
                and socket.if_nameindex() == [(1, "lo")]
                and Path("/.dockerenv").exists()
                and os.getcwd() == "/world",
                "unexpected restart target",
            )
            child.kill()
            require(
                child.wait(timeout=30) == -signal.SIGKILL, "fixture stopped before interruption"
            )
            child = launch()
            wire.address = listener(child.stderr)
            wire.phase = "restarted"
            require(wire.get("/peers") == [], "unexpected peers after restart")
            require(wire.get("/server-info")["contract"]["host"] == contract, "contract changed")

        yield wire, contract, restart
    finally:
        if os.getuid() == 0:
            os.setgid(65534)
            os.setuid(65534)
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=7)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


def artifact(wire, session, index):
    # Unique material, not one repeated placeholder that a codec can collapse.
    text = hashlib.shake_128(str(index).encode()).hexdigest(96)
    wire.get(
        "/artifacts",
        {
            "session": session,
            "artifact_id": f"fixture-{index:04}",
            "type": "document",
            "title": f"Notes {index}",
            "summary": text[:45],
            "payload": {"content": text},
        },
    )


def seed(wire, count):
    sessions = []
    for n in range(count):
        made = wire.get("/agents", {"name": f"Pilot{n:04}", "backend": "scripted", "cwd": "/world"})
        sessions.append(made["session"])
    require(len(set(sessions)) == count, "nonunique fixture session")
    return sessions


def prompt(session, turn):
    return {
        "session": session,
        "text": f"Lab receipt {turn} " + hashlib.shake_128(str(turn).encode()).hexdigest(48),
        "client_msg_id": f"u-mobile-{turn:05}",
        "queue_if_busy": True,
    }


def transcript(session, revision=None):
    path = f"/log?session={session}&limit=200&include_automated=0&include_tool_details=0"
    return path if not revision else path + f"&after_revision={revision}"


def verify(wire, session, count):
    rows = wire.get(transcript(session))["turns"]
    users = [row for row in rows if row["role"] == "user"]
    expected = {
        prompt(session, n)["client_msg_id"]: prompt(session, n)["text"] for n in range(count)
    }
    require(
        len(users) == count and {row["id"]: row["text"] for row in users} == expected,
        f"wanted {count} distinct matching messages, found {len(users)} user rows",
    )
    return {"sent": count, "stored": len(users), "lost": 0, "duplicates": 0}


def wait_at(start, elapsed):
    wait = start + elapsed - time.monotonic()
    if wait > 0:
        time.sleep(wait)


def update_lists(wire, session, agents, turn):
    wire.get(
        "/desktop-presence",
        {
            "instance_id": "5787838e-58d4-4bfe-a0ff-3f830dcfff99",
            "sequence": turn + 1,
            "active": True,
            "sent_at_ms": int(time.time() * 1000),
        },
    )
    artifact(wire, session, agents + turn)


def workload(wire, args):
    sessions = seed(wire, args.agents)
    session = sessions[0]
    for n in range(args.agents):
        artifact(wire, session, n)
    wire.phase = "codec"
    for path in (SNAP, ART):
        for coding in ("identity", "gzip", "br", "zstd"):
            wire.get(path, coding=coding)
        wire.get(path, conditional=True)
        wire.get(path, conditional=True)
    wire.websocket()
    meter = None
    if args.link_stats:
        from link_stats import LinkMeter

        meter = LinkMeter(wire, session, transcript, args.link_stats == "pages")
    wire.phase = "open"
    ready, stop = threading.Event(), threading.Event()
    revision = 0
    with concurrent.futures.ThreadPoolExecutor() as jobs:
        stream = jobs.submit(
            wire.events, session, ready, stop, **(meter.stream_options if meter else {})
        )
        try:
            if not ready.wait(5):
                stream.result(timeout=1)
                raise RuntimeError("SSE did not start")
            time.sleep(0.25)
            if args.idle:
                wire.phase = "idle"
                if meter:
                    meter.sample()
                time.sleep(args.idle)
            if meter:
                meter.sample()
            wire.phase = "active"
            start = time.monotonic()
            with wire.reuse_http() if args.reuse_http else nullcontext():
                for turn in range(args.turns):
                    wait_at(start, turn * args.seconds / args.turns)
                    wire.turn = turn + 1
                    wire.get("/send", prompt(session, turn))
                    update_lists(wire, session, args.agents, turn)
                    wait_at(start, (turn + 0.52) * args.seconds / args.turns)
                    for path in (SNAP, ART):
                        wire.get(path, conditional=True)
                    log = (
                        meter.read(revision)
                        if meter
                        else wire.get(transcript(session, revision), conditional=True)
                    )
                    revision = log["latest_revision"]
                    require(
                        any(
                            r["role"] == "user"
                            and r["id"] == prompt(session, turn)["client_msg_id"]
                            for r in log["turns"]
                        ),
                        "cursor omitted a message",
                    )
                    if stream.done():
                        stream.result()
                        raise RuntimeError("SSE stopped early")
            wait_at(start, args.seconds)
            elapsed = time.monotonic() - start
            if meter:
                meter.sample()
        finally:
            stop.set()
        stream.result(timeout=33)
    wire.phase = "verify"
    proof = verify(wire, session, args.turns)
    if meter:
        proof.update(meter.verify())
    wire.get(SNAP, conditional=True)
    wire.get(ART, conditional=True)
    return dict(seconds=elapsed, **proof)


def contention(wire, args):
    # Three old/new route senders can race after the phone loses a receipt.
    # All use the same immutable payload, id and trace. One TCP connection
    # per address to model three still-live transport tasks before teardown.
    session = seed(wire, 1)[0]
    children = [Wire(wire.address, wire.token, args.mobile) for _ in range(3)]
    for n, c in enumerate(children):
        c.start = wire.start
        c.source = "127.0.0." + str(1 + n)
        c.phase = "route" + str(n)
    samples = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        for n in range(args.turns):
            barrier = threading.Barrier(3)
            body = prompt(session, n)
            body["trace_id"] = f"trace-{n:04d}"

            def send(c, turn=n + 1, gate=barrier, message=body):
                c.turn = turn
                gate.wait(timeout=30)
                at = time.monotonic()
                reply = c.get("/send", message, timeout=45)
                require(reply["ok"] is True, "unexpected refusal")
                return at

            times = list(pool.map(send, children))
            samples.append(round((max(times) - min(times)) * 1000, 3))
    for c in children:
        wire.rows.extend(c.rows)
    wire.rows.sort(key=lambda i: i["t"])
    wire.phase = "verify"
    deadline = time.monotonic() + 60
    while True:
        page = wire.get(transcript(session))
        if sum(r["role"] == "user" for r in page["turns"]) >= args.turns:
            break
        require(time.monotonic() < deadline, "not drained")
        time.sleep(0.25)
    return dict(
        attempts=args.turns * 3, sender_span_ms=samples, **verify(wire, session, args.turns)
    )


def tc(*cmd):
    require(
        socket.if_nameindex() == [(1, "lo")] and Path("/.dockerenv").exists(),
        "not an isolated fixture",
    )
    return subprocess.check_output(["/opt/bin/tc", *cmd], text=True, timeout=30)


def netem(rate):
    tc("qdisc", "replace", "dev", "lo", "root", "netem", "loss", str(rate) + "%")


def counters():
    row = json.loads(tc("-s", "-j", "qdisc", "show", "dev", "lo"))[0]
    require(row["kind"] == "netem", "netem not installed")
    return {key: row[key] for key in ("packets", "drops", "bytes")}


def disrupted(wire, args):
    # Real TCP packets are lost only in this container's private loopback.
    # The client here models the app's fixed-id retry after indeterminate delivery.
    require(0 < args.turns <= 80, "keep the proof within one authoritative page")
    session = seed(wire, 1)[0]
    wire.phase = "packet-loss"
    netem(20)
    missing = []
    ignored_ack = 0
    failures = 0
    handoffs = 0
    start = time.monotonic()
    for i in range(args.turns):
        wire.turn = i + 1
        if i and i % 4 == 0:
            wire.source = "127.0.0.2" if wire.source == "127.0.0.1" else "127.0.0.1"
            handoffs += 1
        try:
            wire.get("/send", prompt(session, i), timeout=1.5)
            if i % 5 == 0:
                ignored_ack += 1
                missing.append(i)
        except (TimeoutError, ConnectionError):
            failures += 1
            missing.append(i)
    loss = counters()
    require(loss["drops"] > 0, "no packet drops observed")
    wire.phase = "blackout"
    netem(100)
    drops_before = counters()["drops"]
    for i in range(args.turns, args.turns + 3):
        wire.turn = i + 1
        try:
            wire.get("/send", prompt(session, i), timeout=0.5)
        except (TimeoutError, ConnectionError):
            missing.append(i)
        else:
            raise RuntimeError("unexpected send during blackout")
    blocked = counters()["drops"] - drops_before
    require(blocked > 0, "blackout dropped no packets")
    tc("qdisc", "del", "dev", "lo", "root")
    wire.phase = "replay"
    resumed = time.monotonic()
    for i in missing:
        wire.turn = i + 1
        wire.get("/send", prompt(session, i))
    # Repeat every accepted ID once more. The outbox is conservative about
    # uncertain receipts, so this exercises the server's duplicate path too.
    for i in range(args.turns + 3):
        wire.turn = i + 1
        wire.get("/send", prompt(session, i))
    replay = time.monotonic() - resumed
    wire.phase = "verify"
    deadline = time.monotonic() + 60
    while True:
        log = wire.get(transcript(session))
        if sum(row["role"] == "user" for row in log["turns"]) >= args.turns + 3:
            break
        require(time.monotonic() < deadline, "queue did not drain")
        time.sleep(0.2)
    return dict(
        **verify(wire, session, args.turns + 3),
        counters=loss,
        blackout_drops=blocked,
        timed_out=failures,
        lost_acks=ignored_ack,
        changed_sources=handoffs,
        replay_seconds=replay,
        total_seconds=time.monotonic() - start,
        replay_requests=len(missing) + args.turns + 3,
    )


def client_replay(wire, args):
    if not args.observe_client:
        return replay_at(wire, args, wire.address[1])
    from observer import observe

    with observe(wire) as port:
        proof = replay_at(wire, args, port)
    observed = [row for row in wire.rows if row["kind"] == "client-http"]
    require(
        len(observed) == proof["first"]["received"] + proof["replay"]["received"] + 1,
        "client HTTP count disagrees with delivery receipts",
    )
    return proof


def saved_identities(items, session, count, first_state):
    require(len(items) == count, "missing saved message")
    ids = []
    for i, item in enumerate(items):
        require(
            item["session"] == session and item["text"] == f"Saved message {i} 📨",
            "saved route or order changed",
        )
        require(
            item["deliveryDisposition"] == (first_state if i == 0 else "prepared"),
            "another message overtook the failed send",
        )
        ids.append(item["clientMsgID"])
    require(all(ids) and len(set(ids)) == count, "missing or duplicate saved identity")
    return ids


def replay_counters(start, end):
    # Changing a netem rate in place can preserve the old qdisc counters.
    # Count only packets recorded during this particular replay process.
    result = {key: end[key] - start[key] for key in ("packets", "drops", "bytes")}
    require(all(n >= 0 for n in result.values()), "replay counters reset mid-flight")
    return result


def sample_queue(items, session, ids, states):
    require(items, "outbox disappeared during blackout")
    state = items[0]["deliveryDisposition"]
    require(saved_identities(items, session, len(ids), state) == ids, "saved identities changed")
    if state != states[-1]:
        states.append(state)
    require(
        states == ["prepared", "inFlight", "unconfirmed"][: len(states)],
        "invalid blackout transition",
    )


def swift_process():
    """Supervise only a single Swift child as the fixture user, without NET_ADMIN."""
    require(
        os.getuid() == 65534
        and os.getgid() == 65534
        and os.getcwd() == "/world"
        and Path("/.dockerenv").exists()
        and socket.if_nameindex() == [(1, "lo")],
        "unexpected client sandbox",
    )
    job = json.loads(sys.stdin.readline())
    scenario = job["scenario"]
    stage = scenario["stage"]
    stale = job["stale"]
    require(
        stage in ("admit", "send", "replay", "verify") and (not stale or stage == "send"),
        "unexpected client stage",
    )
    if stale:
        box = Path("/world/lab-outbox/durable-outbox.json")
        session = scenario["session"]
        ids = saved_identities(json.loads(box.read_bytes()), session, scenario["count"], "prepared")
        states = ["prepared"]

    # Only this process's Swift child contributes to RUSAGE_CHILDREN. A
    # timeout can stop that same-uid child without granting the driver KILL.
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    started = time.monotonic()
    with subprocess.Popen(
        ["/opt/client/replay"],
        env={"HOME": "/world", "PATH": "/bin:/usr/bin", "LD_LIBRARY_PATH": "/opt/client"},
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    ) as child:
        try:
            data = json.dumps(scenario) + "\n"
            deadline = started + (120 if stale else 600)
            while True:
                remaining = deadline - time.monotonic()
                require(remaining > 0, "Swift client timed out")
                try:
                    stdout, stderr = child.communicate(
                        data, timeout=min(remaining, 0.05) if stale else remaining
                    )
                    break
                except subprocess.TimeoutExpired:
                    data = None
                    if stale:
                        sample_queue(json.loads(box.read_bytes()), session, ids, states)
        finally:
            if child.poll() is None:
                child.kill()
    result = subprocess.CompletedProcess(child.args, child.returncode, stdout, stderr)
    elapsed = time.monotonic() - started
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    if result.returncode:
        # Do not export response bodies or credentials from the fixture.
        known = ["admission", "identity", "receipt", "isolation", "result"]
        why = next((word for word in known if "Failure." + word in result.stderr), "process failed")
        raise RuntimeError(f"Swift {stage}: {why}, exit {result.returncode}")
    replies = [
        json.loads(line[15:])
        for line in result.stdout.splitlines()
        if line.startswith("MOBILE_RECEIPT ")
    ]
    require(len(replies) == 1 and replies[0]["stage"] == stage, "missing Swift receipt")
    replies[0]["process"] = {
        "wall_ms": round(1000 * elapsed, 3),
        "cpu_ms": round(
            1000 * (after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime), 3
        ),
        "major_faults": after.ru_majflt - before.ru_majflt,
        "minor_faults": after.ru_minflt - before.ru_minflt,
        "block_inputs": after.ru_inblock - before.ru_inblock,
        "preemptions": after.ru_nivcsw - before.ru_nivcsw,
    }
    if stale:
        sample_queue(json.loads(box.read_bytes()), session, ids, states)
        require(states == ["prepared", "inFlight", "unconfirmed"], "incomplete blackout evidence")
        replies[0]["states"] = states
    print(json.dumps(replies[0]))


def stale_path(invoke, session, count):
    """First POST under complete loss, then the same queue over an impaired route."""
    box = Path("/world/lab-outbox/durable-outbox.json")
    ids = saved_identities(json.loads(box.read_bytes()), session, count, "prepared")
    first = invoke("send")
    blocked = counters()
    require(
        blocked["drops"] > 0
        and blocked["packets"] == 0
        and first["retryable_failures"] == 1
        and first.get("deferred") == count - 1
        and first["remaining"] == count
        and first["received"] == 0,
        "client did not preserve later items behind a failed send",
    )
    require(
        saved_identities(json.loads(box.read_bytes()), session, count, "unconfirmed") == ids,
        "saved identities changed",
    )
    netem(20)
    return (
        first,
        ids,
        {
            "initial_drops": blocked["drops"],
            "states": first["states"],
            "elapsed_ms": first["process"]["wall_ms"],
        },
    )


def replay_at(wire, args, port):
    require(args.loss and 1 <= args.turns <= 80, "client replay requires --loss and 1 to 80 turns")
    identity = wire.get("/pairing/identity")["server_id"]
    session = seed(wire, 1)[0]
    agent = next(a for a in wire.get(SNAP)["agents"] if a["session"] == session)
    scenario = {
        "port": port,
        "token": wire.token,
        "session": session,
        "instance": identity,
        "agent": agent["agent_id"],
        "count": args.turns,
    }

    def invoke(stage):
        wire.phase = stage
        child = subprocess.run(
            [
                sys.executable,
                "-I",
                "-B",
                "-c",
                "import sys; sys.path.insert(0, '/lab'); from probe import swift_process; swift_process()",
            ],
            check=False,
            input=json.dumps(
                {
                    "scenario": dict(scenario, stage=stage),
                    "stale": args.stale_path and stage == "send",
                }
            )
            + "\n",
            env={"HOME": "/world", "PATH": "/bin:/usr/bin"},
            user=65534,
            group=65534,
            extra_groups=[],
            capture_output=True,
            text=True,
        )
        if child.returncode:
            # Never forward payloads, credentials or raw client diagnostics.
            reason = child.stderr.strip().splitlines()[-1:] or ["no receipt"]
            problem = (
                reason[0] if reason[0].startswith("RuntimeError:") else "missing Swift receipt"
            )
            raise RuntimeError(f"Swift {stage} failed ({child.returncode}): {problem}")
        return json.loads(child.stdout)

    netem(100)
    admission = invoke("admit")
    quiet = counters()
    require(
        admission["remaining"] == args.turns and not quiet["packets"] and not quiet["drops"],
        "offline admission touched network or failed",
    )
    extra = {}
    if args.stale_path:
        first, ids, timeout = stale_path(invoke, session, args.turns)
        previous = counters()
        replay = invoke("replay")
        current = counters()
        loss = replay_counters(previous, current)
        timeout["before_replay"] = previous
        timeout["after_replay"] = current
        tc("qdisc", "del", "dev", "lo", "root")
        extra["stale_path"] = timeout
    else:
        netem(20)
        first = invoke("send")
        loss = counters()
        tc("qdisc", "del", "dev", "lo", "root")
        replay = invoke("replay")
    require(
        loss["drops"] and first["remaining"] and first["before"] == args.turns, "no fault exercised"
    )
    require(
        replay["before"] == first["remaining"] == replay["acknowledged"] == replay["received"]
        and first["acknowledged"] + replay["acknowledged"] == args.turns
        and not replay["remaining"],
        "incomplete replay",
    )
    wire.phase = "verify"
    deadline = time.monotonic() + 60
    while True:
        rows = wire.get(transcript(session))["turns"]
        users = [row for row in rows if row["role"] == "user"]
        if len(users) >= args.turns:
            break
        require(time.monotonic() < deadline, "transcript still missing messages")
        time.sleep(0.25)
    if args.stale_path:
        require([row["id"] for row in users] == ids, "transcript diverged from admission order")
        extra["stale_path"]["ordered"] = True
    proof = invoke("verify")
    require(
        proof["before"] == proof["remaining"] == 0
        and len({row["id"] for row in users}) == len(users) == proof["received"] == args.turns,
        "lost or duplicate turns",
    )
    return {
        "sent": args.turns,
        "stored": proof["received"],
        "lost": 0,
        "duplicates": 0,
        "counters": loss,
        "admission": admission,
        "first": first,
        "replay": replay,
        "verify": proof,
        "blackout": quiet,
        **extra,
    }


def list_reads(wire, args):
    from observer import observe

    session = seed(wire, args.agents)[0]
    identity = wire.get("/pairing/identity")["server_id"]
    agent = next(a for a in wire.get(SNAP)["agents"] if a["session"] == session)
    for n in range(args.agents):
        artifact(wire, session, n)
    seen = {b"/agents/snapshot": 0, b"/artifacts": 0}

    def before(route, fields):
        if route not in seen:
            return False
        seen[route] += 1
        n = seen[route]
        if n in (2, 4):
            wire.phase = "fixture-write"
            if route == b"/agents/snapshot":
                wire.get("/agents", {"name": f"Added{n}", "backend": "scripted", "cwd": "/world"})
            else:
                artifact(wire, session, args.agents + n)
        wire.phase = "lists" if n <= 3 else "repair"
        if n == 5:
            require(
                not any(key in fields for key in [b"if-none-match", b"a-im", b"x-pod-base"]),
                "retry still had an offer or validator",
            )
        return n == 4 and args.mobile

    wire.phase = "lists"
    with observe(wire, before) as port:
        scenario = {
            "stage": "lists",
            "port": port,
            "token": wire.token,
            "session": session,
            "instance": identity,
            "agent": agent["agent_id"],
            "count": args.agents,
        }
        result = subprocess.run(
            ["/opt/client/replay"],
            check=False,
            input=json.dumps(scenario) + "\n",
            env={"HOME": "/world", "PATH": "/bin:/usr/bin", "LD_LIBRARY_PATH": "/opt/client"},
            capture_output=True,
            text=True,
            timeout=120,
        )
    require(result.returncode == 0, f"client list read failed, exit {result.returncode}")
    reports = [
        json.loads(line[15:])
        for line in result.stdout.splitlines()
        if line.startswith("MOBILE_RECEIPT ")
    ]
    require(len(reports) == 1, "missing client proof")
    for route in seen:
        statuses = [
            r["status"]
            for r in wire.rows
            if r["kind"] == "client-http" and r["name"] == route.decode()
        ]
        require(
            statuses[:2] == [200, 226 if args.mobile else 200],
            f"unexpected initial responses {statuses}",
        )
        require(statuses[2] in (200, 226, 304), "invalid revalidation")
        require(
            statuses[3:] == ([226, 200] if args.mobile else [200]),
            f"no verified full retry {statuses}",
        )
    return reports[0]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--mobile", action="store_true")
    parser.add_argument("--client", action="store_true")
    parser.add_argument("--loss", action="store_true")
    parser.add_argument("--lists", action="store_true")
    parser.add_argument(
        "--paired", action="store_true", help="Alternate full and changed-list reads on one Host"
    )
    parser.add_argument(
        "--resume", action="store_true", help="Close streams, miss turns and resume by cursor"
    )
    parser.add_argument(
        "--race", action="store_true", help="Race three simultaneous retries per ID"
    )
    parser.add_argument(
        "--mixed",
        action="store_true",
        help="Pair full and mobile list and chat readers on one Host",
    )
    parser.add_argument("--pages", action="store_true", help="Compare paired live cursor readers")
    parser.add_argument(
        "--interrupt",
        action="store_true",
        help="Terminate the fixture client before its first accepted receipt",
    )
    parser.add_argument(
        "--stale-path",
        action="store_true",
        help="Keep the first POST offline and replay the saved queue under loss",
    )
    parser.add_argument(
        "--handoff",
        action="store_true",
        help="Change routes and interrupt both processes four times during impaired replay",
    )
    parser.add_argument(
        "--link-stats",
        choices=("cursor", "pages"),
        help="Measure both loopback directions once using one transcript reader",
    )
    parser.add_argument(
        "--reuse-http",
        action="store_true",
        help="Keep one HTTP/1.1 socket for all active requests in --link-stats",
    )
    parser.add_argument("--observe-client", action="store_true")
    parser.add_argument("--seconds", type=float, default=60)
    parser.add_argument("--idle", type=float, default=60)
    parser.add_argument("--turns", type=int, default=6)
    parser.add_argument("--agents", type=int, default=32)
    parser.add_argument(
        "--frames", type=int, default=0, help="Exercise 100 ms PCM frames on /oracle/v2"
    )
    parser.add_argument(
        "--offer", action="store_true", help="Test new request header on legacy server"
    )
    parser.add_argument("--paced", action="store_true", help="Use a real-time 100 ms voice cadence")
    args = parser.parse_args()
    if not 1 <= args.turns <= 80 or not 1 <= args.agents <= 500:
        parser.error("Expected 1..80 turns in the verification window and at least one agent")
    if (
        sum(
            bool(v)
            for v in (
                args.resume,
                args.frames,
                args.lists,
                args.loss,
                args.paired,
                args.pages,
                args.mixed,
                args.interrupt,
                args.race,
                args.link_stats,
            )
        )
        > 1
    ):
        parser.error("Select one measurement workload")
    if args.reuse_http and not args.link_stats:
        parser.error("--reuse-http needs --link-stats")
    if args.link_stats and (args.client or args.observe_client or args.idle <= 0):
        parser.error("--link-stats needs an idle interval and no additional client")
    if args.link_stats == "pages" and (not args.mobile or args.turns < 2):
        parser.error("--link-stats pages requires --mobile and at least two turns")
    if args.stale_path and (
        not args.client or not args.loss or args.observe_client or args.turns < 2
    ):
        parser.error("--stale-path needs --client --loss, at least two messages and no observer")
    if args.frames < 0 or args.seconds <= 0 or args.idle < 0:
        parser.error("Invalid duration or frame count")
    if args.handoff:
        if not (args.mobile and args.client and args.loss and args.turns >= 6) or (
            args.stale_path or args.observe_client
        ):
            parser.error("--handoff needs --mobile --client --loss and at least six turns alone")
        from handoff import run

        run(args)
        return
    if args.frames:
        from voice import voice_probe

        print(json.dumps(voice_probe(args, host), separators=(",", ":")))
        return
    with host(args) as (wire, contract):
        if args.link_stats == "pages":
            require(contract >= 247, "mobile cursor Host required")
        if args.paired:
            require(args.mobile, "paired mode requires --mobile")
            from paired import measure

            proof = measure(wire, args, seed, artifact, SNAP, ART)
        elif args.race:
            require(not args.client, "race mode uses the HTTP driver")
            proof = contention(wire, args)
        elif args.interrupt:
            require(args.client and not args.observe_client, "select --client --interrupt")
            from observer import interrupt

            proof = interrupt(wire, args, seed, transcript)
        elif args.pages or args.mixed:
            require(args.mobile and contract >= 247, "mobile cursor Host required")
            from pages import measure

            mixed = (artifact, update_lists, (SNAP, ART)) if args.mixed else None
            proof = measure(wire, args, seed, prompt, transcript, verify, wait_at, mixed=mixed)
        elif args.resume:
            require(args.turns <= 30, "keep three gaps within the verification window")
            from resume import reconnect

            proof = reconnect(wire, args, seed, prompt, transcript, verify)
        elif args.lists:
            require(
                args.client and not args.loss, "list checks need the isolated client and no netem"
            )
            proof = list_reads(wire, args)
        else:
            run = client_replay if args.client else disrupted if args.loss else workload
            proof = run(wire, args)
        capture = {
            "options": vars(args),
            "contract": contract,
            "proof": proof,
            "records": wire.rows,
        }
        if args.link_stats:
            from analyze import audit

            audit(capture)
        print(json.dumps(capture, separators=(",", ":")))


if __name__ == "__main__":
    main()
