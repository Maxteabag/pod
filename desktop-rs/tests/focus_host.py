"""Record the difference between receiving a focus write and applying it."""

import json

import fake_host as host


class FocusHandler(host.Handler):
    def do_POST(self):
        if self.path != "/select":
            return super().do_POST()
        self.selection = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if not self.authorized():
            return self.reply(401, {})
        host.record({"method": "POST", "path": self.path, "body": self.selection})
        refusal = host.failures.get(self.path)
        if refusal and refusal[1] > 0:
            refusal[1] -= 1
            return self.reply(refusal[0], refusal[2])
        return self.notification_reply(200, {"ok": True})

    def reply(self, status, body):
        if self.path == "/select" and status == 200:
            # The next write must not arrive until the held one completes.
            host.record({"method": "APPLIED", "path": self.path, "body": self.selection})
        return super().reply(status, body)


if __name__ == "__main__":
    host.Handler = FocusHandler
    host.main()
