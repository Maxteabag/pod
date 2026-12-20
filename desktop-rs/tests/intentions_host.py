"""Read-only task and Q&A fixtures for the Desktop gallery."""
import time
from urllib.parse import urlparse

import fake_host as host


class IntentionsHandler(host.Handler):
    def reply(self, status, body):
        if status == 200 and urlparse(self.path).path == "/intentions":
            now = int(time.time() * 1000)
            items = [
                {"id": "route", "status": "active", "owner_session": "rachel", "owner_name": "Rachel",
                 "title": "Prepare the Sunday rail and ferry guide", "checkpoint": "Confirmed both train times",
                 "linked_plan_id": "winter-timetable", "completed_steps": 2, "total_steps": 4,
                 "source_prompts": ["Check the winter connections and include a step-free option."]},
                {"id": "change", "kind": "question", "status": "verify", "owner_session": "mike",
                 "owner_name": "Mike", "title": "How much time should we allow for a step-free transfer at Bergen?"},
                {"id": "platform", "kind": "question", "status": "answered", "owner_session": "rachel",
                 "owner_name": "Rachel", "title": "Which ferry connects with the afternoon train?",
                 "answer": "Take the 16:05 sailing. The train arrives at 15:12 and the step-free walk to the quay takes about half an hour.",
                 "prompt_entries": [{"id": "p1", "session": "rachel", "text": "Which ferry can we catch without taking the stairs?", "timestamp_ms": now - 180000}],
                 "evidence": [{"kind": "report", "label": "Winter timetable", "target": "https://rail.example.invalid/sunday"}]},
            ]
            body = {"items": [dict(item, updated_at=now - 60000) for item in items],
                    "uncaptured_activity": [], "updated_at": now}
        return super().reply(status, body)


if __name__ == "__main__":
    host.Handler = IntentionsHandler
    host.main()
