# Native UI artifacts

A worker count in a chat can grow into a reusable operations view. The agent
publishes a dashboard layout beside its readings. The Host binds that data once
for every revision. Slint and SwiftUI display the resulting tree using the
current theme. New arrangements of supported blocks require no client rebuild.
Adding a new primitive still requires a renderer on each platform.

Check `GET /server-info` for `contract.features.pod_ui_v1` (Host 247),
`contract.features.pod_ui_v2` (Host 289), or `contract.features.pod_ui_multimodal` (Host 290). Use a
Desktop or iOS build with a native artifact viewer. The [wire schema](../contract/schemas/pod-ui-v1.json)
and [Pod Labs Command fixture](../contract/fixtures/pod-labs-command.json) cover
Android implementers too. No Android app update is included in this change.
Older builds can still display existing dashboards and artifacts.

## From one question to an Org type

These commands use the checkout's example data. Both `pod-ctl` and
`pod-agent-artifacts` accept the same arguments and print JSON. Run them
within an agent turn on a supporting Host. Replace the example readings
when publishing a real status report.

```bash
file=@contract/fixtures/pod-labs-command.json
pod-agent-artifacts create-ui "$CLARP_SESSION" "Pod Labs Command" "$file" --validate-only
id=$(pod-agent-artifacts create-ui "$CLARP_SESSION" "Pod Labs Command" "$file" | jq -er .artifact.artifact_id)

patch=$(jq -c '.data | .ready=18 | .queue="2 runs" | .history[-1].value=18 |
  .nodes[0]=["Oslo 01","Ready","11 ms"] | .headline="Two runs are waiting for a worker."' "${file#@}")
pod-agent-artifacts update-ui "$id" "$patch" --expected-revision 1
pod-agent-artifacts promote-type "$id" labs-command --name "Pod Labs Command" --expected-revision 2
data=$(jq -c '.ready=21 | .queue="1 run" | .history[-1].value=21 |
  .nodes[3,7,11][1]="Ready" | .headline="New run on a second instance."' <<<"$patch")
pod-ctl create-ui "$CLARP_SESSION" "New run" --type labs-command --data "$data"

preview=$(pod-ctl share-type labs-command --validate-only)
jq .spec <<<"$preview"
# Publish only after reviewing the template and its literal text.
pod-ctl share-type labs-command --expected-digest "$(jq -er .portable_digest <<<"$preview")"
pod-ctl list-types --org
pod-ctl create-ui "$CLARP_SESSION" "Another team" --org --type labs-command --data "$data"
```

A *fleeting* artifact has no registration. It lives in the ordinary artifact
library until discarded. Save as Type snapshots its template and local hooks.
The original instance and its revisions remain independent. A second promotion
to the same ID fails with 409, including simultaneous saves. Deliberate
replacement uses PUT. An existing instance continues to work when its type is
edited or removed. Each new Org instance downloads the current definition.
It does not overwrite a local type with the same ID.

## Using the native viewer

Open the chat card for a live view. On Desktop, expand the canvas for
side-by-side panes. **Save as Type** uses the title to suggest a local ID.
For a title like **Report**, the suggested ID is `view-report` to keep
the built-in name available. Choose **Name…** to change either field.
While naming, an incoming title change updates each field you have left
untouched. After saving, an eligible publisher can use **Share with Org**.
Reopening an instance
from a local type also offers sharing. The Host verifies that its saved
template still matches before publishing.
The iOS sheet asks for a name on promotion and confirms the type before
sharing. A shared instance can be saved locally as a new copy.

With the Desktop canvas focused, use **Alt+1** through **Alt+9** to
choose a visible tab and **F5** to refresh. In a table, type in the
filter and press **Enter** to enter the rows. The up and down arrows
move between rows, **Home** and **End** jump to the ends, and **Page Up**
and **Page Down** move eight rows. Left and right select a column.
Press **Enter** or **Space** to sort it, then press again to reverse.
**Escape** cancels naming or a pending agent message.

Give each worker or sensor a unique label in the first column. Desktop
can keep that row selected even when its readings change or a sort moves
it. A filter, tab or selection belongs to the open Host and artifact.
A second Host can use the same artifact ID for a different view.

On Desktop, the layout follows the current palette, type scale, control
size, borders and spacing. A local [Theme Studio](theme-engine.md)
document can change those properties while the inspector stays open.
The publishing agent only needs to supply semantic tones. Each teammate
sees the same data in their own theme.

## Payloads and bindings

The smallest payload is a dashboard. For example, an agent can send
`{"blocks":[{"type":"card","body":"The export is ready."}]}`. A wrapper adds
data and an optional parameter map. Every declared parameter must be present
with the stated type. Additional data keys are allowed. Keys in bindings are
lowercase snake case. An exact `{{key}}` keeps the JSON value's type, including
a whole array of items or table rows. Embedded tokens insert scalars in a
string. Substitution is single-pass. Neither shell commands nor keys undergo
substitution. In code samples, write `\\{{key}}` in a JSON string to display a literal `{{key}}`.

```json
{
  "parameters": {"ready":"number"},
  "spec": {
    "header": {"title":"Build queue","badge":"Live","badge_tone":"good"},
    "blocks": [
      {"type":"progress","items":[{"label":"Ready","value":"{{ready}}","max":24}]},
      {"type":"table","id":"queue","headers":["Run","State"],"rows":"{{rows}}",
       "filterable":true,"sortable":true}
    ]
  },
  "data": {"ready":17,"rows":[["42","Ready"],["43","Waiting"]]}
}
```

Keep a stable, unique block `id` for interactive controls and an `id` and
`title` on each tab. Each layout can use `header`, `blocks` and
`sections:[{title,subtitle,blocks}]`. The default specification works at every
width. Supply another complete specification in `desktop_layout` (alias
`desktop`) to override it on a computer. With `desktop_only:true` iOS shows
a notice. A desktop-only artifact can supply only `desktop_layout`.
Leave a mobile layout in `spec` for universal artifacts.

- `metrics`, `progress`, `chart`, `list`, `pills`, `actions`, `card` and
  `divider` retain the dashboard item shapes. `kpi`, `stats`, `gauges`, `bars`,
  `sparkline`, `rows`, `tags`, `status` and `buttons` remain aliases.
  Chart styles include `bar`, `bars`, `horizontal_bars`, `line` and `sparkline`,
  with optional `unit` and `subtitle`.
- `header` uses `title`, `subtitle`, `badge`, `badge_tone`, and optional
  `badge_count` (non-negative integer for Activity Bar / Tab Bar badges).
- `hero`: `{ "type": "hero", "eyebrow"?: str, "title": str, "subtitle"?: str,
  "badge"?: str, "tone"?: Tone, "icon"?: str, "primary_action"?: Action,
  "secondary_action"?: Action }`. Prominent summary banner with optional CTA buttons.
- `grid`: `{ "type": "grid", "columns"?: 2|3, "blocks": [Block] }`. Responsive
  2- or 3-column container (default 2, collapses to 1 column on narrow widths;
  maximum `grid` nesting depth is 2).
- `disclosure`: `{ "type": "disclosure", "title": str, "subtitle"?: str,
  "badge"?: str, "tone"?: Tone, "expanded"?: bool, "blocks": [Block] }`.
  Collapsible progressive-disclosure group (`collapsible` remains an alias).
- `tabs`: `{ "type": "tabs", "selected"?: str, "tabs": [{ "id": str,
  "label": str, "badge"?: str, "blocks": [Block] }] }`. Local segmented tab
  switcher with zero Host round-trip (`items` with `title` remains supported).
- `timeline`: `{ "type": "timeline", "items": [{ "time"?: str, "title": str,
  "detail"?: str, "badge"?: str, "tone"?: Tone, "icon"?: str,
  "action"?: Action }] }`. Chronological feed (`subtitle`/`value` remain accepted).
- `code`: `{ "type": "code", "title"?: str, "language"?: str, "code": str,
  "max_lines"?: int, "copyable"?: bool }`. Monospace code/log/diff card with
  Copy button (default `copyable: true`; `body` remains accepted as an alias for
  `code`). `diff` and `markdown` continue to take `body`.
- `kv`: `{ "type": "kv", "title"?: str, "items": [{ "key": str, "value": scalar,
  "tone"?: Tone, "copyable"?: bool }] }`. Aligned read-only key-value inspector
  (`key_value` and `label`/`title` remain accepted). Use `list` for row actions.
- `input`: `{ "type": "input", "label"?: str, "placeholder": str,
  "button_label"?: str, "action_id": str, "payload_key"?: str }`. Inline text
  field dispatching `action_id` with `{ [payload_key]: user_text }` (defaults:
  `button_label: "Send"`, `payload_key: "text"`).
- `image` (`pod_ui_multimodal`): `{ "type": "image", "src": str, "alt"?: str,
  "caption"?: str, "aspect_ratio"?: number, "height"?: number, "action"?: Action }`.
  Async authenticated image with optional caption and click action (`url` is an
  alias for `src`).
- `audio` (`pod_ui_multimodal`): `{ "type": "audio", "src": str, "title"?: str,
  "subtitle"?: str, "duration_sec"?: number }`. Native audio player card wired
  to the platform player (never auto-plays; `url` is an alias for `src`).
- `video` (`pod_ui_multimodal`): `{ "type": "video", "src": str, "poster"?: str,
  "title"?: str, "caption"?: str, "aspect_ratio"?: number }`. Native video card
  with optional poster and Play button wired to the platform player (never
  auto-plays; `url` is an alias for `src`).
  For `image`, `audio`, `video`, and `video.poster`, `src`/`url` must be a safe
  relative `assets/...` path (resolved against `/dashboards/{id}/assets/...`),
  a Host-relative `/dashboards/{id}/assets/...` or `/media/...` path, or an
  `https://` URL without credentials (`javascript:`, `file:`, and `..` traversal
  are rejected).
- `split` and `columns` take `items:[{id,title,blocks}]` and stack on narrow screens.
- `table` uses headers and equally wide scalar rows. Use the boolean
  `sortable`, `filterable` and `dense` flags. Native artifacts default to sortable
  and filterable. Set either to false to omit that control. The Host accepts
  `items` as an alias for table rows and `rows` as an alias for list items.
  Use just one key per collection. `filter_bar` accepts a placeholder.
- Use semantic tones such as `good`, `warn`, `bad`, `accent` and `muted`.
  The client chooses colors and typography. Avoid presentation code.
- A list item, timeline item, hero button, or action button can offer an action. Use `{type:"refresh"}`,
  `{type:"open_chat",session}`, `{type:"send_agent",session,text}`,
  `{type:"open_url",url}` for a web link, `{type:"action",id,payload}`
  for an explicitly invoked local hook, or `{type:"drill_down",title,spec?,action_id?,payload?}`
  for recursive UI -> UI -> UI drill-down (inline `spec` renders immediately with max 3 nested inline levels; `action_id` + `payload` loads on-demand via `POST /dashboards/{id}/action` returning `{"spec": {...}}` for arbitrary depth). Payloads are flat objects.

### Fast offline validation

Validate any `pod_ui_v1` or `pod_ui_v2` JSON spec locally in `<50ms` with
structured diagnostics (`path`, `code`, `message`, `hint`) before publishing:

```bash
python3 server-rs/tools/native-ui-lab.py validate path/to/spec.json
python3 server-rs/tools/native-ui-lab.py validate path/to/spec.json --json
```

## Host API

- `POST /artifacts` takes `{session,title,type:"native_ui",payload}`.
  `type:"fleeting"` is an alias. To instantiate a type send
  `payload:{type_id,data,source:"local"|"org"}`. Use `?validate_only=1` to
  check creation or data edits without a write. No hook runs on validation.
- `GET /artifacts/{id}` returns `{artifact}`. The viewer reads
  `payload.schema`, `revision`, `spec`, `desktop_layout`, `desktop_only`,
  `type_id`, `has_command`, `has_action_command` and `refresh_interval_sec`.
  Treat the bound spec as inert. Never execute text from a response.
  List requests using `flat-v1` or `summary-v1` return top-level preview
  fields with `preview_only:true`. These intentionally carry a small sample.
  Fetch the full row before mounting a viewer, even at the same revision.
- `PATCH /artifacts/{id}` takes `{expected_revision,data}`. Keys in `data`
  replace those keys on the instance, including entire arrays. PUT replaces
  the data object. CLI edits merge unless given `--replace`. A fleeting
  layout can also replace `spec` or `desktop_layout` with CLI flags
  `--layout` and `--desktop-layout`. Include `--desktop-only` or
  `--universal` to change the mobile presentation in the same revision
  (HTTP field `desktop_only`). This works for a plain card without
  parameter bindings. The optional revision
  fence is checked on the owning agent's writer. On 409 read the current row
  before deciding how to reconcile. The original id, chat and creation time
  remain stable.
- Watch the authenticated event stream for `artifact_updated` with
  `artifact_id`, `session`, `agent_id`, `artifact_type` and `revision`.
  Existing kinds keep `artifact-updated`. Fetch detail on open and on
  invalidation, coalesce bursts, ignore older replies and scope state to the
  Host and artifact. Keep the scroll container mounted across revisions.
  A discard adds `deleted_at` to the event without changing the last
  content revision. Refetch even when the revision matches and retire
  the viewer on a detail 404.
- `POST /artifacts/{id}/promote-type` takes `{type_id,name}`. The Host writes
  `<data_dir>/artifact-types/<type_id>.json`. IDs are 2–64 lowercase ASCII
  characters, start with a letter and end with a letter or digit. Interior
  underscores and hyphens are allowed. Built-in IDs are reserved.
  `GET /artifact-types` lists both native and field-based types, starter
  templates and `org_connected`. PUT to the collection or its `/{type_id}`
  child saves the complete definition. Restate each local hook or set it to
  null for removal. Native POST is create-only. GET and DELETE address that child.
  Legacy field schemas still support POST and generated create forms.
  Each ID belongs to one kind of template. Reusing a field schema ID for a
  native template or the reverse returns 409. A concurrent edit through
  a redacted copy cannot remove a newly installed local hook.
  An existing field template named `native_ui` remains readable. To edit
  it, save its spec under a new ID. Agent-token writes and deletions of
  native types require a signed publishing turn.
- `GET /artifact-types?capabilities=1` returns `org_connected` and `can_publish`
  without transferring the registry. Only a local instance or local save
  supplies `portable_digest`. Send this value as `expected_digest` to
  `POST /artifact-types/{type_id}/share`. A changed layout returns 409.
  The CLI accepts `--expected-digest` when the caller has already inspected a
  preview. A direct CLI request by type ID shares the current saved copy.
  Publication sends the template to the configured
  [Org catalog](../org-rs/docs/artifact-types.md) and verifies the stored
  definition by reading it back. `GET /artifact-types?source=org` lists it.
  Use the Host's configured Org URL and bearer. A member can read the
  catalog. Publishing requires an Org administrator or owner. The template
  contains every literal in the layout, including action arguments. Bind
  private readings through data and inspect the preview before sharing.
  Commands and instance data stay local.

## Refresh and actions

An optional local `command` reads current data JSON on stdin and prints the
replacement data object. It runs on `POST /artifacts/{id}/refresh`, including
a viewer's refresh timer (zero for manual, otherwise at least five seconds).
GET and list requests have no side effects. An unchanged reading produces
no new revision. A slow generator cannot overwrite an intervening update.

`POST /artifacts/{id}/action` takes `{action,payload,expected_revision?}`.
Pass the displayed revision to prevent stale actions. Only a named action
and payload offered by the current layout can invoke
`action_command`. The hook reads the same stdin, with `CLARP_ACTION` and
`CLARP_PAYLOAD` in its environment. Stdout becomes the result message.
An imported or shared template cannot install a shell program.

Local programs execute with Host privileges in its data directory. Use only
trusted commands. Both receive `CLARP_DATA_DIR`, `POD_ARTIFACT_ID` and
`POD_ARTIFACT_SESSION`. Keep commands short and handle stdin as untrusted
JSON. The execution budget is 15 seconds. Each template fits in 128 KiB and
a bound instance in 1 MiB. A hook failure leaves the previous content intact.

## Verification

Use the production binaries built on the same source tip. The focused
Rust Host tests in `tests/host/native_artifacts.rs` exercise the CLI,
revision conflicts and restarts. The Slint `native-ui` check drives controls
against a fake Host. The separate `native-ui-live` check uses the real
services in `server-rs/tools/native-ui-lab.py`.

For the integrated run, build the debug Host, shim and Org server, then
`clarp-slint` with `--no-default-features --features e2e`. The launcher
`server-rs/tools/native-ui-fixture.py` runs on the build machine. It expects
the named builds under each workspace's `target/debug`, the source fixture,
a pinned local Python 3.12 container image and verified machine and Docker
identities as arguments. It freezes those inputs, records their hashes,
checks a new container and empty data directory, and starts two new Hosts
and an Org service on an isolated loopback network. It accepts no existing
Host address, membership credential or data directory. `--host-only` skips
Slint and drives the lifecycle from the CLI instead.

The live window filters to Oslo, sorts in descending order and uses End
to scroll its nine-row table to the sixteenth match. It scrolls the
canvas too. The check measures the table relative to the canvas viewport
and the selected cell relative to the table before the outside driver
edits the instance. A successful run
writes `steps.jsonl`, `desktop.log`, the hashes and four screenshots.
The driver checks the updated value in the window, invokes a local
action, promotes the layout, creates another instance, shares it, and
fetches and instantiates it through a second member's Host. With the
first window still open after sharing, the driver submits 24 consecutive
readings. Slint compares the selected worker, filter, sort and both
positions against the original measurements after the first revision,
promotion, sharing, revision 26 and again after a delay. The timing includes
polling for the Slint marker and does not measure display latency.
A final race submits eight edits against one revision and expects one winner.
In the Slint run a second canvas opens a scheduled reading. The driver
checks for one generator invocation while visible, none during another
five-second interval after closing and no new revision on an unchanged
manual refresh.

The separate headless `native-ui-peers` check drives Updates and Publications
against two simulated Hosts. It covers a shared ID, a document colliding
with a native view, explicit send confirmation and deletion after a live
change. The engine tests cover delayed reads and reconnects during a
discard. The isolated lifecycle run checks real Org membership and publication.

The isolated lab also exports the synthetic public API responses in
`wire.json`. Pass that file to `uv run contract/verify-native-ui.py`
to check the native payloads and event against their JSON Schemas.
