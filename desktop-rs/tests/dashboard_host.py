"""A dashboard wider than the viewport and a long, uneven grid of metrics."""
from urllib.parse import urlparse

import fake_host as host


def metrics(first):
    return {"type": "stats", "columns": 3, "items": [
        {"label": f"Zone {n}", "value": f"{160 + n} ms",
         "delta": f"+{n}%" if n % 3 != 2 else "", "tone": "good"}
        for n in range(first, first + 7)
    ]}


def dashboard():
    # The last choices must wrap in the narrow gallery and still activate.
    tabs = ["Activity", "Latency percentiles", "Archive statistics", "Cloud services",
            "Requests by district", "Audit history", "Deployment overview for all service regions"]
    actions = ["Inspect", "Check replica", "Scan primary node",
               "Generate the summary for all service nodes",
               "Read history", "Inspect failures", "Probe the last node in the deployment group"]
    statuses = ["Accepting jobs", "Metrics ready", "Full queue", "7 available",
                "No recent outages", "Production connected", "Export complete"]
    return {
        "header": {"title": "Service health", "subtitle": "Last hour",
                   "badge": "Live", "badge_tone": "good"},
        "blocks": [
            {"type": "tabs", "id": "measurements", "items": [
                {"id": f"tab{i}", "title": label, "blocks": []} for i, label in enumerate(tabs)
            ]},
            {"type": "buttons", "items": [
                {"label": label, "action": {"type": "action", "id": "probe", "payload": {"node": i}}}
                for i, label in enumerate(actions)
            ]},
            {"type": "pills", "items": [
                {"label": label, "tone": ("good", "accent", "warn", "muted")[i % 4]}
                for i, label in enumerate(statuses)
            ]},
            {"type": "split", "items": [
                {"title": "NORTH", "blocks": [metrics(1)]},
                {"title": "SOUTH", "blocks": [metrics(8)]}
            ]}
        ]
    }


class DashboardHost(host.Handler):
    def reply(self, status, body):
        if status == 200 and urlparse(self.path).path == "/dashboards/health":
            body = {**body, "spec": dashboard()}
        return super().reply(status, body)


if __name__ == "__main__":
    host.Handler = DashboardHost
    host.main()
