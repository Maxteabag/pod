"""An isolated decision with the reminder capability for the Updates walk."""
import json
import time
from urllib.parse import urlparse

import fake_host as host


class DecisionHandler(host.Handler):
    def reply(self, status, body):
        if status == 200 and urlparse(self.path).path == "/server-info":
            body["capabilities"]["features"].append("decision_snooze")
        if status == 200 and urlparse(self.path).path == "/attention":
            with host.state_lock:
                hidden = "snoozed_until" in decision
                body = {"items": [] if hidden else [dict(decision)],
                        "snoozed_items": [dict(decision)] if hidden else []}
        return super().reply(status, body)

    def do_POST(self):
        if urlparse(self.path).path != "/decisions/d1/snooze":
            return super().do_POST()
        if not self.authorized():
            return self.reply(401, {})
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        host.record({"method": "POST", "path": self.path, "body": body})
        with host.state_lock:
            if body.get("expected_revision") != decision["revision"]:
                return self.reply(409, {"error": "stale revision"})
            if body.get("clear") is True:
                decision.pop("snoozed_until", None)
            elif body.get("duration_secs") == 86400:
                decision["snoozed_until"] = int(time.time() * 1000) + 86400000
            else:
                return self.reply(400, {"error": "unexpected reminder"})
            decision["revision"] += 1
            updated = dict(decision)
        return self.reply(200, {"artifact": {"decision": updated}})


if __name__ == "__main__":
    host.Handler = DecisionHandler
    decision = dict(host.attention[0], decision_id="d1", revision=1,
                    title="Keep the weekend timetable?", agent_name="Mike",
                    question="Should the last ferry wait for the evening train?")
    host.attention[:] = [decision]
    host.main()
