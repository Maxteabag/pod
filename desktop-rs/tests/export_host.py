"""Loopback Host for saving the inspected answer from the message panel."""
import json
from urllib.parse import urlparse

import fake_host as host


class ExportHandler(host.Handler):
    def do_POST(self):
        if urlparse(self.path).path != "/artifacts":
            return super().do_POST()
        if not self.authorized():
            return self.reply(401, {})
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        host.record({"method": "POST", "path": "/artifacts", "body": body})
        if (body.get("session") != "rachel" or body.get("type") != "document"
                or body.get("payload", {}).get("content") != host.turns["rachel"][1]["text"]):
            return self.reply(400, {"error": "expected Rachel's answer"})
        document = dict(body, artifact_id="saved-reply", content=body["payload"]["content"])
        with host.state_lock:
            host.artifacts.insert(0, document)
        return self.reply(201, {"artifact": document})


if __name__ == "__main__":
    host.turns["rachel"][1]["text"] = "<!-- Field notes -->\n# Route\n\nWest & East meet at 08:30.\n\nKeep <tag> and the original line breaks."
    host.Handler = ExportHandler
    host.main()
