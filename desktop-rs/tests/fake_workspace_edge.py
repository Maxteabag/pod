"""Two-stage Org receipt for a desktop engine with a separate Host origin."""
import argparse
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--port-file", type=Path)
parser.add_argument("--log", type=Path)
args = parser.parse_args()
base = "/v1/hosts/me/"
sends = base + "buffered-sends"
ready = args.port_file.with_name("ready")


class Edge(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, code, obj):
        payload = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        if self.headers.get("Authorization") != "Bearer org-user":
            return self.reply(403, {})
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if body.get("host_id") != "host-id":
            return self.reply(403, {})
        with args.log.open("a") as log:
            print(json.dumps(dict(method="POST", path=self.path, body=body)), file=log)
        if self.path == base + "wake-intent":
            return self.reply(200, {"status": "waking"})
        if self.path == sends:
            return self.reply(202, dict(id=body["client_msg_id"].replace("-", ""), status="buffered_at_edge"))
        self.reply(404, {})

    def do_GET(self):
        if self.headers.get("Authorization") != "Bearer org-user" or not self.path.startswith(sends + "/"):
            return self.reply(403, {})
        receipt = self.path.split("/")[-1]
        if ready.exists():
            return self.reply(200, dict(id=receipt, status="delivered", host_response=dict(ok=True, session="rachel")))
        self.reply(200, dict(id=receipt, status="dispatched"))


with ThreadingHTTPServer(("127.0.0.1", 0), Edge) as server:
    args.port_file.write_text(str(server.server_port))
    server.serve_forever()
