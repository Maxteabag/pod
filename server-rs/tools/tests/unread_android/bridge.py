"""Forward only within the disposable container. Inject a pre-commit read refusal."""

import http.client
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from unread_push_loopback import check, emit, require


class Forward(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def upstream_path(self, target, headers):
        return self.path

    def intercept(self, target, response):
        return False

    def forwarded(self, target, status):
        pass

    def run(self):
        require(self.path.startswith("/") and not self.path.startswith("//"), "fixture path")
        target = self.path.partition("?")[0]
        if self.command == "GET" and not self.server.updates.is_set():
            self.server.probes.append(target)
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            body = bytearray()
            while True:
                n = int(self.rfile.readline().split(b";")[0], 16)
                body.extend(self.rfile.read(n))
                check(self.rfile.read(2), b"\r\n", "chunk")
                if not n:
                    break
        else:
            body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if target == "/send" and self.command == "POST" and self.server.refuse_send:
            request = json.loads(body)
            self.server.refused_sends.append((request.get("session"), request.get("text")))
            # A definite refusal keeps the original outbox entry without
            # starting a turn or generating a transport retry.
            failure = b'{"error":"synthetic send refusal"}'
            self.send_response(400)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(failure)))
            self.end_headers()
            self.wfile.write(failure)
            return
        if target in ("/select", "/chat-read") and self.command == "POST":
            item = json.loads(body)
            key = item.get("session")
            if target == "/select":
                self.server.selects.append((key, item.get("read")))
            else:
                if "if_agent_id" in item:
                    self.server.buttons.append((key, item["if_agent_id"]))
                self.server.reads.append((time.monotonic(), key, item.get("if_latest"), item.get("agent_id")))
                if self.server.reject == (key, item.get("if_latest")):
                    self.server.reject = None
                    failure = b'{"error":"transient fixture refusal"}'
                    self.send_response(503)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(failure)))
                    self.end_headers()
                    self.wfile.write(failure)
                    return
        client = http.client.HTTPConnection("127.0.0.1", self.server.host_port, timeout=70)
        try:
            headers = {
                k: v
                for k, v in self.headers.items()
                if k.lower() not in ("connection", "keep-alive", "transfer-encoding", "content-length", "host")
            }
            client.request(self.command, self.upstream_path(target, headers), bytes(body) if body else None, headers)
            response = client.getresponse()
            if self.intercept(target, response):
                return
            self.send_response(response.status)
            for k, v in response.getheaders():
                if k.lower() not in ("connection", "transfer-encoding", "date", "server", "keep-alive"):
                    self.send_header(k, v)
            self.send_header("Connection", "close")
            self.end_headers()
            while data := response.read1(64 * 1024):
                # Freeze roster changes on the tablet while leaving its
                # individual identity and notification lookups available.
                if target in ("/events", "/agents", "/agents/snapshot") and not self.server.updates.wait(90):
                    return
                self.wfile.write(data)
            self.forwarded(target, response.status)
        except (OSError, http.client.HTTPException):
            self.close_connection = True
        finally:
            client.close()

    do_GET = do_HEAD = do_POST = do_DELETE = do_PUT = do_PATCH = run


class Bridge(ThreadingHTTPServer):
    handler = Forward

    def __init__(self, host):
        super().__init__(("127.0.0.1", 0), self.handler)
        self.host_port = host.port
        self.refuse_send = False
        self.refused_sends = []
        self.selects = []
        self.reads = []
        self.buttons = []
        self.reject = None
        self.updates = threading.Event()
        self.updates.set()
        self.probes = []
        self.worker = threading.Thread(target=self.serve_forever, daemon=True)

    def __enter__(self):
        self.worker.start()
        return self

    def __exit__(self, *_):
        self.updates.set()
        self.shutdown()
        self.worker.join(6)
        self.server_close()

    def check_retry(self, session, latest, agent):
        attempts = [r for r in self.reads if r[1] == session]
        check(len(attempts), 2, "guarded attempts after refusal")
        require(all((r[2], r[3]) == (latest, agent) for r in attempts), "unguarded retry")
        wait = attempts[1][0] - attempts[0][0]
        require(wait >= 0.95, "read repeated without backoff")
        require(
            (session, False) in self.selects and all(r[1] is False for r in self.selects),
            "passive select missing",
        )
        emit("android-503", guarded_requests=2, passive=True, delay_ms=round(wait * 1000))
