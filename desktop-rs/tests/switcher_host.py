"""Private gallery data for similar engine labels and loaded tool filters."""
import json
from urllib.parse import urlparse

import fake_host as host

MODELS = ["google:gemini-transcribe-1", "google:gemini-transcribe-1-smart"]


class SwitcherHost(host.Handler):
    def reply(self, status, body):
        path = urlparse(self.path).path
        if status == 200 and path == "/server-info":
            body["capabilities"]["features"].append("transcription_gemini")
        if status == 200 and path == "/transcription-capabilities":
            with host.state_lock:
                body = {"engine": getattr(self.server, "engine", MODELS[0]), "models": [{"id": m} for m in MODELS]}
        return super().reply(status, body)

    def do_GET(self):
        path = urlparse(self.path).path
        if path not in ("/skills/loaded", "/mcp/loaded"):
            return super().do_GET()
        if not self.authorized():
            return self.reply(401, {})
        if path == "/mcp/loaded":
            return self.reply(200, {"servers": [{
                "id": "timetable", "name": "Timetable", "transport": "http",
                "description": "Look up a crossing by port and date.",
            }]})
        return self.reply(200, {"skills": [
            {"name": "Brand style", "source": "org", "scope_label": "Organization",
             "policy": "required", "locked": True, "version": "1.1"},
            {"name": "Trip briefs", "source": "group", "group_slug": "design",
             "scope_label": "Group: design", "policy": "approved"},
            {"name": "Meeting notes", "source": "managed", "scope_label": "Pod Managed"},
            {"name": "Travel receipts", "source": "personal"},
        ]})

    def do_POST(self):
        path = urlparse(self.path).path
        if path != "/transcription-settings":
            return super().do_POST()
        if not self.authorized():
            return self.reply(401, {})
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        host.record({"method": "POST", "path": path, "body": body})
        if body.get("engine") not in MODELS:
            return self.reply(400, {"error": "unknown engine"})
        with host.state_lock:
            self.server.engine = body["engine"]
        return self.reply(200, {"engine": body["engine"]})


if __name__ == "__main__":
    host.Handler = SwitcherHost
    host.main()
