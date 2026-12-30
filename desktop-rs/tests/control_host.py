"""The fake Host with remote control on, as an installed Host has it: the
window describes itself (`/client-control/state`) and asks for its commands."""
from urllib.parse import urlparse

import fake_host as host


class ControlHandler(host.Handler):
    def reply(self, status, body):
        if self.path == "/server-info" and status == 200:
            body["capabilities"]["features"].extend(["client_control", "client_control_v2"])
        return super().reply(status, body)

    def do_GET(self):
        path = urlparse(self.path).path
        if path.startswith("/client-control/") and path.endswith("/pending"):
            host.record({"method": "GET", "path": path})
            return self.reply(200, {"commands": []})
        return super().do_GET()

    def do_POST(self):
        path = urlparse(self.path).path
        if path == "/client-control/state":
            raw = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            state = host.json.loads(raw)
            state.pop("commands", None)
            host.record({"method": "POST", "path": path, "bytes": len(raw), "body": state})
            return self.reply(200, {"ok": True})
        return super().do_POST()


if __name__ == "__main__":
    host.Handler = ControlHandler
    host.main()
