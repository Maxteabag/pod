"""Count the headless client's real HTTP messages in the private test namespace."""

import json
import os
import signal
import socket
import socketserver
import subprocess
import threading
import time
from contextlib import contextmanager

from wire import readexact, require


def head(src):
    first = src.readline(8192)
    if not first:
        return None
    raw = bytearray(first)
    fields = {}
    while True:
        require(len(raw) < 65536, "oversize headers")
        line = src.readline(8192)
        require(line.endswith(b"\r\n"), "short headers")
        raw.extend(line)
        if line == b"\r\n":
            break
        name, value = line.split(b":", 1)
        fields[name.lower()] = value.strip()
    require(b"transfer-encoding" not in fields, "lab client must use a known body length")
    return first.split(), raw, fields


def body(src, fields):
    size = int(fields.get(b"content-length", b"0"))
    require(0 <= size <= 16 << 20, "oversize fixture message")
    return readexact(src, size)


@contextmanager
def observe(wire, before=None, *, hold=None, track_paths=False):
    """Forward bytes verbatim. The extra loopback leg also experiences netem."""
    require(wire.address[0] == "127.0.0.1" and socket.if_nameindex() == [(1, "lo")], "not isolated")
    failures = []

    class Handler(socketserver.StreamRequestHandler):
        def handle(self):
            try:
                with (
                    socket.create_connection(
                        wire.address, 30, source_address=(wire.source, 0)
                    ) as upstream,
                    upstream.makefile("rb") as reply,
                ):
                    source = upstream.getsockname()[0]
                    require(source == wire.source, "unexpected upstream source")
                    self.connection.settimeout(30)
                    while True:
                        request = head(self.rfile)
                        if request is None:
                            return
                        first, headers, fields = request
                        route = first[1].split(b"?", 1)[0]
                        require(
                            (first[0], route)
                            in (
                                (b"POST", b"/send"),
                                (b"GET", b"/log"),
                                (b"GET", b"/agents/snapshot"),
                                (b"GET", b"/artifacts"),
                                (b"GET", b"/server-info"),
                            ),
                            "unexpected client operation",
                        )
                        require(
                            fields.get(b"authorization") == b"Bearer " + wire.token.encode(),
                            "bad identity",
                        )
                        request_body = body(self.rfile, fields)
                        damage = before(route, fields) if before else False
                        upstream.sendall(headers + request_body)
                        response = head(reply)
                        require(response is not None, "missing Host response")
                        status, response_headers, response_fields = response
                        contents = body(reply, response_fields)
                        row = wire.note(
                            "client-http",
                            route.decode(),
                            method=first[0].decode(),
                            status=int(status[1]),
                            up=len(headers) + len(request_body),
                            down=len(response_headers) + len(contents),
                            headers=len(response_headers),
                            body=len(contents),
                            encoding=response_fields.get(b"content-encoding", b"identity").decode(),
                        )
                        if track_paths:
                            row["path_index"] = int(source.rsplit(".", 1)[1])
                        if damage and int(status[1]) == 226:
                            require(
                                b"content-encoding" not in response_fields,
                                "damage expects an uncompressed digest",
                            )
                            contents = bytes([contents[0] ^ 1]) + contents[1:]
                            wire.note("fault", "wrong-result-hash", down=0, up=0)
                        if hold and hold(route, request_body, int(status[1])):
                            row["withheld"] = True
                            return
                        self.connection.sendall(response_headers + contents)
                        if response_fields.get(b"connection", b"").lower() == b"close":
                            return
            except (OSError, ValueError, RuntimeError, IndexError) as why:
                failures.append(type(why).__name__)

    with socketserver.ThreadingTCPServer(("127.0.0.1", 0), Handler) as server:
        worker = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.1})
        worker.start()
        try:
            yield server.server_address[1]
        finally:
            server.shutdown()
            worker.join()
    require(not failures, f"incomplete client HTTP capture: {failures}")


def client_stage(scenario, stage, *, stop_at=None):
    """Run an isolated client, optionally stopping it on one observed Host reply."""
    require(
        os.getuid() == os.getgid() == 65534
        and os.getcwd() == "/world"
        and os.path.exists("/.dockerenv")
        and socket.if_nameindex() == [(1, "lo")],
        "unexpected client sandbox",
    )
    data = json.dumps(dict(scenario, stage=stage)) + "\n"
    with subprocess.Popen(
        ["/opt/client/replay"],
        env={"HOME": "/world", "PATH": "/bin:/usr/bin", "LD_LIBRARY_PATH": "/opt/client"},
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE if stop_at is None else subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        text=True,
    ) as child:
        try:
            if stop_at is not None:
                child.stdin.write(data)
                child.stdin.close()
                deadline = time.monotonic() + 300
                while not stop_at.wait(0.2):
                    require(child.poll() is None and time.monotonic() < deadline, "missing receipt")
                child.kill()
                require(child.wait(timeout=30) == -signal.SIGKILL, "missed client interruption")
                return None
            output, _ = child.communicate(data, timeout=300)
            require(child.returncode == 0, f"{stage} failed")
        finally:
            if child.poll() is None:
                child.kill()
    rows = [
        json.loads(line[15:]) for line in output.splitlines() if line.startswith("MOBILE_RECEIPT ")
    ]
    require(len(rows) == 1 and rows[0]["stage"] == stage, "bad client receipt")
    return rows[0]


def interrupt(wire, args, seed, transcript):
    """Lose the process after an accepted HTTP response, before the app sees a byte of it."""
    require(
        os.getuid() == 65534 and os.getcwd() == "/world" and os.path.exists("/.dockerenv"),
        "not a fixture user",
    )
    identity = wire.get("/pairing/identity")["server_id"]
    session = seed(wire, 1)[0]
    agent = next(a for a in wire.get("/agents/snapshot")["agents"] if a["session"] == session)
    arrived = threading.Event()
    release = threading.Event()
    observed = []

    def hold(route, request, status):
        if wire.phase != "interrupted" or route != b"/send":
            return False
        require(status == 200, "send did not succeed")
        sent = json.loads(request)
        require(sent["session"] == session and sent.get("client_msg_id"), "wrong send target")
        observed.append(sent["client_msg_id"])
        arrived.set()
        require(release.wait(120), "unreleased response")
        return True

    with observe(wire, hold=hold) as port:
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
            return client_stage(scenario, stage)

        require(invoke("admit")["remaining"] == args.turns, "not saved")
        wire.phase = "interrupted"
        try:
            client_stage(scenario, "send", stop_at=arrived)
        finally:
            release.set()
        require(len(observed) == 1, "expected exactly one blocked response")
        wire.note("fault", "client-stopped-before-receipt", down=0, up=0)
        wire.phase = "before-restart"
        deadline = time.monotonic() + 60
        while True:
            rows = [r for r in wire.get(transcript(session))["turns"] if r["role"] == "user"]
            if rows:
                break
            require(time.monotonic() < deadline, "no accepted message before retry")
            time.sleep(0.2)
        require([r["id"] for r in rows] == observed, "interrupted user row missing or repeated")
        replay = invoke("replay")
        require(
            replay["before"] == replay["acknowledged"] == args.turns and replay["remaining"] == 0,
            "outbox not replayed",
        )
        deadline = time.monotonic() + 60
        wire.phase = "drain"
        while True:
            log = wire.get(transcript(session))
            if sum(r["role"] == "user" for r in log["turns"]) >= args.turns:
                break
            require(time.monotonic() < deadline, "replayed rows still missing")
            time.sleep(0.2)
        verified = invoke("verify")
        require(
            verified["received"] == args.turns and verified["before"] == 0, "identity check failed"
        )
    return {
        "sent": args.turns,
        "stored": verified["received"],
        "lost": 0,
        "duplicates": 0,
        "interrupted_after_accept": 1,
        "recovered": replay["before"],
        "restore_ms": replay["restore_ms"],
    }
