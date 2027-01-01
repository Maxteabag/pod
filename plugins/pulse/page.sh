#!/bin/sh
exec python3 - <<'PY'
import json
from pathlib import Path

data = json.loads(Path("input.json").read_text())
items = json.loads(data["notebook"] or "[]")
hidden = set(data["state"].get("hidden", []))
if data["action"] == "hide":
    hidden.add(data["payload"]["reference"])

sections = []
for item in items:
    ref = item["reference"]
    if ref in hidden:
        continue
    session = data["sources"][ref]
    sections.append({"blocks": [
        {"type": "hero", "title": item["title"], "subtitle": item["detail"]},
        {"type": "actions", "items": [
            {"label": "Open chat", "action": {"type": "open_chat", "session": session}},
            {"label": "Hide", "action": {"type": "action", "id": "hide",
                "payload": {"reference": ref, "page": data["page"]}}},
        ]},
    ]})
if not sections:
    sections.append({"blocks": [{"type": "hero", "title": "All caught up"}]})
live = {item["reference"] for item in items}
menu = [{"label": "Refresh", "icon": "arrow.clockwise",
         "action": {"type": "action", "id": "refresh_now"}}]
print(json.dumps({"spec": {"header": {"title": "Pulse"}, "sections": sections, "menu": menu},
                  "state": {"hidden": sorted(hidden & live)}}))
PY
