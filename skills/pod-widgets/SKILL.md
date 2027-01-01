---
name: pod-widgets
description: Design, publish, and maintain interactive Pod Home Screen widgets with Widget DSL v1, deterministic refresh, and inline chat previews.
---

# Pod widgets

Check `GET /server-info` for Host contract 258 or later, `custom_widgets`, and
`widgets` in `modules`. Use an iOS build with Widget DSL v1 support to add the
widget from the Home Screen, manage it in Pod, or open its inline chat preview.

Compose one glanceable layout, lead with the primary information, and keep
tap targets short and distinct. Pick a high-contrast foreground and accent,
use muted text for context, and test the small layout before listing it in
`sizes`. The renderer tries the requested size, then `body`, `medium`,
`small`, and `large`. Omit unsupported sizes from `sizes`.

## Publish

Pick an ID of 1–64 lowercase letters, digits, hyphens, or underscores starting
with a letter or digit. Send a complete manifest, including the existing
command and every layout you want to keep. An omitted `state` preserves the
stored state on update. Add `"publish_to_session": "<session>"` for a native
preview in the current chat.

```sh
pod_widget_url="${CLARP_SERVER_URL:-http://${CLARP_HOST_ADDR:-127.0.0.1:7690}}"
pod_turn="${CLARP_PROVIDER_TURN:-$(cat "${CLARP_PROVIDER_TURN_FILE:-/dev/null}")}"
curl --fail-with-body -sS -X PUT \
  -H "Authorization: Bearer $CLARP_AUTH_TOKEN" \
  -H "X-Clarp-Turn: $pod_turn" \
  -H 'Content-Type: application/json' \
  --data-binary @manifest.json "$pod_widget_url/widgets/next-meeting"
```

The response is the rendered detail. The owner or a full-access paired device
can use `GET /widgets` and `GET /widgets/{id}`, and from contract 319
(`agent_expanded_capabilities`) a Pod agent too, without the widgets of private
agents it may not read. A Pod agent can update, delete,
run actions or publish a preview with its tool credential and turn identity
(`$pod_turn` above: some tools are given it in a file). Without it the Host
cannot tell that a widget is yours, and refuses where you work for an organization.
To post an existing widget, send `{"session":"…","caption":"…"}` to
`POST /widgets/{id}/publish`. To remove it, use `DELETE /widgets/{id}`.

Use a static spec, built-in `state.json`, or a deterministic `command` for
**zero-token refresh**. A countdown ticks natively on the Home Screen.
`refresh_interval_sec` defaults to 900 and accepts 0 for manual/action-only
or any integer of at least 60. The system schedules Home Screen updates.
Use `prompt_agent` for an explicit button tap that warrants an agent turn.

Commands run on the Host in the widget directory. String commands use a
shell. An argv array runs directly. The Host supplies `POD_WIDGET_ID`,
`POD_WIDGET_DIR`, and `POD_WIDGET_STATE_FILE`. Keep scripts deterministic,
fast, and scoped to the widget's data. A generator prints a DSL spec, and a
failure returns the last good spec or the manifest fallback with `stale: true`.
A custom `action_command` gets `{"action":"…","payload":{…}}` on stdin and can
print a fresh spec or leave refresh to the Host. Keep specs within 256 KB,
12 levels and 200 nodes per layout.

## Ready-to-adapt manifests

### Next Meeting Prep

Use the actual calendar event time, meeting URL and prep notes. The countdown
updates on the phone even with a manual refresh interval.

```json
{
  "title": "Next Meeting", "icon": "calendar", "sizes": ["medium"], "refresh_interval_sec": 0,
  "spec": {"version": 1, "theme": {"background": "#1D4ED8", "background_end": "#1E40AF", "foreground": "#FFFFFF", "muted": "#BFDBFE", "accent": "#93C5FD"},
    "medium": {"type": "vstack", "spacing": 5, "align": "leading", "children": [
      {"type": "text", "text": "Roadmap review", "size": 17, "weight": "bold"},
      {"type": "countdown", "target_epoch": 1797360000, "style": "timer", "color": "accent"},
      {"type": "text", "text": "• Check open decisions\n• Bring the launch estimate", "lines": 2, "color": "muted"},
      {"type": "button", "label": "Join", "icon": "video.fill", "style": "filled", "action_kind": "open_url", "url": "https://example.com/meeting"}
    ]}
  }
}
```

### Retro Pickleball Scoreboard

One PUT creates both the state and the interactive controls. The buttons
atomically add or subtract. Use `state_set` with `{"key":"wins","value":0}`
for a Reset button if requested.

```json
{
  "title": "Pickleball", "icon": "sportscourt", "sizes": ["small", "medium"], "refresh_interval_sec": 0,
  "state": {"wins": 0},
  "spec": {"version": 1, "theme": {"background": "#101710", "foreground": "#D6FF40", "accent": "#D6FF40", "font": "mono", "border_style": "retro"},
    "body": {"type": "vstack", "spacing": 8, "children": [
      {"type": "metric", "value": "{{state.wins}}", "label": "WINS", "size": 34},
      {"type": "hstack", "spacing": 10, "children": [
        {"type": "button", "label": "−1", "style": "outline", "action_kind": "action", "action": "state_inc", "payload": {"key": "wins", "delta": -1}},
        {"type": "button", "label": "+1", "style": "filled", "action_kind": "action", "action": "state_inc", "payload": {"key": "wins", "delta": 1}}
      ]}
    ]}
  }
}
```

### Weekly Signups KPI + Sparkline

Install the script at the absolute path you supply. Have it query the intended
SQLite database read-only or fetch the approved API, then emit a whole spec
with this theme, the formatted total in `metric.value`, and daily numbers in
`bars.values`. Use owner-authorized credential files for sources that need
them. Keep the manifest spec as the initial fallback.

```json
{
  "title": "Weekly Signups", "icon": "chart.bar", "sizes": ["medium"], "refresh_interval_sec": 900,
  "command": ["python3", "/absolute/path/to/weekly-signups.py"],
  "spec": {"version": 1, "theme": {"background": "#2E1065", "background_end": "#4C1D95", "foreground": "#FFFFFF", "accent": "#C4B5FD", "muted": "#DDD6FE"},
    "medium": {"type": "vstack", "spacing": 8, "align": "leading", "children": [
      {"type": "metric", "value": "—", "label": "Signups this week", "size": 27},
      {"type": "bars", "values": [0, 0, 0, 0, 0, 0, 0], "labels": ["M", "T", "W", "T", "F", "S", "S"], "highlight_last": true, "height": 28, "color": "accent"}
    ]}
  }
}
```

### Airmail Unread Email

Use a source identifier the target agent can resolve. Ask for a draft so the
user can review it. Limit subjects shown on the Home Screen to what the owner
wants visible at a glance.

```json
{
  "title": "Unread", "icon": "envelope", "sizes": ["medium", "large"],
  "spec": {"version": 1, "theme": {"background": "#FFF7E7", "foreground": "#1D2939", "muted": "#475467", "accent": "#1D4ED8", "border_style": "airmail"},
    "body": {"type": "vstack", "spacing": 6, "children": [
      {"type": "hstack", "children": [
        {"type": "text", "text": "Delivery estimate", "lines": 1, "weight": "semibold"},
        {"type": "spacer"},
        {"type": "button", "label": "Draft", "style": "tinted", "action_kind": "prompt_agent", "session": "inbox-agent", "prompt": "Draft a reply for review to message ID abc123 about the delivery estimate."}
      ]},
      {"type": "divider", "color": "#E6DEC9"},
      {"type": "hstack", "children": [
        {"type": "text", "text": "Launch review", "lines": 1},
        {"type": "spacer"},
        {"type": "button", "label": "Draft", "style": "tinted", "action_kind": "prompt_agent", "session": "inbox-agent", "prompt": "Draft a reply for review to message ID def456 about the launch review."}
      ]}
    ]}
  }
}
```

### Launch Countdown Calendar + Checklist

Use `dot_grid` to show the milestone timeline. Keep checklist state Boolean
and bind each toggle to its own key.

```json
{
  "title": "Launch Checklist", "icon": "calendar.badge.checkmark", "sizes": ["large"],
  "refresh_interval_sec": 0, "state": {"pricing": false, "release_notes": false},
  "spec": {"version": 1, "theme": {"background": "#881337", "background_end": "#4C0519", "foreground": "#FFF1F2", "muted": "#FECDD3", "accent": "#FDA4AF", "border_style": "card"},
    "large": {"type": "vstack", "align": "leading", "spacing": 11, "children": [
      {"type": "countdown", "target_epoch": 1797360000, "style": "timer", "weight": "bold"},
      {"type": "dot_grid", "columns": 7, "dot_size": 12, "items": [
        {"state": "done", "label": "14"}, {"state": "today", "label": "15"},
        {"state": "todo", "label": "16"}, {"state": "todo", "label": "17"},
        {"state": "accent", "label": "18"}, {"state": "empty"}, {"state": "empty"}
      ]},
      {"type": "toggle", "label": "Pricing page", "checked": "{{state.pricing}}", "action": "state_toggle", "payload": {"key": "pricing"}},
      {"type": "toggle", "label": "Release notes", "checked": "{{state.release_notes}}", "action": "state_toggle", "payload": {"key": "release_notes"}}
    ]}
  }
}
```
