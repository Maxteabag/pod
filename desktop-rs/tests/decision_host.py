"""One approval shared by chat and Updates on a Host with decision reminders."""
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
                pending = decision["status"] == "pending"
                hidden = "snoozed_until" in decision
                body = {"items": [dict(decision)] if pending and not hidden else [],
                        "snoozed_items": [dict(decision)] if pending and hidden else []}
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
            elif body.get("duration_secs") in (86400, 604800):
                decision["snoozed_until"] = int(time.time() * 1000) + body["duration_secs"] * 1000
            else:
                return self.reply(400, {"error": "unexpected reminder"})
            decision["revision"] += 1
            artifact["updated_at"] += 1
            updated = dict(artifact, decision=dict(decision))
        return self.reply(200, {"artifact": updated})


if __name__ == "__main__":
    host.Handler = DecisionHandler
    context = ("The train arrives ten minutes after the last sailing. Waiting would give "
               "passengers five minutes to change and still leave enough time for the return trip.")
    decision = dict(host.attention[0], decision_id="d1", revision=1, status="pending",
                    session="rachel", artifact_id="ferry", agent_name="Rachel",
                    title="Weekend timetable", context=context, priority_reason=context,
                    yes_label="Wait for the train", no_label="Keep the schedule",
                    question="Should the last ferry wait for the evening train on Saturday and Sunday?")
    at = int(time.time() * 1000) - 60_000
    artifact = dict(artifact_id="ferry", session="rachel", type="decision", status="active",
                    decision=decision, title=decision["title"], summary=decision["question"],
                    created_at=at, updated_at=at)
    host.turns["rachel"][0].update(timestamp=host.iso_at(at - 10_000), text="Check the weekend connections.")
    host.turns["rachel"][1].update(timestamp=host.iso_at(at + 10_000), text="I found one connection we could improve.")
    host.artifacts[:] = [artifact]
    host.turn_queue.clear()
    host.attention[:] = [decision]
    host.main()
