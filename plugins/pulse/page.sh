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
summaries = []
for item in items:
    if not isinstance(item, dict):
        continue
    ref = item.get("reference")
    if not isinstance(ref, str) or ref in hidden:
        continue
    at = data["times"].get(ref)
    if at is None or at < data["now_ms"] - hours * 3600000:
        continue
    group = item.get("group")
    if not isinstance(group, str) or group not in groups or not isinstance(item.get("title"), str) or not item["title"].strip() or not isinstance(item.get("detail"), str):
        continue
    summaries.append(item.get("summary") if isinstance(item.get("summary"), str) else item["title"])
    actions = []
    session = data["sources"].get(ref)
    if session:
        actions.append({"label": "Open chat", "action": {"type": "open_chat", "session": session}})
    actions.append(button("Hide", "hide", reference=ref))
    hero = {"type": "hero", "title": item["title"], "subtitle": item["detail"]}
    if isinstance(item.get("urgency"), str) and item["urgency"]:
        hero["eyebrow"] = item["urgency"]
    blocks[group].extend([hero,
                          {"type": "actions", "items": actions}])
sections = [{"title": title, "blocks": blocks[key]} for key, title in groups.items() if blocks[key]]
if not sections:
    sections.append({"blocks": [{"type": "hero", "title": "All caught up"}]})
choices = [button(f"{n} hours", "window", hours=str(n)) for n in (24, 72)]
menu = [{"label": "Refresh", "icon": "arrow.clockwise", "action": {"type": "action", "id": "refresh_now"}}]
made = data.get("generated_at", "")
stamp = f"Last {hours} hours · {made}"
if data.get("reached"):
    stamp = f"Last {hours} hours · Through {data['reached']}"
    if made != data["reached"]:
        stamp += " · Prepared " + made
if data.get("skipped_through"):
    stamp += f" · Some messages through {data['skipped_through']} were not reviewed"
if data.get("shortened"):
    stamp += " · Some messages shortened"
top = {"type": "hero", "title": "10-Second Briefing",
       "subtitle": " ".join(summaries[:3]) or "All caught up"}
counts = {"type": "actions", "items": choices}
top["eyebrow"] = " · ".join(f"{title} {len(blocks[key]) // 2}" for key, title in groups.items())
spec = {"header": {"title": "Pulse", "subtitle": stamp},
        "blocks": [counts, top], "sections": sections, "menu": menu}
print(json.dumps({"spec": spec, "state": {"hidden": sorted(hidden.intersection(data["times"])),
                                          "hours": hours}}))
PY
