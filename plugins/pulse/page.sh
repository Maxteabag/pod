#!/bin/sh
exec python3 - <<'PY'
import json, os, sqlite3
from datetime import datetime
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
routine = []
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
    if group == "routine":
        detail = item.get("detail")
        if isinstance(detail, str) and detail.strip():
            routine.append(detail)
        continue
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
# The Host supplies measurements only to the local generator. Keep counts
# out of the model prompt and never open a database for writing.
start = data["now_ms"] - hours * 3600000
runs = old = changed = None
missing = 0
if os.environ.get("CLARP_DATA_DIR"):
    path = Path(os.environ["CLARP_DATA_DIR"]) / "modules.db"
    try:
        db = sqlite3.connect(path.absolute().as_uri() + "?mode=ro", uri=True, timeout=0.2)
        try:
            runs, missing, old = db.execute(
                "SELECT count(*), count(*)-count(tokens), sum(tokens) FROM janitor_runs WHERE at_ms BETWEEN ? AND ?",
                (start, data["now_ms"])).fetchone()
            marker = db.execute(
                "SELECT since_ms FROM usage_changes WHERE name = 'acp_totals'").fetchone()
            if marker and isinstance(marker[0], int) and 0 < marker[0] <= data["now_ms"]:
                changed = datetime.fromtimestamp(marker[0]/1000).astimezone().strftime("%Y-%m-%d %H:%M %Z")
        finally:
            db.close()
    except sqlite3.Error:
        pass

if runs == 0:
    old = 0
review = data.get("review", {})
receipts = [n for at,n in data.get("published_usage", []) if start <= at <= data["now_ms"]]
unknown = receipts.count(None)
tokens = sum(n for n in receipts if n is not None) if len(receipts) > unknown else None
passes = review.get("passes", 0)
reason = None
if unknown:
    reason = (f"{unknown} of {len(receipts)} Pulse reviews have no token count." if len(receipts) != 1
              else "The Pulse review has no token count.")
elif runs is None:
    reason = "The old janitors’ numbers could not be read."
elif not runs:
    reason = "No old janitors ran in this window."
elif old is None:
    reason = "No old janitor run has a token count."
elif not receipts:
    reason = "Pulse has no published reviews in this window."
elif not tokens:
    reason = "Pulse reported zero tokens in this window."
elif data.get("usage_since") and data["usage_start_ms"] > start:
    reason = "Pulse has counted only since " + data["usage_since"] + "."
else:
    # Round a lower bound down, never up.
    ratio = f"at least {(100 * old // tokens) / 100:.2f}×" if missing else f"{old / tokens:.2f}×"
def gaps(n):
    return f" · {n} without a count" if n else ""
def amount(n):
    return f"{n:,} tokens" if n is not None else "Unavailable"

metrics = {"type":"metrics", "columns":2, "items":[
    {"label":f"Pulse · {hours}h", "value":amount(tokens),
     "delta":f"Latest review · {passes} pass" + ("" if passes == 1 else "es")},
    {"label":f"Old Janitors · {hours}h", "value":amount(old),
     "delta":f"{runs:,} run" + ("" if runs == 1 else "s") + gaps(missing) if runs is not None else "—"}]}
if not reason:
    metrics["items"][1]["delta"] += f" · {ratio} Pulse"
sessions = sum(t >= start for t in data.get("session_times", []))
size = review.get("input_chars", 0)
compression = f"{review['characters']/size:.2f}×" if size and review["characters"] >= size else "—"
labels = [review.get("model") or "Provider default",
          f"{sessions} session" + ("" if sessions == 1 else "s"),
          "0 ticks silenced before review", f"{compression} compacted"]
stats = [metrics, {"type":"pills","items":[{"label":label} for label in labels]}]
if reason:
    stats.append({"type":"card","title":"No comparison yet","body":reason})
if routine:
    stats.append({"type":"card","title":"Filtered Routine Noise","body":" · ".join(routine[:3])})
if changed:
    stats.append({"type":"card","title":"How tokens are counted",
                  "body":f"Since {changed}, Antigravity’s output includes thinking only once. Earlier counts are unchanged."})
sections.append({"title":"Bitter Lesson Telemetry",
                 "subtitle":"Old janitors · 61,959 lines (historical estimate)", "blocks":stats})
spec = {"header": {"title": "Pulse", "subtitle": stamp},
        "blocks": [counts, top], "sections": sections, "menu": menu}
print(json.dumps({"spec": spec, "state": {"hidden": sorted(hidden.intersection(data["times"])),
                                          "hours": hours}}))
PY
