"""Loopback Host for saving the inspected answer from the message panel."""
import json
import threading
from urllib.parse import urlparse

import fake_host as host


class ExportHandler(host.Handler):
    # "Edit B" waits for this, and is refused then.
    release_second = threading.Event()

    def do_POST(self):
        path = urlparse(self.path).path
        if path == "/__control/release-second-save":
            self.rfile.read(int(self.headers["Content-Length"]))
            self.release_second.set()
            return self.reply(200, {})
        if path != "/artifacts":
            return super().do_POST()
        if not self.authorized():
            return self.reply(401, {})
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        host.record({"method": "POST", "path": "/artifacts", "body": body})
        text = body.get("payload", {}).get("content")
        saved = {host.turns["rachel"][1]["text"]: "saved-reply", "Edit A": "saved-first-edit"}
        if text == "Edit B":
            self.release_second.wait(15)
            return self.reply(409, {"error": "Edit B was refused"})
        if body.get("session") != "rachel" or body.get("type") != "document" or text not in saved:
            return self.reply(400, {"error": "expected Rachel's answer"})
        document = dict(body, artifact_id=saved[text], content=text)
        with host.state_lock:
            host.artifacts.insert(0, document)
        return self.reply(201, {"artifact": document})


if __name__ == "__main__":
    host.turns["rachel"][1]["text"] = "<!-- Field notes -->\n# Route\n\nWest & East meet at 08:30.\n\nKeep <tag> and the original line breaks."
    host.Handler = ExportHandler
    host.main()
