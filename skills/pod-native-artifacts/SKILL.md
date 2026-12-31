---
name: pod-native-artifacts
description: Create and update live native UI artifacts, promote a useful layout to a local type and share its template through Pod Org.
---

# Native artifacts

Use when someone benefits from a reusable or live view in chat. Check
`GET /server-info` for `contract.features.pod_ui_v1` (Host 247) or
`contract.features.pod_ui_v2` (Host 289) and a
supporting Slint Desktop or SwiftUI iOS app. Android has a schema only in
this release. For an older target use a supported document or data artifact.

Start with an inline layout. No type registration or app build is needed.
Substitute real readings for these example values. Validate before publishing.

```bash
layout='{"blocks":[{"type":"metrics","items":[{"label":"Ready","value":"{{ready}} / 24","tone":"good"}]}],"data":{"ready":17}}'
pod-agent-artifacts create-ui "$CLARP_SESSION" "Lab workers" "$layout" --validate-only
id=$(pod-agent-artifacts create-ui "$CLARP_SESSION" "Lab workers" "$layout" | jq -er .artifact.artifact_id)
pod-agent-artifacts update-ui "$id" '{"ready":18}' --expected-revision 1
```

Use `@file.json` for large inputs. Update the same artifact ID from its
publishing agent; with `agent_all_settings` (Host contract 342) another agent
can change it too, in its own turn, unless either agent is private. Edits patch top-level data keys. Use `--replace` for a
complete replacement. To change a fleeting view that has literal text and
no data bindings, pass an entire spec, for example
`update-ui "$id" '{"blocks":[{"type":"card","body":"Done"}]}' --layout`.
Use `--desktop-layout` for the wide-screen override. On a fleeting view
add `--desktop-only` for a mobile notice or `--universal` to restore the
mobile view. Read `GET /artifacts/{id}` after a conflict. A view
already open refreshes on the Host event. Give interactive blocks stable
unique IDs so filters, tabs and selection survive.

Save a useful template on request. The first command below keeps the layout
and local hooks. It never copies the instance data into the template.

```bash
pod-agent-artifacts promote-type "$id" lab-workers --name "Lab workers"
pod-agent-artifacts list-types
pod-agent-artifacts create-ui "$CLARP_SESSION" "Next run" --type lab-workers --data '{"ready":21}'
pod-agent-artifacts share-type lab-workers --validate-only
```

Only publish to the Org when requested. Inspect the preview for private
literal text and action arguments. Publication requires Org admin or owner
access. Local commands are omitted. To publish the exact preview, pass
its `portable_digest` to `share-type lab-workers --expected-digest DIGEST`.
Use `list-types --org` to discover and `create-ui ... --type lab-workers --org
--data ...` to instantiate from the catalog. Both `pod-ctl` and
`pod-agent-artifacts` accept the same arguments. Output is JSON.

## Blocks

A bare dashboard has `header`, `sections` or `blocks`. To add parameters,
supply `{"spec":{"blocks":[...]},"parameters":{"ready":"number"},"data":{"ready":17}}`.
Declare string, number, boolean, object or array parameters as needed.
`{{ready}}` alone preserves its JSON type. Bind entire arrays with
`"items":"{{readings}}"` or `"rows":"{{rows}}"`. Include a complete
`desktop_layout` for wide screens. `desktop_only:true` shows a notice on iOS.

- Use dashboard `metrics`, `progress`, `chart` (`bars`, `horizontal_bars`,
  `line`, `sparkline`, plus optional `unit` and `subtitle`), `pills`, `list`,
  `card`, `divider`, and `actions`. Tones are `good`, `warn`, `bad`, `accent`
  or `muted`. `header` also supports optional `badge_count` (u32).
- `pod_ui_v2` adds `hero` (`eyebrow?`, `title`, `subtitle?`, `badge?`, `tone?`,
  `icon?`, `primary_action?`, `secondary_action?`), `grid` (`columns?: 2|3`,
  `blocks`, max depth 2), `disclosure` (`title`, `subtitle?`, `badge?`, `tone?`,
  `expanded?`, `blocks`), `tabs` (`selected?`, `tabs: [{id, label, badge?,
  blocks}]`, plus v1 `items`), `timeline` (`items: [{time?, title, detail?,
  badge?, tone?, icon?, action?}]`), `code` (`title?`, `language?`, `code`,
  `max_lines?`, `copyable?`), `kv` (`title?`, `items: [{key, value, tone?,
  copyable?}]`), and `input` (`label?`, `placeholder`, `button_label?`,
  `action_id`, `payload_key?`).
- Table blocks use `headers`, `rows` and optional `filterable`, `sortable`,
  `dense` booleans. Use `filter_bar` for a search field.
- `split` and `columns` take `items:[{id,title,blocks}]`. `collapsible`, `diff`,
  and `markdown` remain supported.
- Check a spec without publishing it: `pod-agent-artifacts create-ui SESSION TITLE @spec.json --validate-only`.
- List rows and buttons support `refresh`, `open_chat` (session),
  `send_agent` (session, text), `open_url` (HTTP or HTTPS URL) and
  `action` (id, flat payload). Use only user-authorized actions.
- For local live readings a trusted `command` reads data JSON on stdin
  and emits replacement JSON. Set `refresh_interval_sec` to 5 or more.
  For a local action, `action_command` receives the same stdin plus
  `CLARP_ACTION` and `CLARP_PAYLOAD`. Its output is visible to the user.
  Never embed secrets or put untrusted input in shell text.
