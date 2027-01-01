#!/bin/sh
exec python3 - <<'PY'
import json
from pathlib import Path

data = json.loads(Path("input.json").read_text())
items = json.loads(data["notebook"] or "[]")
if not isinstance(items, list):
    raise ValueError("Expected a briefing array")
state = data["state"]
hours = state.get("hours", 24)
hidden = set(state.get("hidden", []))
if data["action"] == "hide":
    hidden.add(data["payload"]["reference"])
if data["action"] == "window":
    hours = int(data["payload"]["hours"])
    if hours not in (24, 72):
        raise ValueError("Unknown time window")

def button(label, action, **fields):
    return {"label": label, "action": {"type": "action", "id": action,
                                       "payload": {"page": data["page"], **fields}}}

groups = {"needs_you": "Needs you", "moving": "Moving", "shipped": "Shipped", "personal": "Personal"}
blocks = {key: [] for key in groups}
for item in items:
    if not isinstance(item, dict):
        continue
    ref = item.get("reference")
    if not isinstance(ref, str) or ref in hidden:
        continue
    at = data["times"].get(ref)
    if at is not None and at < data["now_ms"] - hours * 3600000:
        continue
    group = item.get("group")
    if group not in groups or not isinstance(item.get("title"), str) or not isinstance(item.get("detail"), str):
        raise ValueError("Expected a group, title and detail")
    actions = []
    session = data["sources"].get(ref)
    if session:
        actions.append({"label": "Open chat", "action": {"type": "open_chat", "session": session}})
    actions.append(button("Hide", "hide", reference=ref))
    blocks[group].extend([{"type": "hero", "title": item["title"], "subtitle": item["detail"]},
                          {"type": "actions", "items": actions}])
sections = [{"title": title, "blocks": blocks[key]} for key, title in groups.items() if blocks[key]]
if not sections:
    sections.append({"blocks": [{"type": "hero", "title": "All caught up"}]})
choices = [button(f"{n} hours", "window", hours=str(n)) for n in (24, 72)]
menu = [{"label": "Refresh", "icon": "arrow.clockwise", "action": {"type": "action", "id": "refresh_now"}}]
spec = {"header": {"title": "Pulse", "subtitle": f"Last {hours} hours"},
        "blocks": [{"type": "actions", "items": choices}], "sections": sections, "menu": menu}
print(json.dumps({"spec": spec, "state": {"hidden": sorted(hidden.intersection(data["times"])),
                                          "hours": hours}}))
PY
