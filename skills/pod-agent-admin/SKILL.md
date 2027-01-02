---
name: pod-agent-admin
description: Create or refine Pod agent personas, including identity, personality, voice, and avatar direction, and set or undo an agent's picture.
---

# Pod Agent Administration

Use the server's agent creation flow for the durable persona record. A good
persona has a distinct name, a concise behavioral description, a voice that is
not already occupied, and recognizable artwork.

## Tag agents

On a Host with `agent_tags` (contract 386), use the session names from `pod-admin sessions`.
When asked to group agents, choose the sessions from the user’s instructions and the
available context. No tags are assigned automatically.

```sh
pod-admin agent tags list
pod-admin agent tags add Work maya eli
pod-admin agent tags agents Work
pod-admin agent tags remove Work eli
pod-admin agent tags rename Work "Client work"
pod-admin agent tags delete "Client work"
```

Add and remove accept one or more sessions. Rename and delete affect every readable
agent carrying the tag on this Host, including archived agents. Rename into an existing
tag combines them. Delete removes the label only. Use the Host where the agent now lives.
The apps can show the tags next to All and Unread.

## Workflow

1. Resolve the target server and session with `pod-sessions`.
2. Preserve the user's explicit name, backend, directory, and voice choices.
3. Write personality guidance as concrete behavior, tone, and decision style;
   avoid biography that does not affect responses.
4. Prefer the Cartesia catalog exposed by the server over hard-coded voice IDs.
   Preview candidates and do not silently reuse a voice marked as occupied.
5. Give every new agent a picture without being asked. When an image-generation
   tool is available, generate a square, face-readable avatar with no text for
   the persona, publish it with `pod-media`, and set it as the agent's portrait
   (`pod-admin portrait add`, then `portrait select`). Do not wait for the user
   to request artwork.
6. Do not assume an OpenAI key exists on the Pod server: image generation belongs
   to the current agent/tool environment. If no image-generation tool is available,
   let the Host draw the persona picture (create it without `--no-picture`) or use
   the app's symbol avatar.

An explicit request to replace an established avatar authorizes that change.
Proceed without a second confirmation. Keep the existing avatar when the user
only asks for a preview or has not requested a replacement.

## The robot a new agent starts with

On a Rust Host with the feature `robot_pre_avatars` (contract 348), an agent made with no
picture, no symbol and no built-in face for its name starts with a random robot of its
backend. All the apps draw it. It is a placeholder, not a portrait:

- Its `avatar_url` begins with `/static/avatars/robots/`. A portrait of its own begins with
  `/avatars/`. An agent that shows a robot still needs a real portrait: step 5 applies as before.
- `portrait select` puts the real portrait in its place; there is nothing to remove first. A
  symbol or a persona's picture replaces it too.
- It stays the same through restarts and a change of backend. You cannot choose or reroll it.
- `GET /agent-portraits` does not list it, and it cannot be the source for generated portraits.

Agents made before contract 348, and agents on a backend with no robots yet, show their
backend's default picture (`/static/avatars/default-<backend>.png`) or none. They need a real
portrait just the same.

## An agent's picture

Record the current portrait ID before switching. To undo, select that portrait
again with `pod-admin portrait select`. Do not remove the prior portrait.

An agent's picture comes from its own gallery. Do it for yourself or one of your own helpers,
from your own turn (or a job it started); another agent's picture is the owner's to change:

1. `pod-media-publish FILE --session <agent-session> --caption "..."` returns
   `clarp-media://asset/<asset_id>`.
2. `pod-admin portrait add --session <agent-session> --asset <asset_id>` keeps it as an
   alternate (max 3 kept) and prints the portraits with its `portrait_id`.
3. `pod-admin portrait select --session <agent-session> --portrait <portrait_id>` makes it
   the picture worn.
4. Verify: `GET /agents/snapshot` shows `avatar_url` `/avatars/<agent_id>?v=...`, and fetching it returns the file you published.

With three kept already, `add` replaces the oldest portrait that is not worn (feature
`agent_portrait_replace_oldest`, contract 328); an older Host answers `409`. To choose which one
goes, first run `pod-admin portrait remove --session <agent-session> --portrait <portrait_id>`
(feature `agent_portrait_remove`, contract 328; the ids are in
`GET /agent-portraits?session=<agent-session>`). The worn one is refused: select another first.
Published images stay in the gallery.

These need a Rust Host with the feature `tools_owner_free` (contract 193). They do what
`POST /agent-portraits` does; do not call that route with `[server].auth_token` from
config.toml, which is the owner's token.

### Thumbnails a list shows

Only the Rust Host has these, from Host contract 160 (feature `avatar_thumbnails` in
`GET /server-info`); the Python Host has none. There, any picture address an agent or persona
row gives (`avatar_url`, `model_avatar_url`: `/avatars/<agent>?v=`, `/persona-avatars/<id>?v=`,
`/static/avatars/...?v=`) takes `&px=64`, `128` or `256` for a square JPEG of that size; any
other `px`, or a Host without the feature, gives the full picture. No row has a separate field
for it. Publish the full-size portrait as before: the Host makes the thumbnails itself, once per
picture and size. An address whose `v` is the picture's current version may be cached for a
year; a new picture has a new `v`.

## Creating a personality

A personality is one live call. It needs no deploy and no restart. Make it from your own
turn (or a job your turn started) with the tool, which presents the token of the agents'
tools and never the owner's:

```
pod-admin persona create NAME [--voice-id VOICE_ID] [--personality TEXT] \
    [--avatar-symbol SYMBOL] [--no-picture]
```

It needs a Rust Host with the feature `tools_owner_free` (contract 193); on an older Host
it says "not available". Outside a turn it is refused: the Host must know which agent asks.

- `--voice-id` is a JSON *string*, not an object: `{"cartesia":"<uuid>"}`. Copy the
  chosen voice's `selection_value` verbatim. Without one the persona is given a free voice.
- `--personality` is at most 20000 characters (Unicode characters, not bytes), and takes
  precedence over any built-in clause for that name. A longer one is refused and nothing is
  saved. A Host without the feature `limits_lifted` (contract 330) keeps only the first 4000
  and does not say so: read the persona back there.
- A picture is drawn for a persona made without a symbol, unless `--no-picture`. Pass
  `--no-picture` only when the user explicitly wants no picture. An image
  of your own goes on the agent afterwards, from its gallery (see "An agent's
  picture" above).

Then `pod-admin agent create NAME [--cwd DIR] [--backend B]` starts a session that
inherits the persona's voice, personality and picture.

`POST /personas` with `avatar_base64`, `POST /personas/update` and `DELETE /personas/<name>`
stay the owner's (his apps, or his own command with `CLARP_HOST_TOKEN`). Do not read
`[server].auth_token` from config.toml to call them: the Host logs every call made with the
owner's token from no app and no turn, and an agent's tools are moving off it (#795).

For a disposable agent on the Rust Host, use `pod-admin agent create NAME --test`
or send `"test": true` in `POST /agents`. The experience watcher skips that agent.

For an agent that works for an organization this Host belongs to, add `--org ORG`
(`multi_org`, contract 346). What that changes is in the `pod-organizations` skill.

For a Codex agent that must run only on a model provider of its own (its own
`CODEX_HOME`, with no way back to the default provider), on a Rust Host with the
feature `codex_own_provider`, see "A Codex agent on a model provider of its own" in
the `pod-sessions` skill (`--codex-home`, `--codex-provider`, `--cloud-speech`).

## Scheduled Jobs

Configure recurring autonomous turns for agent sessions:

```bash
# List scheduled jobs for a session
pod-admin schedule list --session <session>

# Add a scheduled job (5-part cron: minute hour day month weekday; or @hourly, @daily, @weekly, @monthly)
# The times are UTC: for 8:30 in Oslo in winter write "30 7 * * 1-5", and move it when the clocks change
pod-admin schedule add <session> \
  --name "Morning Briefing" \
  --cron "30 8 * * 1-5" \
  --prompt "Check Outlook mail & calendar and summarize key tasks."

# Toggle enable/disable
pod-admin schedule toggle <schedule_id> --enable
pod-admin schedule toggle <schedule_id> --disable

# Change a schedule in place (Host contract 319)
pod-admin schedule edit <schedule_id> --cron "0 9 * * 1-5" --prompt "..."   # also --name, --enable, --disable

# Remove a schedule
pod-admin schedule remove <schedule_id>
```

Schedules are exposed on `GET /agents/snapshot` under `agent.schedules` and can be toggled directly from the Pod PWA and native iOS apps. There a `prompt` over 400 characters is cut and ends in `…`: read the whole prompt with `GET /agent-schedules?session=<session>` before you edit it.

Never register a new personality in the server source — the roster, Cartesia
voice, and personality tables in `lib/config.py`, or an avatar in
`static/avatars/`. That path is for built-ins only, and none of it takes
effect until the server restarts.

## One existing agent (contract 387)

Read `pod-admin agent profile SESSION`. Change this agent alone with
`pod-admin agent personality SESSION "TEXT"` or
`pod-admin agent voice SESSION PROVIDER VOICE_ID`. Re-read the profile.
Use `pod-admin voice list SESSION` for current and occupied voices.
`pod-admin voice preview PROVIDER VOICE_ID` returns `content_type` and
`audio_base64`. Pipe the latter through a base64 decoder to play the sample.
Previewing may use the configured service. Use `pod-admin voice providers` to
check availability. `pod-admin voice set PROVIDER FALLBACK` affects the
whole Host. Pass `none` for no fallback.

## Choosing a voice

On Rust Hosts advertising `agent_token_api` (contract 216), use the local
`CLARP_TOOL_TOKEN` as the bearer for `/cartesia-voices`, `/agents/<session>`,
`/agent-voice` and `/personas/update`. Send the proof of your current turn in
`X-Clarp-Turn` for attribution: it is in `CLARP_PROVIDER_TURN`, or in the file
that `CLARP_PROVIDER_TURN_FILE` names. These requests retain
the agent's identity and the endpoint's usual privacy and ownership checks.
Voice and persona writes with the tools token require that signed turn. The
voice of a bound agent can be edited only by a caller allowed to read that
agent. The persona catalog is shared, with its existing rules for built-ins.

`GET /cartesia-voices` returns the English catalog: `name`, `tagline`,
`description`, `gender`, `country`, `preview_url`, `selection_value`, and
`taken_by`. Play `preview_url` for the shortlist and let the user pick; do not
choose a voice on description alone. `taken_by` is computed from running
agents only, so also check the personas list for a voice already claimed by a
personality with no live session. When the user asks for a voice another agent
has, set it: `POST /agent-voice` lets agents share one (an older Host answers
`409 voice taken`).

You may also leave `voice_id` out. Every Host that advertises feature
`voice_pool` (Host contract 123 and later) gives a new agent or contact made
without a voice an unused one. That holds on every route: `POST /agents`,
`pod-admin agent create`, adoption, `POST /personas`, minted and assigned contacts.
On contract 135 and later (feature `voice_for_helpers`), these rules also apply:

- An English agent gets its Cartesia voice from the Host's curated list
  (`server/lib/cartesia_voice_pool.json`: native English accents, no novelty
  voices, one per name). Agents in other languages get one from Cartesia's
  catalogue in their language.
- A voice is unused when no agent holds it, archived agents included, and no
  contact holds it. When the pool runs out, the Host first reuses a voice that
  only archived agents hold, then the least recently used voice, and logs
  `voicePoolExhausted`.
- A helper (`--role helper`) speaks with its parent's voice. A fork gets its own.
  A Janitor has none, because it never speaks.

To see which voice an agent got, read its `voice_profile.speech` row in
`GET /agents/snapshot`: `provider_label`, `voice_id` and `voice_label` (for
example "Voice: Brooke (Cartesia)"). When nothing would be heard,
`silent_reason` says why.

A script that reads `GET /agents/snapshot` or `GET /artifacts` again and again
can send the last answer's `ETag` back in `If-None-Match`: a Rust Host that
lists the feature `list_etags` answers `304` with no body while nothing changed
for that reader. Other Hosts send no tag and answer in full, so keep the body
you have and fall back to it only on a 304. While agents work, both lists change
every few seconds, so a 304 is mostly for quiet periods.

Contract 249 offers two optional transfers. Only use `list_delta` with a
client that implements and verifies the `pod-copy` binary format in
`docs/protocol.md`. It needs the original bytes, their tag and, for artifacts
and background jobs, an exact base hash. An agent's own read of background jobs
is always sent whole. An ordinary script should keep using JSON and 304.
With `mobile_events`, a reader of `GET /events` can request
`X-Pod-Stream: mobile-v1` if it counts SSE comments as activity. An idle
connection then gets a comment every 20 seconds. Readers that need the
JSON heartbeat should leave this header out. Both options work on iOS
contract 121 with a supporting Host. No app needs either for basic reads.
The same pair can negotiate `oracle_pcm16` on the Oracle v2 socket. Its
binary frames are audio only. Without an offer and a fresh acknowledgement
on that socket, use the existing JSON audio protocol.

On contract 249, `events_log_delta` lets a full mobile reader ask for
`rows=log` with its visible-chat subscription. On iOS contract 121 the app
checks the Host, agent, visibility and cursor before using such a page.
A tool or script should continue to use `/log` and `after_revision`.
A missing page always means to use the normal read if the head moved.

To read one agent's row rather than the whole fleet, use `GET /agents/<session>`
on a Rust Host that lists feature `agent_row` (contract 183) in
`GET /server-info`: it answers that agent's row exactly as the snapshot has it,
and 404 `agent_not_found` for a session the Host does not have. A Python Host
and older Rust Hosts do not have it: read `GET /agents/snapshot` there. On a
Host with feature `roster_fields` (contract 182), an `agent-roster` event of
kind `helper-state`, `mute-changed`, `chat_view` or a beginning
`agent-transit` carries `fields` (the changed fields of that row) and, for a
helper, `parent` (its maker's counts and state), so a watcher of `/events`
needs no read for it; and `transcript-updated` carries the conversation's
`head_revision` and `conversation_id`, so a reader that already holds that
revision skips `GET /log`.
On a Host with feature `compact_resume` (contract 201), a watcher that opens
`/events?compact=1` and resumes with `Last-Event-ID` (or falls behind) is sent
`agent-roster` with `resync: true` first, then only the newest `transcript-updated` per
chat and `agent-activity` per agent of what it missed; on
`truncated: true` read the snapshot again. Without `Last-Event-ID` there is
no replay. Without `compact=1` the stream is as before.
On a Host with feature `events_gzip` (contract 198), a watcher of `/events`
whose HTTP client decodes gzip as it streams can add `gzip=1` to get the same
events in a fraction of the bytes; without the feature, or without decoding
gzip, leave it out.
On a Host with feature `events_rows` (contract 199), add `rows=1`: a
`transcript-updated` then carries `rows` and `rows_latest`, and a watcher that
holds its `rows_from` revision or more merges them instead of reading `GET /log`.
With feature `events_rows_options` (contract 207) add `rows_automated=0` and
`rows_coordination=auto` when you read `/log` that way, so the carried rows
match your own reads.

On a Host with feature `events_live_change` (contract 209), open the stream
with `live_change=1` to follow other chats without reconnecting: its first
event gives `stream_id`, and `POST /events/<stream_id>/live` with
`{"live": ["<session>"]}` (same token) switches the set; `live-changed` marks
where it takes effect.
On a Host with feature `events_chat_previews` (contract 212), a watcher of
many chats adds `chat_previews=1&visible=<sessions shown whole>` beside an
explicit `live=` (empty `live=` for the list alone; without `live` the stream
stays ordinary): chats not both followed and visible come as `agent-roster`
`kind: "preview"` patches of their list fields (at most every 5 s) instead of
every transcript, activity and state event; send `{"live": [...], "visible":
[...]}` to the same POST to change both at once (omit `visible` to keep it).

Never expose provider API keys to the phone or place them in prompts. Creating
or editing a persona does not authorize deleting its conversation history.

## Editing and deleting personas

On a Host with `agent_expanded_capabilities` (contract 319):

```bash
pod-admin persona list
pod-admin persona edit "Nora" --personality "..."   # also --name, --voice-id, --avatar-symbol
pod-admin persona delete "Nora"                     # refused while a chat uses it
```

An edit keeps what you do not name. A built-in persona can be edited too on a Host with
`built_in_contact_edit` (contract 355): the change is the user's own version, agents that are there
already keep their name, voice and personality, and `pod-admin persona restore NAME` makes it the
original again. On an older Host only its symbol can be changed. None can be deleted. Restoring
keeps no copy of the user's version. Edit or restore a built-in persona, and delete any persona, only
when the user asked for it.

An edit also changes the agent that goes by the persona's name, archived or not: personality, voices,
symbol and picture, from its next turn on and in the same conversation. No new chat and no relaunch
is needed. Three things do not change:

- What the agent has of its own, such as a personality given to `POST /agents` or a voice set for it
  alone. An agent whose copy was already out of date on an older Host counts as this: give it its
  persona again, conversation kept, with `POST /agent-assign`
  `{"session": "...", "mode": "choose", "name": "<persona>"}`. That replaces its own personality,
  voice and picture too.
  With the feature `agent_profile_edit` (contract 350), `POST /agent-profile`
  `{"session": "...", "personality": "..."}` changes the personality of that one agent, and
  `GET /agent-profile?session=` reads it.
- The agent's name. After `--name`, rename the agent as well (`pod-admin agent rename`), or later
  edits do not reach it.
- A private agent whose words you may not read. Only the user's own edit reaches it.

An edit without a personality, or with an empty one, never takes an agent's away: the agent keeps
the one it has. After a persona's personality was emptied, that agent counts as having its own.

Agents of every backend are told their personality.

## Archiving and restoring agents

On a Rust Host with `archive_by_anyone` (contract 200), any agent may archive or restore any
agent from its own turn (or a job its turn started):

```bash
pod-admin agent archive --session <session>            # put it away
pod-admin agent archive --session <session> --restore  # take it back
```

When you archive an agent, its open decision cards stay, and the user's answer still reaches it. Only
when the user archives it themselves are they withdrawn (contract 383). Its requests to come into
the user's chats are withdrawn whoever archives it. A line in its chat says what was withdrawn.
Restoring it brings none of that back, so it asks again what it still needs to know.

An archived agent keeps everything else and can still be written to. It carries `archived_by`
(`{"kind": "agent", "session", "agent_id"}`, `{"kind": "owner"}`, `{"kind": "host-token"}`
for the Host's token from a script, or `{"kind": "host"}`)
while it is away, so the apps show who archived it, and the Host logs every archive and
restore. Without a verified turn the command is refused. On an older Host (contract 193 to
199) it works only for yourself and your own helpers.

## Create a designer contact and delegate an implementation

Use `GET /agents/snapshot` field `personas` for saved contacts; `GET /personas`
is not a supported listing route on the verified Host. Check both personas and
active agents before creation. For voice conflicts, parse each saved `voice_id`
JSON and compare its Cartesia ID, not the entire serialized string: older records
may contain multiple providers.

Read `GET /agent-model-options` and select an exact ID from
`providers[BACKEND].models`. `POST /agents` accepts `model` at creation; verify the
stored override with `pod-admin model --session SESSION` before dispatch. Preserve the
returned session slug. A creation response alone does not prove a model turn ran.

For multi-step delegated engineering, commit a durable handoff in the project,
create an isolated worktree from that commit, and create one plan for the returned
session using `pod-agent-tasks`. Send the handoff path, returned plan ID, scope,
evidence requirements and report-back destination with `pod-admin prompt` and
an explicit `--from` session. Verify the destination's `/log` contains the message
and an actual response/tool activity. Native Pod tracks the running turn;
separately detached workers still require the background-jobs skill.

Generated portrait art belongs in the persona API, not built-in source files.
Convert the selected generated image to a bounded square JPEG for the API, retain
the original, and publish through `pod-media-publish` for the agent gallery.
