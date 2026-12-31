"""Stands for the relay that tells phones of a call. It takes every push and keeps it, so that a
test can see what each phone would have got."""
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

received = []
lock = threading.Lock()


class Asked(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def answer(self, status: int, body: object) -> None:
        body = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        with lock:
            self.answer(200, received)

    def do_POST(self) -> None:
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path != "/v1/push/send":
            return self.answer(404, {"error": {"code": "not_found"}})
        grant = self.headers.get("Authorization", "").removeprefix("Bearer ")
        with lock:
            for push in body["notifications"]:
                received.append({"at": int(time.time() * 1000), "grant": grant, "push": push})
        self.answer(200, {"results": [{"status": 200} for _ in body["notifications"]]})

    def log_message(self, *_: object) -> None:
        pass


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8080), Asked).serve_forever()
