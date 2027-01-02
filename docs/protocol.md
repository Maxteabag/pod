# Client protocol

This is the contract between the Clarp server and any client: the PWA in
`web/`, the native iOS app, or something you write yourself. It has two layers.

1. **Core conversation protocol.** How a client authenticates, discovers agents,
   loads a chat, stays in sync, sends, stops, and plays voice. Every client
   implements this layer and nothing here is optional.
2. **Extension surfaces.** Everything else the server exposes: pairing, push
   notifications, provider sign-in, artifacts, transcription models,
   heartbeat settings, and so on. A client implements the ones
   its product needs. The native app implements most of them; the PWA
   implements none.

The wire constants (event type names, agent states, clip statuses) are defined
once in the Host (`server-rs/crates/clarp-protocol`) and mirrored in
`static/lib/protocol.js` and the web app's client models.

## Vocabulary

| Term | Meaning |
|---|---|
| **agent** | One persona bound to one working directory and one backend CLI (Claude, Codex, or Antigravity). Durable identity is `agent_id`. |
| **session** | The agent's user-facing name, e.g. `rachel`. Unique among live agents. Every core endpoint addresses agents by `session`. |
| **conversation** | The agent's chat as the user sees it. Identified by `conversation_id`, which stays the agent's for as long as the conversation lasts: a relaunch of its backend CLI or a conversation fork does not change it. It changes only for a genuinely new conversation (the agent is reset, or it is a new agent). The backend CLI's own session is `backend_session_id`; it can change under one conversation, and each `/log` row says which one produced it (`session_id`). |
| **message** | One row of the conversation as the server stores it. Identified by `message_id`; ordered by `revision`. |
| **turn** | The message shape `/log` returns. The word is historical; a turn is one message. |
| **revision** | A per-conversation monotonic counter. Every insert or update of a message bumps it. It is the only ordering key a client should rely on. |
| **clip** | One synthesized voice reply, identified by `clip_id`. |
| **focus** | The server-wide "current agent" used for hands-free voice routing. Shared by every client of one server. |
| **sub-agent** | A Clarp helper agent: an agent with `role: "helper"` and a `parent_agent_id`. It has its own chat and can be opened and steered. Counted from the parent's running children. |
| **background process** | A durable background job (`/background-jobs`) that is not merely a helper's mirror: a detached worker, a watcher, a CI wait. Inspect one with `GET /background-jobs/<job_id>`. |

The HTTP service and agent runtime have separate lifetimes. A planned HTTP
restart closes client connections, but the active backend turn continues in
`clarp-runtime`; clients reconnect SSE and resume reading the durable message
cursor. Interruption markers are reserved for a runtime or host failure that
actually terminated work.

## Authentication

The server reads `auth_token` from `config.toml`. When it is empty, every
request is accepted. When it is set, every request must carry one of:

- `Authorization: Bearer <token>` (preferred)
- cookie `claude_pwa_token=<token>` (for `EventSource`, `<img>`, `<audio>`)
- query parameter `?token=<token>` (first visit only; strip it from the URL)

The token is either the administrator token from `config.toml` or a paired
device credential from `POST /pairing/exchange`. A paired device may have
`limited` scope, which allows conversation reads and the core `POST`s
(`/send`, `/transcribe`, `/upload`, `/select`, `/focus`, `/clips/ack`, `/clog`,
`/location`, `/calendar/response`, `/remote-action`). Its `GET`s are a list too:
what an app needs to chat, speak and answer decisions (`/server-info`,
`/events`, `/live`, `/status`, `/agents/snapshot`, `/log`, the turn queue,
attention, artifacts and their catalogs, task plans and the goal ledger, clips,
media, audio, avatars, voices, the speech stream, the transcription models,
providers and retained audio, controller actions and their narration). Every other `GET`, a path no route serves included, and every
`PATCH`, `PUT` and `DELETE` are refused with `403 full device access required`;
so is an artifact's export. `/server-info` answers a limited device a fixed set
of keys, without `default_cwd`. Administrative routes and
Oracle require full scope. Host filesystem browsing (`/agent-file`,
`/agent-files`, `/dirs` and `/past-sessions` with any scope) also requires full
scope: a caller-selected root can contain configuration credentials, even
though the operation is read-only. So do an agent's interactive terminal
(`/terminal/<session>`) and `PATCH /schedules/<id>`.

A limited device may `POST /paired-devices/revoke` with its own `device_id`
(an app that finds it paired the wrong Host ends its own pairing); any other
`device_id` answers `403 full device access required`. Its token stops working
at once.

### A device that an agent paired

An agent can pair a device in its own turn (`POST /pairing/issue`, `pod-admin pair create`): the user's new
phone where they ask for it, or one of its own to try an app on. So the user says once that such a device is
theirs (feature `paired_device_confirm`, contract 395). Until then it has `unconfirmed: true` in the answer of
`POST /pairing/exchange` and in `GET /paired-devices`; otherwise the field is not there. So has one that is
paired with a code from such a device, or from an app while an agent uses it.

It reads, writes to agents, sends them files, answers what they ask and shares with an organization, as any
device does. What an agent would ask its user for it does not do before their yes:

- It makes and ends no [link](#sharing-with-a-link-share_links), and shares nothing with an organization that
  came by one or that an agent with a model provider of its own made.
- It does not change who reads something at an organization, and ends nothing there.
- It does not change what the user decided for an organization (`PATCH /orgs/{org_id}/settings`) or which one an
  agent works for (`POST /agent-org`). It lets nobody read an agent that is kept apart, and does not change the
  provider of one that is bound to it (`POST /agent-provider`, and `POST /agents` with `replace_sid`). It raises
  and lifts no limit on how often agents answer (`…/limit`). A lower one it sets.
- What is written or said on it is not the user's word where an agent needs that to do one of these.
- It changes no connectors, says yes to no card that the Host itself puts, and neither lists nor removes the
  files that were sent (`/uploads`). It has nothing go along with an agent that moves to another Host
  (`GET /agents/places`, and `hosts` and `along` in `POST /agent-moved` and `POST /agents/import`). This holds
  for a device that an agent paired before contract 395 too. That one does all the rest as it always did, and
  sends files as well.

Each of these is answered with `403 {"error": "device_unconfirmed", "message", "device_id"}`. An app shows the
`message`: it says where to say yes. Nothing that was refused is done by itself later, so the user tries again.
The Host puts one card for the device meanwhile, however often it asks, with `said.key` `device.confirm`. What
apps look up by themselves (`GET /connectors`, `GET /uploads`) puts none.

The yes is the user's own, on a device that is theirs already (Desktop on the computer that runs the Host is
one) or in a terminal there, and no agent's for them:

- **On the card.** With a yes the device is theirs from then on, and with a no it is disconnected. An answer in
  their own words is neither.
- **`POST /paired-devices/confirm`** `{device_id}` answers `{ok, device}`, or `404` where no such device is
  paired. An agent that asks for it in its own turn gets `asked` `{artifact_id, decision_id}` beside them: its
  user has the card.
- **`pod-admin pair confirm [DEVICE_ID]`** does the same. The only one that waits need not be named.

`GET /pairing/identity` needs no token: it answers exactly `{"server_id",
"name", "contract": {"host"}}`, so an app opening a pairing link can compare the
link's `server_id` before it spends the one-time code. Each source may read it
30 times a minute; more answer `429` with `Retry-After` (feature
`pairing_identity`).

Limited scope is an API permission boundary, not an agent sandbox. It still
allows sending work to agents that run with the host user's permissions.

`GET /` and the static assets are public so a browser can load the shell
before it has a token.

### Cross-origin reads (feature `cross_origin_read`)

The web app is served by one Host. Its all-Hosts list reads the user's other Hosts from its own
origin, which needs CORS on those Hosts. A Host allows it only for the origins on its
`[server] web_read_origins` list (exact `scheme://host[:port]`, the user's own web apps), and
only for two routes:

- `GET /server-info` (the Host's `server_id` and name, for the Host badge and the moved line)
- `GET /agents/snapshot` (the roster: names, activity, `moved`)

For a listed origin those two answer `Access-Control-Allow-Origin: <origin>` and
`Vary: Origin`, on success and on a refusal alike. `OPTIONS` on them is the preflight: 204 with
`Access-Control-Allow-Methods: GET`, `Access-Control-Allow-Headers: Authorization,
X-Clarp-Client` and `Access-Control-Max-Age: 600` when the origin is listed and nothing else is
asked; every other `OPTIONS` is 403 with no CORS header. No credentials mode: the Host never
sends `Access-Control-Allow-Credentials`, and takes such a request with the token in the
`Authorization` header only (a cookie or URL token gets 401). A cross-origin request is never
local, so the token is a paired device's (`POST /pairing/exchange`), with that device's scope.
Every other route and every write stays same-origin. With no list, nothing is allowed
cross-origin.

### Peers' chat lists (feature `peer_snapshot`)

A Host can keep a device token for each of its owner's other Hosts (`clarp-admin peers add`,
pairing by a one-time code made on the peer). `GET /peers/snapshot` (full scope, or from Host 319 an
agent's verified turn; a limited device gets 403) answers `{peers: {<server_id>: {name, url, server_id, reachable, error,
snapshot}}, cache_seconds}`: the Host reads each peer's `GET /server-info` and `GET
/agents/snapshot?include_archived=0` server to server with that token (15 s per read, at most 16 MiB) and returns the peer's
snapshot as the peer gave it. Unreachable: `reachable: false`, `snapshot: null`, an `error` code. Only the peers'
own configured URLs are fetched, never one from the request; redirects are refused; tokens are
never returned. The web app's all-Hosts list reads this, so the browser needs no other Host's
token; opening a peer's chat opens `url` (that Host's own web app).

### Compressed answers (gzip)

A request with `Accept-Encoding` naming `gzip` (and not weighing it `q=0`) gets a whole JSON,
text or script answer of 1 KB or more gzipped, with `Content-Encoding: gzip`; every such answer
carries `Vary: Accept-Encoding`, gzipped or not. The decoded body is byte for byte the plain one.
The Python Host has always done so; the Rust Host does since issue 805, where a snapshot of about
310 agents went from about 1.25 MB to a fraction of it. Never gzipped: event streams (`/events`
and every other answer sent as it is made; `/events` only when asked with `gzip=1`, feature
`events_gzip` below), WebSocket upgrades, a request with `Range` and a
partial answer, media and files that are no text, answers without a body (`HEAD`, 204, 304) and
answers above 64 MiB. URLSession and OkHttp ask for gzip and decode it themselves; a client that
sets `Accept-Encoding` by hand must decode what it asked for. Through the connection relay the
Host is asked for gzip only where the relay passes the packed body through untouched
(`passthrough_encoding`). The relay in `relay/` says so on every request from contract 198, so
through it the Host packs every relayed answer it negotiates, as it would answer directly: JSON,
text and scripts of 1 KB or more for a phone that takes gzip (before, those went plain over the
Host's socket and the relay's edge compressed them), and `/events` only with `gzip=1`. The Host's
recorded request durations (diagnostics `requests`) include the packing.

### Unchanged lists: `ETag` and 304 (feature `list_etags`, Rust Host contract 181)

`GET /agents/snapshot` and `GET /artifacts` (any query) answer 200 with a weak `ETag`,
`W/"<32 hex signs>"`; one tag names the answer whether it is sent plain or gzipped. Send it back
in `If-None-Match` on the next fetch of the same URL. While the answer would be byte for byte the
same for the same caller, the Host answers `304 Not Modified` with the tag and no body, and the
client keeps what it holds. The tag is a digest of the answer as it is sent and of who reads it:
the owner (a paired device, the administrator without a turn), a device paired with limited
access, each agent by its turn, an agent's tool without a turn, and another Host each get tags of
their own, so a caller shown fewer agents (feature `bound_privacy`) or fewer fields never holds a
tag that matches the owner's answer. Compare a tag for equality only; it is no revision.

What a 304 saves is the transfer and the packing, not building the answer: the Host builds it to
know whether it changed. Both lists change with the clock as well as by events (agents' activity,
an artifact's state, a plan's `server_now` and `elapsed_ms`), so on a Host whose agents are
working a fetch seldom gets a 304; on a quiet Host most do. Both answers (and their 304s) say
`Cache-Control: private, no-cache`: a client may keep them for itself, and must ask the Host
before each use. An HTTP stack whose cache keeps the answer then sends `If-None-Match` by itself
and hands the app the kept body on a 304. That holds only where the cache keeps it: URLSession's
shared `URLCache` skips a response larger than about a twentieth of its disk size (a full snapshot
or artifact list of a large fleet can be), and OkHttp caches only with a `Cache` configured. An
app gets 304s once its client keeps the response. The iOS build that carries the list cache keeps
these two answers in a memory-only `URLCache` of 32 MB, so an answer of up to about 1.6 MB
(decoded) is revalidated by URLSession itself; a larger one is fetched whole. Any other app
that wants the saving keeps the body and its tag itself and sends `If-None-Match` explicitly. `GET /agent-conversations` ("Pair conversations") and, with feature `artifact_libraries_etag` (contract 307), `GET /artifact-libraries` follow the same rules; every other route stays `no-store`. A Host without the feature sends no `ETag` and ignores `If-None-Match`.

### Changed list transfers

A Host advertising `list_delta` (contract 249) accepts `A-IM: pod-copy` on
authenticated GETs for `/agents/snapshot` and `/artifacts`, and later Hosts
also for `/background-jobs` (below). Send it on the
first read too. Keep the returned JSON bytes after HTTP decompression and
their weak ETag together. On the next read of that exact URL and credential
send the tag in `If-None-Match`. For artifacts and background jobs also send
`X-Pod-Base` with the first 16 bytes of SHA-256 of the held JSON as 32
lowercase hex digits. Two bodies of these can have different clock digits
under one tag. Without the header, with a wrong one or with two, the answer is
the ordinary one.

* A 200 is an ordinary full response. Replace the base after successful decoding.
* A 304 keeps the held answer. It carries no patch.
* A 226 carries `IM: pod-copy`, the requested tag in `Delta-Base`, a new ETag
  and a binary body with `Cache-Control: no-store`. Apply HTTP decompression
  first. The first 32 bytes are SHA-256 of the complete new JSON. The remaining
  integers are unsigned base-128, low seven bits first with the high bit set
  on every nonfinal byte. The first integer is the result length. Each following
  record starts with twice its positive byte count plus a flag. Zero means
  take the next bytes literally. One means read one more integer, an absolute
  byte offset into the old JSON, and copy the indicated number of bytes.
  Append records in order. Reject overruns, extra input, a wrong digest or
  length, more than four bytes per integer, 16,384 records exceeded, a patch
  larger than 512 KiB or a result larger than 4 MiB.

The client verifies the base and result before publishing anything. On a bad
patch retry the GET once without the offer, base hash or validator. The Host
keeps up to 16 recent bases totalling at most 12 MiB per router, separated
by reader, device class, credentials and request path including query. A
cache miss or a patch too large to beat the negotiated full body returns the
normal answer. No write or stream uses this format.

For `/background-jobs` only the first page is patched: the plain list, without
`after_revision` or `ended_before`. Its tag leaves out `observed_at`,
`elapsed_ms` and `heartbeat_age_ms`, so while only the clock moves the answer
is a 304 and the app counts on from the held `observed_at`. Those the Host
gives no tag (an agent's turn or tool, another Host) get the full answer, and a
limited device gets 403, as without the header. There is no feature of its own
for this path: a Host that does not serve it ignores the offer and answers in
full or with 304, so a client that has seen `list_delta` can always send it. A
restarted Host knows no base and answers in full once.

### Mobile event streams

With `mobile_events` (contract 249), a client that watches **received bytes**
can set `X-Pod-Stream: mobile-v1` on `GET /events`. After 20 idle seconds the
Host sends an SSE comment (`:\n\n`). It has no id, application event or cursor
effect. Without this header clients keep the 10-second JSON heartbeat.
On a gzipped mobile stream the Host flushes up to eight immediately available
frames together, stopping after a batch reaches 64 KiB or a read would wait.
Filtering happens first. Event order and resume IDs are unchanged.
The iOS transport counts comments as activity for its 45-second watchdog.
Set neither option on clients that require JSON heartbeats.

### Mobile transcript pages

With `events_log_delta` (contract 249) a full device or an administrator
reading the gzipped mobile stream can add `rows=log` to a subscription with
`live`, `chat_previews=1` and `visible`. A device can change the open chat
on that same stream. The option fixes the read to `include_automated=0`,
`include_tool_details=0` and `coordination=auto`. Omit `rows_automated` and
`rows_coordination`. Other policies continue to use ordinary transcript reads.

On a live `transcript-updated` for a followed, visible chat, `rows` can then
be an **object** containing the complete `/log` answer after `rows_from`.
It includes the chat preview, the coordination decision and its gaps. The
existing `rows=1` form keeps its array. Each form has a separate cache entry.
The entire object is removed together for a reader denied those words.

Use the object once and only for the matching Host instance, agent, session
and conversation. The authoritative cursor must cover `rows_from`. Compare
the page's `latest_revision` with the cursor, since the SQLite read can be
newer than the wake-up's `head_revision`. Apply only later revisions under
the same coordination visibility. A visibility change, a different automation
setting or a history gap requires the usual `/log` read. In particular, a
stream frame alone must never retire an uncertain outbox item.

The Host sends the original event when a page is missing, partial, too large
(20 turns or 16 KiB for the complete JSON), would replace history, or takes
more than 200 ms. After reconnect use cursor recovery as usual. Replayed
events do not carry pages.

### Negotiated PCM on the Oracle socket

For the `/oracle/v2` WebSocket, `oracle_pcm16` (contract 249) accepts the
upgrade header `X-Pod-Audio: pcm16-v1`. Only a client offering it may
receive the following first text frame.

```json
{"type":"oracle_v2.transport","audio":"pcm16-v1"}
```

Only this acknowledgement on the current socket enables binary audio.
A relay or older Host that ignores the offer therefore keeps the JSON
protocol. Every reconnect negotiates again. Authentication, session
readiness and microphone holds still apply.

Each binary message holds one buffer of little-endian signed PCM16 at the
session's existing sample rate. The payload must be nonempty, even in
length and at most 196,608 bytes, the same size limit as 262,144 Base64
characters. Input represents only `session.input_audio.append`. Output
represents only `session.output_audio.delta`. Audio carrying any additional
metadata, control events and all classic or managed-media transports keep
their existing framing. A legacy audio text frame remains valid after the
offer. The provider connection never receives the mobile framing.

## Core conversation protocol

### 1. Bootstrap: `GET /agents/snapshot`

The one call a client makes to learn everything about the server's agents.
Call it on start, on every SSE (re)connect, and whenever an `agent-roster`
event arrives (on a Host with features `roster_fields` and `agent_row`, only for
the events that section names: the others carry their change, or name the one
row to read).

```json
{
  "agents": [
    {
      "agent_id": "…", "session": "rachel", "persona": "Rachel",
      "backend": "claude", "cwd": "/home/me/proj", "model": "", "effort": "",
      "voice_id": "…", "avatar_symbol": "", "avatar_url": "/avatars/<agent_id>?v=<hash>",
      "model_avatar_url": "/static/avatars/models/rachel.opus.png?v=<hash>",
      "mcp_servers": [], "heartbeat_enabled": false,
      "muted": false, "archived_at": null,

      "backend_session_id": "…", "conversation_id": "…",
      "head_revision": 812, "last_message_id": "…", "last_message": "…",

      "alive": true, "busy": false, "focused": true,
      "latest_state": "idle", "latest_state_ts": 1756800000000,
      "turn_started_at": 0, "last_activity": 1756800000000, "last_turn_end": 1756799000000,
      "status_text": null, "activity": { "…": "see agent-activity" },
      "compacting": false, "context_tokens": 12345, "context_window": 1000000,
      "last_compaction": null,
      "queued_turn_count": 0, "queued_turn_revision": 0, "queue_paused": false,
      "backend_quota": null,
      "background_jobs": {"count": 0, "sub_agents": 0},
      "parent_agent_id": null, "role": "agent", "helper_state": null,
      "child_count": 0, "running_children": 0,
      "schedules": [ { "…": "the agent's scheduled tasks, see below" } ]
    }
  ],
  "focus": "<agent_id or null>",
  "roster": ["Rachel", "Mike", "…"],
  "personas": [ { "…": "saved contact definitions" } ],
  "available_mcp_servers": ["…"],
  "model_avatars": false
}
```

Rules:

- **Compaction says what it did (`compaction_outcome`, R148).** `POST /compact
  {"session": …}` is the only way the Host compacts an agent: it never does so
  by itself, on a timer, at a threshold or at launch. It answers at once
  (`{"ok": true, "status": "started"}`, `"already_compacting"`, or
  `{"ok": false, "error": "<reason in words>"}`; 409). When it cannot start
  at all it still answers in that shape: 503 with `"retryable": true` while
  the runtime is unreachable, 500 otherwise; `compacting` is true while it
  runs, and a send that arrives meanwhile waits and runs after it, in order.
  When it ends, `last_compaction` is `{"outcome", "before_tokens",
  "after_tokens", "after_is_estimate", "detail", "backend", "at"}` (`at` in
  ms; `null` until the agent's first compaction). `outcome` is decided from
  sizes, never from how long it took:
  - Codex: `compacted` needs both sizes, with `after_tokens` <
    `before_tokens`. `before_tokens` is the size Codex last reported for the
    thread (after a runtime restart: the newest token count in the last 64 KB
    of its rollout); `after_tokens` is Codex's own estimate of the new history
    (`after_is_estimate: true`). The compaction runs in the Host's app-server,
    the process that holds the thread.
  - Claude Code: `compacted` on Claude Code's own record of it, the
    `compact_boundary` it writes after `/compact`; `before_tokens` is that
    record's `preTokens`, and `after_tokens` stays `null` (the new size is
    known at the agent's next call, when `context_tokens` shows it; until
    then `context_tokens` is `null`). No record: `not_compacted`.
  - `not_compacted`: refused, failed, stopped, finished without replacing the
    history (Codex), or the conversation did not shrink. `unknown`: a size is missing or it did not finish in time;
    always for a backend that gives the Host no size (Antigravity, Grok).
    `detail` says why in words.
- **`schedules` are the agent's scheduled tasks**, the oldest first, each with the fields
  `GET /agent-schedules?agent_id=` has: `schedule_id`, `agent_id`, `session`, `name`,
  `cron_expression`, `prompt`, `enabled`, `last_run_at`, `next_run_at`, `created_at`,
  `updated_at`. An optional `local_time: true` follows the receiving Host’s local clock including summer time. Omitted or false means UTC. **`prompt` is cut here**: a prompt of more than 400 characters is its first 400
  and `…`. Show it, and never send it back as the prompt; `GET /agent-schedules` has it whole.
  The row of an archived agent has no `schedules`. A reader who may not read the agent's words
  gets these blank, as from `GET /agent-schedules`; a device with limited access, which is
  refused that route, gets `[]`. When one is made, changed, turned on or off, removed or run,
  `agent-roster` of kind `schedules-changed` names the agent's `session`, without the tasks:
  read the snapshot. A one-time message (`pod-admin prompt --delay`) is not among them.
- **Archived agents are optional.** A plain `GET /agents/snapshot` carries
  every agent, archived ones too (`archived_at` set). On a Host that has run
  for a while most agents are archived helpers, and a client pays for them on
  every connect. A client that does not need them at connect asks for
  `GET /agents/snapshot?include_archived=0` (Hosts that advertise the feature
  `snapshot_without_archived`). Only the values `0` and `false` do this;
  anything else is the full list. `agents` then holds only agents that are
  not archived, and the extra key `archived_count` says how many were left
  out. Everything else is the same as in the full snapshot, and each
  remaining row is the row the full snapshot has. An older Host ignores the
  parameter and answers the full snapshot, so keep filtering on
  `archived_at`. The archived agents are read with `GET /agents/archived`,
  below. A client that opts in must expect:
  - `focus` can name an agent that is not in `agents`: archiving an agent
    does not clear the focus.
  - A row's `parent_agent_id` can name an agent that is not in `agents`: an
    archived agent can still have helpers that are not archived. The key
    `archived_parents` (Host contract 83) says which: it is the list of ids
    of archived agents that some row in `agents` names as its parent. A
    parent id that is neither in `agents` nor in `archived_parents` belongs
    to a deleted agent. So a client that hides a helper under an archived
    parent and shows a helper whose parent is gone can keep doing both
    without loading the archive. The list is empty when there is none, and
    the key is absent from a contract 82 Host, where the two cases cannot be
    told apart until the archive is read.
  - `archived_ancestors` (feature `archived_ancestors`, Host contract 340) has
    every archived agent above an agent in `agents`, each with the
    `parent_agent_id` of its own, or `null`: `{"mid-helper-id": "root-id"}`. A
    client that nests helpers follows it from a helper's `parent_agent_id` to
    the nearest agent it lists. Absent from an older Host, and from the full
    snapshot, whose archived rows say the same.
  - `child_count`, `running_children` and `background_jobs.sub_agents` count
    archived helpers too, and `roster` still holds the names of archived
    agents.
  What the Host leaves out for an archived agent is building its row: no
  transcript read, no message preview, no per-agent statement. It also does
  not check it for a stuck state on the way out, with one exception:
  archiving does not stop a turn, so an archived agent that still looks
  active is checked and repaired as before: its last state is a busy one, it
  has a live process, the turn dispatcher still holds its slot (a slot left
  behind by a turn that died is freed this way), or, on a Host whose turns
  run in a separate runtime process, that runtime holds queued work for it.
  An archived agent that is idle but whose bound session has lost its
  transcript is repaired when the archive is listed or the agent is restored.
- `head_revision` and `conversation_id` are the same values `/log` reports.
  If a client already holds a cached chat for this agent, it is current iff
  the cached `conversation_id` matches and the cached revision equals
  `head_revision`. Anything else means: fetch.
- `busy` means a turn is running. `latest_state` is one of the agent states
  below and is the value to render, not `busy`.
- The snapshot is read-only: calling it never changes server state, so it is
  safe to call as often as needed (the server reconciles stale state on the
  way out).
- `avatar_url` is the agent's own portrait (`/avatars/...`) when it has one,
  empty when it has a symbol instead, else a picture the Host ships: the face
  of its name, or the robot it was given when it was made
  (`/static/avatars/robots/<tool>/<file>`, feature `robot_pre_avatars`, Host
  contract 348), or its tool's default. A robot stays the same for that agent
  until it has a portrait or a symbol, and is not listed by `/agent-portraits`.
- `model_avatar_url` is the bundled portrait drawn for the model this agent
  runs on, empty when none is bundled for that persona and family. It is
  offered whether or not the user wants it; `model_avatars` is the Computer's
  preference, so a client can honour a toggle without refetching. The server
  leaves it empty for an agent with a portrait the user chose, so preferring
  it can never replace an uploaded or generated picture.
- `backend_quota` is `null` unless fresh provider evidence says this agent's
  backend cannot serve a new turn. Otherwise it is `{"state": "exhausted",
  "provider_id", "reason" (credits_depleted: the workspace must be refilled |
  usage_limit: wait for the reset), "window" (five_hour | seven_day | unknown), "resets_at"
  (ISO time or null when the provider gave none), "observed_at"}`. An agent never switches provider when its quota runs out (host contract
  26 removed the `fallback_backend` and `fallback_model` fields; older apps
  read them as absent). It is a warning to show before the user sends, never a
  reason to refuse the send: an account switch may still serve the turn.
  The Host refreshes usage every five minutes and sends `agent-roster` with
  `kind: "backend-quota"` when the picture changes.
  On a Rust Host from contract 167 (feature `backend_quota_near`) it can also be
  `{"state": "near", "provider_id", "reason": "usage_limit", "window"
  (five_hour | seven_day), "used_percentage" (0 to 100, below 100), "resets_at"
  (ISO time or null), "observed_at", "failover" (none | unknown)}`, the shape of
  `exhausted` with `used_percentage` and `failover`; and `exhausted` gains
  `used_percentage` too, the share of the window it names (0 to 100), null where
  that is not known (window `unknown`). On both, `resets_at` is UTC to the
  second (`2026-11-23T18:00:00Z`), whatever form the tool gave it in. The account
  this agent runs on is near a limit. It starts at 80% of the five-hour window
  (about an hour of steady work left; the same share as the five-hour
  `provider-limit` warning) and at 90% of the weekly window (80% of a week would
  leave a warning up for more than a day), names the most used window, and
  stands until that window resets or the tool is on another account (on a login
  the Host cannot name, only while the word of it is fresh); at 100% the
  row is `exhausted` instead. It is set only when no other seat of the tool would
  take the turn, since account switching would hide the limit: `failover: "none"`
  means the Host knows no seat would (it switches no accounts, or its seats
  reading shows no other seat below those shares for the model the agent runs,
  its own or the tool's default), `"unknown"` that it cannot know (`--accounts
  follow`, where another Host switches, or a seats reading that is old, failed,
  missing or does not say enough). A Rust Host gives no `near` where it cannot
  know (no new number; before this, it warned with `failover: "unknown"`): a
  warning is for a pool near its end, never for one seat while others may have
  room. Where it switches the seats itself and its reading of them is old or
  missing when a row would turn `near` or `exhausted`, it reads them itself, at
  most once a minute for the tool, and judges again when the reading is in (the
  apps are told by `agent-roster` as below); so `near` carries `failover:
  "none"` only. `exhausted` still stands with `failover: "unknown"` where it
  cannot know: a used-up account is never hidden. The Host looks again every five minutes, a second after a named
  window resets, and after each seats reading or switch made from the desk or
  its switcher (a switch by the owner's selector is seen at the next turn end or
  look), and sends `agent-roster` with `kind: "backend-quota"` when the warning
  appears, changes window or reset (to the minute), grows by a whole percent,
  changes `failover` for a model its agents run, or clears.
  Example: `{"state": "near", "provider_id": "claude", "reason": "usage_limit",
  "window": "five_hour", "used_percentage": 84.0, "resets_at":
  "2026-11-23T18:00:00Z", "observed_at": "2026-11-23T15:12:40Z", "failover":
  "none"}`.
  From contract 176 (feature `quota_pool`) a Rust Host judges `exhausted` by
  the switcher's own choice: the row is `null` while the Host's switcher would
  move a turn of the model the agent runs (its own or the tool's default) to
  another seat now, asked on the switcher's own reading of the seats (what the
  tool said of each seat, including a seat it calls unavailable, models it
  closes, a degraded seat and a seat that may run over its week), with the seat
  in use taken as used up. The seat in use is the one the last switch moved to.
  Otherwise `exhausted` gains `failover` (`none` | `unknown`, as on `near`), and
  where the switcher would move the turn nowhere, `resets_at` is the soonest
  moment a seat that could serve the agent's model regains room (the one in use
  among them), where that is sooner than the reset the tool named; `window` and
  `used_percentage` stay those of the account in use. When that moment comes the
  Host reads the seats again, and the row clears if the seat has room (until that
  reading, `resets_at` stays the moment that passed, never a later one). A seats
  reading that is old or failed never hides a used-up account: the row stands
  with `failover: "unknown"` and the account's own reset.
  By kind of Host: one that switches no accounts (`--accounts none`), or one
  with neither the owner's selector nor an automatic switcher lane for the tool,
  says `exhausted` as before with `failover: "none"`. One beside another Host
  (`--accounts follow`) cannot know the other's seats: `failover: "unknown"`, the
  row stands. One with the owner's selector and no automatic lane reads the seats
  when an app asks for a reading, when a seat a row waits on regains room, and,
  where its reading is old (ten minutes after it was made), when a row would turn
  `near` or `exhausted`; until that reading is in, the row says `exhausted` with
  `failover: "unknown"`, or no `near`. A tool with no pool this Host switches is
  one account and its whole pool, so its `failover` is `none` and `near` shows:
  a tool with neither the selector nor the automatic lane (Antigravity), one the
  owner's seat tool leaves out of its list while it lists another, and every
  tool on a Host without a seat tool.
  `GET /backend-usage` then gives each tool whose seats were read a `pool`
  beside its `windows` (`providers.<tool>.pool`): `{"seats" (in all),
  "with_room" (seats with room for a turn of no model in particular, as the
  switcher reads them), "used_up", "active_alias" (the seat in use, or null),
  "next_alias", "switched" (the last switch of the tool's seats this Host made, by
  its switcher or by hand: `{"from_alias", "to_alias", "at"}`, or null; a switch
  by the owner's selector alone shows as a new `active_alias`), "next_reset_at"
  (the soonest moment a used-up seat regains room,
  or null), "regains_room_at" (only where every seat is used up: when the first
  regains room; else null), "stale", "observed_at"}`, moments in UTC to the
  second. `next_alias` is the seat the Host's switcher would move to were the one
  in use used up (the owner's selector may choose otherwise), null where no
  other seat has room or the reading is stale. A seat that cannot be read is
  counted in neither number; on a `stale` reading (old, failed, or the switcher
  off) `with_room`, `used_up` and `next_alias` are null and `regains_room_at` is
  null, since an old reading says nothing of now. A tool with no seats read has
  no `pool`. The Quota keeper's push that a window of the account in use runs low
  is not sent while another seat would take the turn (its receipt is cancelled,
  "Another seat of the pool has room; the Host moves to it").
- `parent_agent_id` is the agent that created this one (a helper's parent,
  or a fork's source), else `null`. `role` is `agent`, `helper` or `janitor`.
  `helper_state` is `null` unless `role` is `helper`; then it is `running`,
  `reported` (its report reached the parent, or its own session sat idle
  past `[agents] helper_idle_after_minutes`, 30 by default), `ended-unreported`
  (Rust feature `helper_ended_unreported`, its last turn settled without a report
  and it has no queued or background work), `done` (the parent or the user
  accepted it), `failed` or `abandoned` (the parent was deleted or archived;
  helpers are flagged, never deleted with it). On a Rust Host a `reported`
  helper reads `running` while a turn of its runs (a progress message to its
  parent marks it reported while it works on) and `reported` again once that
  turn is over; an `agent-roster` event (`kind: helper-state`) is sent at
  each such change. `GET /agent-helper-state` answers the same. `done` stays
  `done` while the helper works. With feature `helper_state_below` (Rust
  Host contract 211, issue 936) a helper also reads `running` while some
  helper below it, at any depth, is a working seed: not archived, and at
  work by itself, either reading `running` by its own state (as above, a
  reported helper in a turn counts) or in a turn of its own that runs now
  whatever its own state says (a `done` or `ended-unreported` helper given
  more work keeps reading `done` or `ended-unreported` in its own row). It
  reads its own state again once the last seed below it stops: a `done` helper whose own helper still works reads `running`, then
  `done`. Its own state is not changed (what its parent accepted stays).
  The lift passes up every maker of a seed's line, archived makers and
  makers that are no helpers included: a seed below an archived helper
  still lifts the helpers above that archived one. An archived helper's own
  work is no seed: it lifts no helper above it. It keeps its own
  `helper_state` in its row and opens by its session. When a helper starts,
  stops, is archived or restored, each helper up its line that is not at
  work itself gets an `agent-roster` event (`kind: helper-state`) of its
  own, after the helper's, up to and including the first maker that is a
  seed itself. A turn of a helper that does not read `running` by its own
  state starting or ending is told the same way: a `helper-state` event
  about it (its own `fields` unchanged, its maker's `parent` fields
  moved), then the helpers above it. `child_count` counts the agents whose
  parent is this one and `running_children` those whose rows read
  `running` or that are helpers in a turn of their own now. Both count
  direct children only, archived ones included, as before this feature: a
  direct child that is archived and reads `running` is counted in its
  maker's `running_children` (and `background_jobs.sub_agents`,
  `latest_state` `background`) though it lifts no helper above it. Nest helpers under their parent; a done helper is archived
  after the grace period (`[agents] helper_archive_grace_hours`, 24 by
  default). `agent-roster` with `kind: "helper-state"` asks for a refetch; on
  a Host with feature `roster_fields` it carries the helper's and its
  parent's changed fields instead ([below](#one-agents-change-in-its-roster-event-and-one-agents-row-features-roster_fields-and-agent_row-rust-host-contracts-182-and-183)).
- `background_jobs` separates the two kinds of work that keep an agent busy
  after its turn ends. `sub_agents` is the number of its helper agents still
  `running` (the same number as `running_children`). `count` is the number
  of active background processes: jobs that are not the watcher job
  `clarp-sub-agent --clarp-agent` registers for a helper (kind `sub-agent`
  whose `detail` or `metadata.helper_session` names one of this agent's
  helpers), so a helper is never counted twice. Either makes `latest_state`
  `background`. Show the numbers from `background_jobs` (a badge);
  `status_text` does not repeat them. When the agent has set no status of
  its own it describes the activity instead: one running helper as
  "slice5-helper: running tests" (the helper's own status, else its latest
  activity summary), several as a roll-up such as "3 working, 1 waiting"
  (`working`, `waiting`, `idle` from each helper's latest state), and a
  process by its latest progress line or title ("CI: build 3/10", the most
  recently active job when there are several). Helpers and a process are
  joined with " · ". Only a process with neither title nor progress falls
  back to a bare "1 background process". Before Host contract 16 `count`
  included the mirror jobs and `sub_agents` counted jobs of kind
  `sub-agent`.
- There is no `/sessions` in this layer. The list of chats is
  `agents[].session` filtered by `archived_at == null`.

#### Archived agents: `GET /agents/archived`

The agents `include_archived=0` leaves out, a page at a time, for an archive
screen. `limit` is a whole number from 1 to 200 written in plain digits
without a leading zero (default 50); `cursor` is the `next_cursor` of the
previous page.

```json
{
  "agents": [ { "…": "the same row as in /agents/snapshot", "archived_at": 1756800000000 } ],
  "next_cursor": "<opaque, null on the last page>",
  "total": 1019
}
```

Rows are in the order most recently archived first. A request without a
cursor asks for a current listing: the Host builds every archived agent's
row and holds that listing for five minutes. A request with a cursor is cut
from the listing the Host holds at that moment, without building anything,
whichever client's first page built it. So the Host builds once per first
page, not once per page, however many clients page at the same time.

A cursor names a place in the order (the last agent of the page before), not
an offset and not a listing. A walk therefore goes on from the same place
when the held listing has been replaced by another client's first page, when
it has expired (the Host builds a new one for that page) and after a Host
restart. What a walk returns:

- A later page shows the listing the Host holds when the page is asked, and
  that listing can be up to five minutes old. Its rows are as they were when
  it was built: an agent restored since then is still returned, with the
  `archived_at` it had; an agent archived since then is not in it; an agent
  restored and archived again is still at its old place with its old
  `archived_at`. Only a first page, any client's, or the five minutes bring
  a current listing.
- No agent is returned twice.
- An agent that is archived for the whole walk is not missed.
- `total` is the number of agents in the listing that answered the page, so
  it can differ from one page to the next.

Start again without a cursor for a current listing.

What a first page costs the Host: it builds every archived agent's row,
which is the work `include_archived=0` saves a connect, and the Host builds
one snapshot or listing at a time, so every snapshot request, with or
without `include_archived=0`, waits while that build runs. Ask for a first
page when the user opens the archive, not on connect and not on a timer.

A `limit` that is not 1 to 200 written that way (`0`, `201`, `007`, `+5`,
`5.0`), or a cursor the Host did not issue, is
`400 {"error": "invalid archived agents query"}`; an empty value counts as
absent. A cursor is good for the Host build that issued it: after a Host
update it can be refused, so on a 400 start again without a cursor. A Host
without the feature answers 404; read the archived rows from the full
snapshot there.

### 2. Load a chat: `GET /log`

```
GET /log?session=rachel&limit=100
GET /log?session=rachel&limit=100&after_revision=812
GET /log?session=rachel&limit=100&before=<message_id>
GET /log?…&include_automated=0&include_tool_details=0
```

| Parameter | Meaning |
|---|---|
| `session` | required |
| `limit` | 1–5000, default 100 |
| *(none of the below)* | **Tail snapshot**: the newest `limit` messages in display order. |
| `after_revision=N` | **Delta**: every message whose `revision > N`, ascending by revision. Includes messages that changed, not only new ones. |
| `before=<message_id>` | **Older history**: the `limit` messages older than that message. An older page may hold again a row the newer page had: merge by `id` (rules below). |
| `include_automated=0` | Hide heartbeat, leader, and watcher traffic. |
| `include_tool_details=0` | Collapse tool cards to one summary card per message; fetch `/message-tool-details?session=&message_id=` on demand. |
| `coordination=auto\|hide\|show` | Feature `hidden_coordination`: leave coordination between agents out (`hide`), keep it (`show`), or follow the chat's setting (`auto`). Absent: every row, as before. |
| `view=conversation\|casual\|session` | Features `chat_view` / `casual_view`: `conversation` and `casual` return only the rows of the conversation view (before the page limit) and echo `view` (`casual` also tags rows with `view: "casual"`); `session`, or absent, returns every row as before. |
| `coordination_read=show\|hide` | With `coordination` on a delta: the `visibility` the client's cache was read under. When it differs from the answer's, the answer says `replace_required: true`. |

Response:

```json
{
  "conversation_id": "…",
  "turns": [
    {
      "id": "u-<client_msg_id>  |  <server id>",
      "role": "user | assistant",
      "text": "…",
      "timestamp": "2026-09-02T05:41:00.123Z",
      "revision": 812,
      "kind": null,
      "tool_name": null,
      "tools": [ … ],
      "display_cells": [ … ],
      "origin": "user | agent | heartbeat | leader_tick | watcher | schedule",
      "sender_agent_id": null, "sender_name": null, "sender_session": null,
      "reply_to_agent_id": null, "reply_to_name": null, "reply_to_session": null,
      "automation_kind": null,
      "audience": "user | agents",
      "read_into": { "trace_id": "…", "turn": 41, "at": "start | steer" }
    }
  ],
  "latest_revision": 812,
  "has_more": false,
  "replace_required": false,
  "missing": false,
  "latest_ts": "…", "cwd": "…", "file": "…", "includes_automated": true
}
```

Rules:

- **Identity is `id`.** Two turns with the same `id` are the same message; the
  one with the higher `revision` wins. Never match messages by text or position.
- **A user message's `id` is `u-` + the `client_msg_id` the client sent.** So
  the optimistic bubble the client paints and the durable row the server files
  have the same id, and confirmation is an id lookup.
- **Any other `id` is opaque.** The Host's own ids come in forms (`live-…` for
  a row a turn streamed into, and for the first block of a provider message the
  import stores under the same id; `blk-…` for that message's later blocks;
  `msg-…` for a line without a provider message id, which follows its position
  in the transcript), but a client never parses them: compare ids for equality
  only. A row of a provider message keeps its id when the transcript's lines
  shift; a positional `msg-` id changes with its line's position.
- **The spoken part is not the written body.** An assistant row's `text` keeps its voice
  markup. What it marks with `<speak>…</speak>` is the part said aloud (the Host makes it a clip
  where speech is set up). The tag can say what language its words are in (`<speak lang="en">`),
  so read it with its attributes. An app shows it as a separate spoken block, apart from the written
  body (iOS: unfolded and foldable, with replay; Android may draw a spoken summary row, for a
  long reply), or leaves it out (the desktop). The written body is the text outside the
  `<speak>` blocks, with the voice's own markup (`<vox>`, `<break>`, emotion tags) taken out. A
  row with nothing written has its spoken words as its answer.
- **A row's text comes before its tools.** An assistant row's `text` is what the agent wrote, and
  its `tools` (and `display_cells`) the calls its message made, in the order it made them: draw
  the text first, then the calls, while the turn runs and once it is settled alike. A message
  that wrote, called a tool and wrote again (Claude, text and `tool_use` blocks in one message)
  is one row on the Rust Host: its `text` holds all its words, the blocks joined by a blank line,
  and its `tools` its calls. Where between the words a call stood is not kept, so it is drawn
  after them; the live turn shows the message's item before its call's item too. A row imported
  from a transcript is split at the message's blocks (`blk-…` rows, above), so there the rows
  stand in the order the agent wrote them.
- **The other agents a row names are the roster's.** The other agents a row
  names (`sender_name` and `sender_session` by `sender_agent_id`,
  `reply_to_name` and `reply_to_session` by `reply_to_agent_id`) are the
  roster's at the moment of reading. They change without the row's revision
  moving: a follower learns of a rename or a removal from the roster's events,
  not from the row. A removed or archived agent is named as it was last, until
  a new agent is created under the removed one's session name: the new agent
  takes over its id, and the old rows then carry the new name.
- **`latest_revision` is the cursor.** Store it with the conversation and pass
  it back as `after_revision` on the next delta. After a delta, set the cursor
  to the response's `latest_revision`, which never exceeds the rows actually
  returned (when `has_more` is true the server holds the cursor back so the
  next call continues the backlog).
- **A goal's check-in is the Host's own (Rust Host contract 163, feature
  `goal_wake_quiet`).** The message a durable goal wakes its agent with is an automated row:
  `automated` true, `automation_kind` `goal` and the text "Goal check-in" in place of the
  prompt, which only the agent's tool reads. Its queue item reads the same, and it cannot be
  reworded. What the agent answers in that turn is an ordinary reply. An agent's check-ins
  among its newest rows that were written before its Host showed them so are sent once more,
  at a newer revision, so a delta gives an app that holds one the row as it is now, to replace
  where it stands; one the app does not hold belongs where its timestamp puts it.
- **A turn for an afterthought is the Host's own too.** Where a check of
  [proactive thinking](#proactive-thinking-proactive-settings-and-agent-proactive-feature-proactive_thinking-rust-host-contract-304)
  has the agent act on what it found at once, the message that wakes it is an automated row as a
  goal's check-in is, with `automation_kind` `afterthought` and the text "Acting on an afterthought".
- **So is a turn for a background command.** An agent that rests is woken when a command of its own
  has ended after the process that started it had gone. That message is an automated row as a goal's
  check-in is, with `automation_kind` `command` and the text "A background command ended".
- **What the Host tells an agent about an organization is not its owner's message (Rust Host
  contract 357, feature `host_words`).** That its owner let it into a chat or did not, or that
  something they said yes to could not be done, reaches an agent in its own conversation, with the
  ids and the commands it needs. That message is an automated row as a goal's check-in is, with
  `automation_kind` `organization` and the text "Note about an organization". The owner has a row
  of their own about the same, with names and no ids: `role` `assistant`, `origin` `system`, `text`
  in English, and `said` for an app that says it in its user's language:

  ```json
  "said": {
    "key": "org.let_in",
    "params": { "agent": "Otto", "person": "Anna" },
    "text": {
      "en": "You let Otto into the chat with “Anna”.",
      "nb": "Du slapp Otto inn i chatten med «Anna»."
    }
  }
  ```

  An app says it from its own catalog by `key` and `params`, and takes `text` where it has no words
  for the key in that language, or where a param that its words use is empty, as it does with
  [turn errors](turn-errors.md#the-error-object). A param is a name as others gave it: show it as
  plain text, and marked as a name, as `text` has the names of other people, their agents and rooms in
  quotation marks. The keys are `org.let_in` (`agent`, `person`), from contract 378 `org.not_let_in`
  and `org.request_gone` (`agent`, `person`: empty where it is not known), `org.readers_not_done`,
  `org.readers_partly_done`, `org.ending_not_done` and `org.ending_partly_done` (`artifact`),
  `org.sharing_not_done` and `org.sharing_partly_done` (`artifact`, `org`, from contract 383),
  `org.profile_not_done` and `org.profile_partly_done` (`org`), `org.move_not_done` and
  `org.move_partly_done` (`agent`, `to`: the organization, empty for the owner alone). One is about
  no organization: `agent.asked_no_more` (`questions`, from contract 383), for what an agent still
  asked when its owner [archived](#who-archived-an-agent-feature-archive_by_anyone-rust-host-contract-200)
  it. An older app shows `text`. A link that an agent had asked for is told of the same way
  ([Sharing with a link](#sharing-with-a-link-share_links)): `automation_kind` is `link`, the text
  "Note about a link", and the keys are `link.made` and `link.not_made` (`artifact`).
- **A turn on another model provider than its agent's is a failure of its own (Rust Host
  contract 170, feature `codex_own_provider`).** The kind `provider_mismatch`: see
  [Agent lifecycle](#8-agent-lifecycle). It is never tried again.
- **A turn whose CLI is missing fails at once (Rust Host contract 303, feature
  `tool_missing`).** The kind `tool_missing` (turn error code `tool_missing`, key
  `error.tool_missing`, params `backend`, `install`, `sign_in`): the agent's CLI is not on the
  computer, or is a version the Host cannot run (OpenCode 2.x). The turn is never tried again;
  its sentence names the install and sign-in commands. The Host looks for each CLI on every
  launch, so one installed after it started runs at the next message. A single-user Host
  (no account mode) answers `can_login: true` on `/backend-auth` for Claude, Codex and Grok,
  and an `auth` failure from a tool never signed in has the key `error.auth_not_signed_in`.
  See [turn errors](turn-errors.md).
- **A turn ended from outside the Host is a failure of its own (Rust Host contract 190,
  feature `ended_from_outside`).** The Host stops a turn through its shim, never by a signal.
  When a signal from outside the Host (an operator's `kill`, a service manager) ends a turn's
  process and the Host was not asked to stop it, the turn fails with the kind
  `ended_from_outside` (`agent-state` `detail.reason`), and its reason is "The turn's process
  was ended from outside (SIGTERM)", naming the signal, in place of what the tool wrote as it
  was ended (Claude Code's "claude reported an error", an OpenCode turn's `interrupted`). Only a
  failure that says nothing more than that the process went is replaced, also a `connection` or
  `timeout` (what a killed tool prints as its pipes close): a kill is not retried as a network
  that dropped. One about the account (`usage_limit`, `auth`, …) keeps its kind, so its account
  switch still happens. It is never tried again, and it is not counted against the agent's backend. A
  Stop through the Host still ends the turn as `interrupted`. A turn on a kept lane (the chat
  lanes, the Codex goal lane) is not covered yet (issue 850).
- **A conversation too long for its model is a failure of its own (Rust Host contract 166,
  feature `prompt_too_long`).** Such a turn fails with the kind `prompt_too_long`, and its
  reason is "This conversation is too long for the model. Compact it or start a new one",
  with the tool's own words after it. It is never tried again and waits for no account.
  Before contract 166 it was `runner_exit`.
- **A turn's end says why it did not complete (Rust Host contract 162, feature
  `turn_end_reason`).** The row that closes a turn carries `turn` (`turn_id`, `status`,
  `started_at_ms`, `ended_at_ms`, `worked_ms`, `tool_count`). When `status` is not
  `completed`, `turn.reason` is the Host's own sentence of why it ended: the failure as its
  user is told it, who stopped it and why, what interrupted it, or that a newer message's
  turn replaced it. It is absent on a completed turn and on ends written before contract
  162. It adds no row: an automated turn that fails stays quiet in the chat.
  From Rust Host contract 191 (feature `failure_kind`), a turn whose `status` is `failed`
  also carries `turn.kind`: its failure's kind, the word `agent-state` `detail.reason` says
  (`ended_from_outside`, `usage_limit`, `auth`, `connection`, `prompt_too_long`, ...). The row
  that says why it failed (origin `system`, id `marker-<message id>`) carries the same word as
  `failure_kind`; its own `kind`, the sort of row, is unchanged. Key a style on these rather
  than on the words: a turn ended from outside the Host (`ended_from_outside`) is no failure of
  the agent's tool. They are absent where the Host keeps no kind (a turn that did not fail, a
  message that was never run) and on rows written before contract 191.
- **Pages read back with `before` can share rows; merge them by `id`.** A page holds each
  row once, with its newest version, at its place in the conversation. A row that was written
  again after its place (a tool call that ended after later rows were written, a row the Host
  updated) can come again on the older page read with `before`, with the same or a lower
  `revision`. Merge pages by `id` and keep the higher `revision`, as for any two copies of a
  row: a row two pages hold is one row, never shown or counted twice (issue 730).
- **`has_more`** on a tail snapshot or an older-history page means older
  messages exist before the first one returned. On a delta it means more
  changed messages exist after the last one returned; call again.
- **`replace_required: true`** on a delta means the server cannot express the
  change as a delta (the conversation was rebuilt or rewritten). Discard the
  cached chat and load a tail snapshot.
- **`conversation_id`** changing between two responses for the same session
  means a genuinely new conversation: the agent was reset, or it is a new agent.
  Discard the cached chat. A relaunch of the backend CLI or a conversation fork
  never changes it (Rust Host contract 153; before that, and on the Python Host, a
  relaunch could). A Host may keep the id across a reset and say so with
  `replace_required` instead; either way, drop the cache and reload the tail.
- **Every row carries `conversation_id` and `session_id` (Rust Host contract 153,
  feature `conversation_fork`).** `conversation_id` is the agent's, the same value as
  the response's. `session_id` is the backend session that produced the row: the agent's
  own, or its conversation fork's (below). It is absent where the Host does not know it
  (rows written before its tool named a session, rows brought from another Host).
- **Conversation forks (feature `conversation_fork`, Rust Host contract 153, issue 718).**
  Apps draw the fork when the feature is listed in `/server-info` and the agent's row
  in `/agents/snapshot` has `conversation_fork: true`. The Host enables eligible agents
  by default. The owner can disable forks or limit them with `[conversation_forks]`.
  Another key there, such as `own_turns` of contract 322, changes nothing.
  From contract 326 (`conversation_fork_front_desk`), a default send in Conversation view that
  comes while a turn runs goes to the front desk that answers in `casual` view (see
  [Conversation and Session views](#conversation-and-session-views)). It is a copy of the agent's
  session that can only read, or, for a tool whose sessions cannot be copied, a session that is
  given the chat and the running turn. It chooses one of:
  - it answers, and the turn goes on. The answer is an ordinary assistant row with
    `audience: "user"`, no turn and the trace of the message. It is written only while that turn
    still runs and the user has neither written nor been told anything newer; otherwise the message
    is judged again, or is the agent's own where it is idle.
  - it hands the message to the agent: into the running turn where that takes words, or to run
    by itself when the turn ends. It may say so in the chat, or leave the answer to the agent.
  - it stops the turn, and the agent goes on with the message. What it says of that is written
    once the turn is gone, and not once the agent is over with the message: not below its answer.

  The send is answered at once (`queued: false`, and `while_busy: "steer"` where it asked for
  that). Messages sent before anything is chosen are judged together, as one, and get one answer.
  A message that is not answered there reaches the agent word for word and in the order it was sent,
  also where the front desk's model fails, or the Host restarts before it has chosen: the answer
  is then the agent's, and nothing is written before it.
  Something the user sends past the front desk meanwhile (with `after_turn` or `take_over`, in
  Session view, in a call) first gives those messages to the agent. Where the agent cannot take
  them within 10 seconds, the send is `503` and nothing of it is kept: send it again.
  `/live`, `POST /stop` and the queue are the agent's own turn's, as without forks.
  An older Host ran a second, read-only turn beside the agent's own: its rows have a `session_id`
  of their own, `/live` and the live event stream had `main_turn`, and `POST /stop` took
  `target: "main"`. Such rows stay as they were written.
- **`missing: true`** with an empty `turns` means the agent has no
  conversation yet. Render it as empty, not as an error.
- **Where a turn's working line goes (feature `live_read_rows`, Rust Host contract 185).** After
  the last row in the live turn's `read_rows` (the messages read into the running turn, oldest
  first; [Live items](live-items.md) §1.4). Where `read_rows` is absent, as before: after the
  turn's own message, before the first row written after the turn began. A message steered into
  a running turn is in `read_rows`, so the working line goes below it; a message that waits for
  the next turn is not, so the working line stays above it. A message read together with the
  turn's own at its start is in `read_rows` from the turn's first `turn` op, marked `start` in
  `read_rows_at` (feature `read_into_at`, Rust Host contract 195), and in no turn does it split
  the work.
- **A message read into another turn says so on its own row (feature `read_into`, Rust Host
  contract 189, issue 845).** A user row whose message was read into a turn other than its own
  (steered into the running turn, or read together with the turn's own message at its start)
  carries `read_into`, an object: `trace_id`, that turn's trace, and `turn`, its number on the
  Host. The trace is the id the live view gives the turn (`GET /live` `turn.turn_id`,
  [Live items](live-items.md) §1.4), which is the `trace_id` of the message the turn began for
  where that message has one. It is the trace and not a row id because that is how the live
  turn names a turn: it says only its `turn_id`. Match `read_into.trace_id` against `GET /live`
  `turn.turn_id`, which always works. Matching it against the `trace_id` of the turn's own
  message row works only where that message has a trace: a message sent without one has
  `trace_id` `""` on its row, while the turn's `turn_id` (and so `read_into.trace_id`) is
  `turn-<id>`. `turn` is the Host's own count of the agent's turns; no other field of a row
  carries it, so match by `trace_id`. The Host writes the row in the same write as the read that joined it, and
  `read_into` is on the row's first revision: a client that fetches `/log` on
  `transcript-updated` before the live `turn` op with `read_rows` arrives already knows the
  row belongs above the turn's working line. From Rust Host contract 195 (feature
  `read_into_at`, issue 859) the object also says how the message was read, as `at`: `start`,
  read together with the turn's own message in the prompt the turn started with (it waited
  behind that message, and the turn took it along), or `steer`, read into the turn as it ran. A
  message read at the start stands above all of the turn's work, as part of what the turn was
  asked: do not split the turn's work at it, neither while it runs nor in history. Splitting a
  turn's work at the user's messages is the client's own (the Host's rows only say how each was
  read): clients split only at messages read as a `steer`. The live turn marks its `read_rows` the same way (`read_rows_at`). Without
  `at` (an older Host), every read row splits as before. Absent on every other row: a message that started
  its own turn, one that waits (it has no row yet), and a message a conversation fork answered
  (the fork's turn is its own). A row keeps `read_into` however that turn ends, also when a
  newer message's turn replaces it (its end's `status` `replaced`): the message was read into
  it, and a row's content changes only with its revision. Rows written before contract 189 carry it too where the Host's
  log holds the join. Place a row whose `read_into.trace_id` is the running turn's `turn_id`
  above that turn's working line, as `read_rows` would. The field is absent, never null, on a
  row that was not read into another turn, so a client tells "not read into" from "an older
  Host" by the feature `read_into` in `/server-info`, not by the rows; without the feature,
  place the row by `read_rows` as before.
- **A message that waits enters the conversation where its turn starts (feature
  `waited_send_order`, Host contract 115).** A user row is written when the
  message reaches the agent: at once for a send that starts a turn or is steered into one; for
  a send that waits (the agent is busy and cannot take it), only by the write that starts its
  own turn. Rows are never moved or re-timed: a row's place is its place for good. Such a row
  carries `sent_at` (ISO, the same form as `timestamp`): the time it was sent; `timestamp` is
  when its turn started, or one millisecond after the row above it where that is later (the
  Rust Host, issue 798: every row is later than the row above it in the conversation, so a
  client that orders rows by `timestamp` draws them in the conversation's order even when the
  answer before it ended in the same millisecond; and the end of the turn before it, which
  gives that turn's last row a new `revision`, comes before it in a delta). `sent_at` is absent
  on every row that did not wait. While it waits the
  message is an item of `GET /turn-queue` (see Queue), not a row. A client may rely on this:
  an accepted message is either a queue item or a row, never both and never neither, because
  the write that starts its turn writes the row and takes the item out of the queue in one
  transaction. A local bubble whose `client_msg_id` is in neither was deleted.
- **Delivery state (feature `send_delivery_state`, Host contract 78).**
  A user row whose current `trace_id` has a launch
  receipt carries `delivery: {state, rev, seq, for: {client_msg_id,
  trace_id}}` with `state` one of `pending_launch` (saved, waiting for
  handoff; a display hint, never permission to retry), `stopped` (stopped
  by the user's Stop before handoff; a send the paused queue still holds is run
  by the resume and then reads `handed_over`) or `handed_over` (handoff recorded,
  outcome unconfirmed; not "started"). `handed_over` is recorded only once
  the prompt can have left: a steer the backend refused before sending
  anything leaves or puts the receipt back at `pending_launch` (new `rev`),
  and the send then runs from the queue (Host contract 103). Absent means unknown, and the whole
  block is omitted when the Host cannot observe the same F4-capable runtime
  process before and after its read. Every response carries
  `delivery_stop_generation` (the page's projection epoch) and
  `delivery_scope {server_id, agent_id, runtime_release, runtime_instance}`.
  Optional parameters, independent of `after_revision`:
  `delivery_since=<seq>&delivery_stop_generation=<G>&delivery_runtime_release=<R>&delivery_runtime_instance=<I>`
  returns `delivery_updates` `[{message_id, delivery}]`, `delivery_cursor`,
  `delivery_more` and `delivery_cursor_expired`; a cursor is valid only with
  the exact epoch and runtime scope it was taken under, so any runtime
  restart resets it. Receipts changed by an older runtime stay unknown. `delivery_since=0` (or `delivery_bootstrap=1`)
  starts a bootstrap pass that fixes `delivery_until` and the epoch on its
  first page and must be continued with
  `delivery_bootstrap=1&delivery_since=<cursor>&delivery_until=<B>&delivery_stop_generation=<G>`
  until `delivery_more` is false. Expired means: reload the chat and
  bootstrap again. A `/send` 200 carries no `delivery`: the client learns it
  only from `GET /log`; every 503 body is unchanged. The fields are served
  only when the Host can bind the answering runtime process to the runtime
  unit's main process with one bounded manager read per `/log` response
  (the runtime reports its pid, start time, boot, cgroup and invocation in an
  internal `attestation` status field); otherwise they are omitted.
- A growing assistant reply appears as one message whose `text` and `revision`
  change on successive deltas. Replace it in place.

Provenance. `origin` says what triggered the row. `sender_*` names the
**author** of an incoming `user` row written by another agent (`origin: agent`);
the assistant row that answers it keeps `sender_*` empty and carries the answered
agent in `reply_to_*`. Render that as a compact "Replying to …" marker, never as
the other agent's message: the current agent wrote it, and nothing forwarded it
onward unless the agent itself sent a message.

Coordination between agents (Host contract 108). `audience` says who a row is
for: `agents` when the turn it belongs to was started by another agent's
message, else `user`. Every row of that turn has it: the incoming prompt, the
live and final rows, and the thinking, tool and reply rows the transcript
import brings in. The user's own word (origin `user` or `oracle`) is never
coordination, whatever sender it names. Otherwise a message is another agent's
when its sender is another agent of this Host, or when it arrived as an agent's
(`origin: agent`) with no sender this Host knows (an agent of a peer Host); a
message an agent sends itself is not. A send made from an agent's own turn is
that agent's, whatever origin it claims, and so is a peer Host's (it names itself with `X-Clarp-Peer`, which only the Hosts' own peer senders set and the relay never forwards); addressed to itself it is the agent waking itself (`origin: automation`). A send that names a sender and no origin is an agent's message (`origin: agent`), as it always was. The mark is the flag, and the Host sets it: it reads it from the turn's
trace, never from a row's `origin`, and no sender can set or clear it. An agent
never hides anything by its own say-so. It can only show something, by an
explicit act addressed to the user: a note (`POST /agent-notes`), a decision
card or an artifact, each shown whatever turn made it. A coordination turn the
user steps into (a message of theirs steered into it while it runs) is `user`
from then on: its rows get new revisions, so a delta carries them again, and it
never goes back to `agents`, except on a Rust Host from contract 164 (feature
`turn_audience_returns`): a note that answers the user there gives the rest of the turn back
to the agents, and a later message of the user's makes it `user` again ([Live
items](live-items.md)). An agent's message steered into a turn the user
started is a row of its own trace and is the only row marked. A turn that holds the user's own word is never `agents`, whatever arrives in it. `POST /send` refuses (409) a `trace_id` that already belongs to another message (an admission, a queued send, a turn or a row) unless the request is a retry of that very message: the same `client_msg_id`, sender and origin. Rows from before
contract 108 are `user`. An agent that cannot leave a note (its backend gives its turns no turn token) is never hidden: its coordination turns read `user`, whatever the setting, and a turn marked while it could leave no note stays shown after it moves to a backend that can. Until feature `hidden_coordination` is advertised

**Hidden coordination (feature `hidden_coordination`).** Under `coordination=hide`, or `auto`
on a chat whose effective setting is `hide`, the rows of a turn that is `agents` are left out
before the page limit: a page of N is N rows the user sees, and older pages page past them.
A note is never left out, and neither are the turns of an agent that cannot leave a note.
Nor is a relay of the user's words by the owner's front desk (a message from the verified own
turn of a session in `[agents] front_desk_sessions`): its turn reads `user`, and steered into a
turn that is `agents` it makes that turn `user` from then on, as the user's own message does.
Every answer to a request with `coordination` (the newest page, each older page, each delta)
echoes the policy it was read under: `coordination: {hidden, source, visibility}`, with
`source` one of `global`, `chat`, `request`, and on a Rust Host `helper` (a helper's own chat
with no choice of its own, which shows coordination whatever the Host's choice is). A visible row that follows rows left out carries
`hidden_before: {messages, exchanges, agents: [{agent_id, name}], capped}`. The count runs from
the previous visible row of the chat, not of the page, so a run is counted once, on the same
row, however the pages fall. A tail page or a delta carries `hidden_after` (same shape) for the
rows left out after the newest visible row. A count reads at most 100 messages (or 400 rows of
any kind) of its run, nearest its row (`hidden_after`: nearest the newest visible row), and
says `capped: true` when another message of the run lies beyond them: draw it as "100+
messages between agents". A run of exactly 100 messages is not capped. `messages`, `exchanges`
and `agents` are then what those first rows hold, not the whole run; a page never waits on
counting a long run. `capped` is `false` on a count that holds the whole run. Hidden rows still move the revision: a delta that holds only
hidden rows answers no rows and the new `latest_revision`. To show a hidden run, read the chat
again with `coordination=show` for that visit; its rows come with `audience: agents`.

Client rules: keep a cached transcript with the echo it was read under, and send its
`visibility` as `coordination_read` on deltas; `replace_required` then reloads it when the
setting changed, here or on another device (a change writes nothing to the conversation).
Start the same reload for an open chat when the agent's `coordination_visibility` in the
snapshot or an `agent-roster` event differs from what it was read under. A page read with
`coordination=show` for one visit is never written to the cache.

Live rows follow the same rule (both apps). Under an effective `hide`, a live turn whose
`audience` is `agents` (the `/live` `turn` op) is not drawn; the chat's working line may still
name the agent the turn works with. A live note, decision card or artifact is always drawn, and
a turn whose `audience` is `user` is drawn as before. When a `turn` op changes an open turn's
`audience` to `user` (the user stepped into it), draw it from then on.

**A chat list's preview is the written part.** `last_message` and `last_completed_message` are
the newest row the chat shows, on one line, cut at 80 characters, built from its written part,
the text outside its `<speak>` blocks (see "The spoken part is not the written body" under
`GET /log`); from its spoken words only where nothing is written. The push notification and the
`user-notification` event's `preview` keep the spoken form where there is one.

**What a chat list shows of it (feature `coordination_working_state`).** The snapshot follows
the same rule as `/log` with `coordination=auto`: in a chat whose effective
`coordination_visibility` is `hide`, `last_message`, `last_completed_message`,
`last_message_id` and the chat's place in the list come from the newest row that chat shows
(sought among its newest 200; none: an empty preview), never from a hidden coordination row.
Every agent row carries `working_audience` (`user`, `agents`, or `null` when idle) and
`working_with` (`{agent_id, name}` of the agent whose message started the running turn, or
`null`), so a client that connects mid-turn can say "Working with <Name>". The audience is the
one `/log` gives the turn's rows: a turn of an agent that cannot leave a note reads `user` (and
`working_with` is `null`), as its rows do; every working
`agent-state` carries the turn's `audience`, `sender_agent_id` and `sender_name`, not only the
first one. While such a chat runs a coordination turn, its row's `activity` and
`live_activity`, the `agent-activity` and `agent-state` events of that turn (its `detail` keeps
only `trace_id`, `phase` and the words) and the agents-working push say "Working with <Name>"
and carry no tool, input, label or reasoning title of that turn. A turn waiting for an account
still says so (`account_recovery` is kept). A parent's `status_text` that describes a running
helper follows the helper's setting the same way ("<helper>: Working with <Name>"). The agent's own `status_text` is not veiled: like a
note, it is what the agent chose to tell the user. Under `show` nothing is veiled.

A **note** is an agent's words to the user from its own turn:
`role: assistant`, `kind: "note"`, `origin: "note"`, no `sender_*`,
`audience: user`, carrying the calling turn's `trace_id`. Draw it as the
agent's reply. It is always shown and notifies on its own (`user-notification`
reason `agent-note`); it is not spoken.

Display cells. `display_cells` are backend-neutral activity rows that the
parser has already rendered:

```json
{"id": "…", "kind": "command | patch | exploration | web_search | subagents | …",
 "title": "…", "summary": "…", "status": "running | ok | error | recorded",
 "lines": [{"label": "Task", "text": "…", "kind": "detail | muted | status | output | …"}]}
```

When a turn has cells, `/log` keeps only its edit-shaped `tools` (`Edit`,
`MultiEdit`, `Write`), because the cells already carry the rest. With
`include_tool_details=0` each cell is cut down to `id`, `kind`, `title`,
`summary`, `status`, `ephemeral` and `detail_count`.

Sub-agent cells (`kind: "subagents"`) come from two backends:

- **Codex** (`codex_transcript.py`): one cell per `spawn_agent`,
  `send_input`, `wait_agent`, `resume_agent` and `close_agent` call or
  collab event. The title says what happened ("Spawned agent", "Finished
  waiting"), the summary names the agent (`nickname [role]`), and the lines
  carry the task, thread ids and each agent's status.
- **Claude** (`claude_transcript.py`): one cell per built-in `Agent` (formerly
  `Task`) tool call, in place of a tool card. `id` is the tool_use id and
  `summary` is the call's description. `status` is `running` until the call
  settles: a foreground call settles on its tool result, and a background one
  on the `<task-notification>` Claude writes when the sub-agent stops. Then
  `status` becomes `ok` (completed) or `error` (failed, killed or stopped).
  The title follows the status: "Running agent", "Agent finished",
  "Agent failed" or "Agent stopped". The lines are `Task` (the prompt,
  shortened), `Type`, `Mode` (`Foreground` or `Background`), `Result` or
  `Status`, `Usage` (tool calls and duration, foreground only) and
  `Transcript`. The cell also carries these fields:

  ```json
  {"ephemeral": true, "description": "Map the auth flow",
   "subagent_type": "Explore", "background": true, "agent_id": "a1dac2d0…",
   "transcript_path": "/home/…/.claude/projects/<project>/<parent-id>/subagents/agent-a1dac2d0….jsonl"}
  ```

  `ephemeral: true` means the sub-agent runs inside the parent's Claude
  process and dies with it, for example when Clarp restarts the session
  after a usage limit. Label these so they are not mistaken for detached
  Clarp helpers, which survive restarts. A cell whose parent died stays
  `running`, because no notification ever arrives. `transcript_path` is the
  sub-agent's own transcript, found through the `toolUseId` in its
  `.meta.json` or through its agent id, and is empty when the file does not
  exist. The Host does not import sub-agent transcripts as conversations.
  They appear only as these cells.

#### Conversation and session views

Rust Host feature `chat_view` (issue 702, contract 145). Every `/log` row carries `view`,
`conversation` or `session`, beside `audience`:

- `conversation`, in a turn the user sees (`audience` `user`): the user's own message (a user
  row of origin `user` or `oracle`); an agent's note (`kind` `note`: `POST /agent-notes`,
  `clarp-admin tell-user`); a row the Host writes for the user (origin `system`); a turn's
  final reply; an assistant text row that no known turn wrote (`trace_id` empty) whose `phase`
  is `final`.
- `session`: everything else: assistant text in between (commentary), tool rows, prompts the
  Host or another agent sent (schedules, wakes, delivered answers, another agent's message), and
  every row of a turn with `audience` `agents`.

A helper's chat (an agent whose `role` is `helper`) is the exception (feature
`helper_conversation`, contract 175; an older Host tags these turns `session`): a turn another
agent began is that chat's conversation, whichever agent sent the message (its parent, a peer, or
another agent's message read into a running turn). Its prompt (a user row of origin `agent`) is
`conversation`, and its answers anchor by the rules below exactly as a user's turn's do, with
`session_rows`; its tool rows and commentary stay `session`. The turn's `audience` stays `agents`,
and in a helper's chat `view=conversation` does not leave such turns out as coordination. A turn
the Host began by itself for the agents (a self-prompt, a scheduled wake, a goal's continuation)
is not one another agent began: its answers stay `session` in a helper's chat too. A chat is a
helper's from the first time it is read as one, and stays one when the agent's role changes
afterwards (a relaunch as an agent, a janitor), so a row that entered its Conversation view never
leaves it: in every read, also the whole log, and with the helper's default coordination
visibility (`show`, source `helper`) under a global `hide`. Agent turns from before the agent became a helper join its Conversation view then. A helper's chat that moved to
this Host keeps them too: a prompt it brought along (an imported user row of origin `agent`) is
`conversation` in it, and a chat that is or was a helper's says so in its row of
`GET /agents/snapshot` (`helper_chat: true`, present only then, for a helper's own chat as well; feature `helper_chat`, contract 177), which a move takes along, so it
stays a helper's chat on the new Host whatever the agent's role is.
Every other chat keeps agent turns out of the Conversation view as above, and `view=session` is
unchanged.

The conversation view only grows (feature `conversation_view_grows`, contract 174): a row that
has entered `view=conversation` never leaves it, so a client that reads only that view never has
to remove a row. A turn's **answers** enter it as the turn runs. An assistant text row (words,
no tool name, not a note) whose message called no tools is `session` while what it is can still
change, and enters once it can no longer: when the turn's next row is other words, when a
message is read into the running turn (steering: any message read into it, the user's, another
agent's or a relayed one, but not one the agent's conversation fork read), or when the turn
ends. If work comes next (a tool call, or a plan the tool changes; one it tells again with the
same steps, as Codex closes its plan after its last words, is no work), the words were said along
the way (`phase` `commentary`) and do not enter as an answer. Words whose own message called
tools announced work: they never enter as an answer, and whatever comes next, other words
included, makes them `commentary` in `/log` as the live turn shows them from when their tool
began (issue 836; rows written before keep the phase they have). While the turn runs, words
nothing has decided yet are `commentary` in `/log` too, as the live turn shows them (issue 858):
a reply such as "OK" before a tool call is never `final` in a chat read in the middle of the
turn. When they are decided (the next words, a message read into the turn, or the turn's end
make them an answer) the row is given again with a new revision and `phase` `final`; when work
comes next they stay `commentary`. A plan counts as work from contract
174 on: a Codex turn written before it whose words came before a plan and then more words has
the first words as an answer too. Each message the turn answers keeps
its answer, also one given before a follow-up was read into the turn; two replies with no work
between them are both answers. The first words after a message of the user's own that was read
into the running turn, also where the front desk handed it over, are its answer
whatever comes next, work included (feature
`steer_answered`, contract 296): the row enters as soon as it is written, with `phase` `final`.
Words after another agent's message, and the turn's later words, are decided as above. When the
turn ends (settles; a turn a follow-up replaced has none), what came after its last answer is settled: its newest words enter as the turn's last
anchor, also when work followed them (a turn that ended on words along the way shows those, with
`phase` `final`: the answer of its turn, as the live turn showed it at its end),
else its last note or user prompt; if nothing after the last answer was said, the last answer
counts that work. An anchor carries `session_rows`, how many of the turn's rows since the anchor
before it the conversation view leaves out (with the rows of a message that had no answer of its
own), so a client offers "Show work" there and opens that turn in the session view. A row is
given again, with a new revision, when it enters or its count grows: the row or the end that
decided it brings it, also to a delta (`after_revision`) and to a reader of `view=conversation`
alone, so a row a client holds as `session` arrives again as `conversation`; never the other
way round. The Rust Host derives the anchors and their revisions from its turn records, also for
turns written before contract 174: on a Host that lists `conversation_view_grows` for the first
time, turns already read gain answers whose revisions lie below a client's cursor, so a client
drops what it holds of a conversation view once, and reads it anew.

`GET /log?view=conversation` (and `GET /log?view=casual` with feature `casual_view`, contract 295)
returns only `conversation` rows, filtered before the page limit,
for a snapshot, a delta and an older page alike, and echoes `view` (`casual` tags each returned row
with `view: "casual"`). With `view=session`, or
without `view`, every row comes as before. The two combine with `coordination` and
`include_automated`.

The agent's choice is kept on the Host: every snapshot agent row carries `chat_view`
(`conversation`, `casual` with `casual_view`, or `session`, default `session`). `POST /agent-chat-view {session, chat_view}`
stores it and answers `{ok: true, session, chat_view}`, and broadcasts `agent-roster` with
`kind: chat_view`, `session` and `chat_view`. An agent may set it too, and the Host's log says so;
another value is `400`. A client may still override the view locally.
In conversation view, the brief the Host adds to each of the agent's turns says that its final
reply, its posts and the first words after a message the user sends mid-turn reach the user, and
its other text in between does not. In both conversation and casual view the brief also asks the
agent to keep itself free: to hand what takes more than about five seconds to a helper or a
background job that wakes it, and end the turn, so that the next message finds it idle. In opt-in `casual` view
(`casual_view`), idle turns receive concise colleague-style brevity and empirical-grounding
guidance (primed once per backend session), while messages sent during a busy turn are handled by
the Host's ConversationDirector (immediate read-only answers, steering or cancel-and-restart pivots,
and bounded progress heartbeats). An answer it did not verify is never sent as one: the message goes
to the agent instead, with a short acknowledgement. A message that corrects the running work stops
that work before the new request is given.

What it hands over is the user's own message, word for word. It keeps that message's place in the
queue, through a stop as well, and is handed over in the order the user wrote. All that waits is
read by the agent in one turn, so no turn is about older words than the turn before it. A waiting
request the user takes back is withdrawn from the queue. Another agent's turn, which the user does
not see, is never stopped for them: it makes way, and the user is told only that their message is
next. A message the agent cannot take because its log fails is tried again for a minute; if it is
still not taken, nothing is stopped for it and the user is asked to send it again. When the agent next takes up the user's
words, its prompt opens with what was said in the chat since its last finished turn, by the user
and in its name, with how long ago and what was stopped; this follows the agent out of `casual`.

#### Moving an agent to another backend

Rust Host feature `agent_backend_transit` (issue 720, contract 158). An agent moves to another
tool (`claude`, `codex`, `agy`, `grok`, `opencode`, `agy-acp` with feature
`backend_agy_acp`, and `muse` with feature `agent_backend_transit_muse`, contract 229) and
keeps its conversation.

**What can be chosen.** `GET /agent-model-options?session=S` carries, on each tool's row
(`providers.<backend>`), `available` (bool) and, when false, `unavailable_reason`, one of
`not_installed` (the tool is missing on this Host), `signed_out` (no login file), `usage_limit`
(with `until_ms` when the Host knows the reset), `not_supported` (a tool an agent cannot be moved
to: `deepseek`; before contract 229 also `muse`) or `error` (with `unavailable_detail`). `until_ms` and
`unavailable_detail` are null otherwise. Each model has `default` (bool): the model the tool
runs when none is named (the owner's configured default where it is listed, else the first).
When the tool itself listed which models its login runs (the row's `source.kind` is
`cli_probe`, as Codex does), only those are listed: the bundled catalogue's other models, which
that login may not run, are left out, and `POST /agent-transit` refuses them as
`unknown_model`. A row whose tool was only seen running one model (`cli_cache`, Claude Code)
keeps the catalogue's models beside it.

**Start.** `POST /agent-transit {session, backend, model, effort?, request_id}` answers
`202 {transit_id}`. The same `request_id` for the same agent answers the same `transit_id`
and starts nothing. Asked again after the Host started anew, a change that was done answers a new
`transit_id`, `done` already, with `previous_backend` and `previous_model` empty and `carried` null. `model` is an id the tool's row lists (`""`: the tool's default). `effort`
absent keeps the agent's effort where the target takes it. Refusals, after which nothing has
started: `400 {error: "unknown_backend" | "unknown_model" | "same_backend_and_model"}`,
`400 {error: "backend_unavailable", reason, until_ms?, unavailable_detail?}`,
`400 {error: "invalid effort for backend", valid_efforts}`, `409 {error: "turn_running"}`,
`409 {error: "messages_waiting"}`, `409 {error: "transit_running"}`, `404` for no such agent.

From contract 202 (`agent_backend_transit_queue`), a change to another backend can start during
a turn or with messages waiting. The current turn may finish on the source. If it was parked
for an account and no attempt ever reached the tool, its same message can wait for the target
instead. The Host holds starts from the mailbox until Transit ends. On success it releases the
mailbox to the chosen backend. On a failed carry it releases it to the source. The ordinary
ordering and the user's Stop pause still apply. The two busy refusals remain for a same-backend
model or effort change. A Host restart before cutover abandons the pending switch and leaves
the mailbox with its source.

With `agent_backend_transit_account_wait` (contract 203), a turn already parked for provider
capacity can switch without waiting for the source account. Its recorded work is carried,
and the same turn continues on the target before the mailbox starts. A failed carry leaves
the turn waiting on the source account.

With `agent_backend_transit_checkpoint` (contract 204), a quiet active Claude attempt can be
checkpointed. The Host verifies the complete held spool and the native transcript for
absence of provider work, then requires the source exit receipt before starting an attempt
on the target. An attempt that has emitted output or used a tool waits for its ordinary
handoff boundary.

With `agent_backend_transit_recorded_checkpoint` (contract 205), finalized output and
completed Claude Read, Glob and Grep results can be checkpointed too. The actor must have
committed the whole held spool to the Host journal, with progress matching the native
transcript. Pending results, incomplete output, and other tools defer to the ordinary
handoff boundary.

**Progress.** The event `agent-transit` `{agent_id, session, transit_id, backend, model, phase,
error, previous_backend, previous_model, carried}`; `phase` is `reading`, `translating`,
`registering`, `switching`, then `done` or `failed`; `error` is text on `failed`, else null.
On `done`, `carried` is `{turns, user, assistant, omitted, summary}` (`omitted`: the oldest
things said that did not fit the target's budget and were not carried as they were; `summary`:
who summarized them, `agent` or `model`, else null; `summary` since contract 161), else null.
On contract 202 and later, `reading` can include waiting for the current turn and a separate
summary reading. A change of the model
alone (same backend) goes straight to `switching` and `done`, with `carried` null.
`GET /agent-transit?session=S&transit_id=T` answers the same object at its latest phase; an
unknown id answers 404. The Host keeps these in memory: after a restart it has forgotten the
finished ones. While a change runs, the agent's snapshot row carries `transit` `{transit_id,
phase, backend, model}`, null otherwise; an `agent-roster` with `kind: agent-transit` is sent
when one begins and when it ends.

Pod starts Antigravity ACP with `--disable-telemetry` by default, including kept sessions, read-only forks and model discovery. Bound profiles retain their explicit telemetry choice.

**Same store (Rust Host contract 165, feature `backend_agy_acp`).** A move between `agy` and
`agy-acp`, one program with one store of conversations, keeps the tool's own conversation and
carries nothing (only this pair: `deepseek` and `opencode` move as any two tools do): no
summary turn, no record at the head. `reading` and the carrying phases pass at once, `carried`
on `done` is all zeros, and the row reads "Now on <Backend> · <Model>. The same conversation
goes on." The agent's next turn continues that conversation natively (`session/resume` over
ACP, `--conversation` on `agy`). Should the tool no longer have it, that turn finds out: `agy`
by its store (the conversation's file is gone), `agy-acp` by agy's own answer that it does not
know it, which fails that turn ("Antigravity no longer has this conversation") and marks the
conversation. The next turn then begins a new conversation that opens with the Host's record of
the old one, as any move to a tool without a writer does.

**Result.** On `done` the agent's row carries the new `backend`, `model` and `effort`, and the
tool's session changes inside the Host. An agent set to no model (`""`) shows the model that answered last;
after a move it shows none until the new tool's first answer, not the old tool's. `conversation_id` stays: an app keeps its cached chat.
Persona, voice, goals, jobs and history stay. The Host writes one row into the conversation,
`role` `system`, `origin` `system`, `kind` `agent-transit`, in the conversation view:
"Now on <Backend> · <Model>. The conversation came along." (with ", its oldest N turns as a
summary." when some did not fit and were summarized, ", except its oldest N turns." when they
were left out, "its oldest turn" for one), "Now on <Model>." for a model change, or on failure
"Couldn't move to <Backend>: <reason>. Still on <Old backend> · <Old model>." The reason
is in a person's words ("the conversation couldn't be imported into OpenCode", "a turn
started"); what the tool itself said is in the event's `error` and the Host's log. On failure
nothing else changes.

What is carried: the user's words and the agent's answers of each turn of the current
conversation (since the agent was last started again), in order, from the Host's own record,
with the tools the agent used and what they gave back (feature `agent_backend_transit_tools`,
contract 161; a Host without it carries only the text). Claude, Codex, Grok and Muse Code get
a native session written where the tool keeps its sessions; the agent's next turn resumes it.
Claude gets each call as a `tool_use` block and its result as a `tool_result` block, Codex as a
`function_call` and `function_call_output`, Muse Code as its committed call and result
records, Grok as a quoted block after the answer's text
(`[Tool call: <name>]`, `Input:`, `Result:` with each line quoted, `[End of tool call]`).
Antigravity (the Host never opens its database) and OpenCode (whose free models refuse turns
on a session handed to its import) get none: the agent's next turn there begins a new
conversation that opens with the Host's record of the old one, its calls as the same quoted
blocks (its most recent 60,000 bytes for Antigravity, which takes it on its command line).
A call's input and result are each cut past 8 KB, with
a line that says how many bytes were. The Host's record keeps the first 4,000 characters of a
result; for a call made in Claude the whole result is read from Claude Code's own transcript,
and otherwise a shortened one says that the rest was not carried. Attachments come as what the
user's message holds of them, the absolute path of each file, which the agent can open with
its own file tool; a picture a tool returned is named (with its file where the call names one),
never inlined. Not carried: thinking (it holds for the model that thought it; Claude signs its
own), the old tool's compaction summaries, system and developer prompts, and sub-agent
sessions.

How much is carried (contract 161): about 60% of what the target's model takes in, reckoned at
three characters a token (Claude 200,000 tokens, or 1,000,000 for a `[1m]` model; Codex
272,000; Grok 256,000; Antigravity 1,000,000; OpenCode and Muse Code 128,000; a model's `context_tokens` in
the catalogue wins, and for Codex the `model_context_window` its own `config.toml` sets, in the
active profile or at the top, for the model it runs, or for the tool's default). What does not fit is replaced by one summary at the head of what is
carried, written by the agent itself just before the move: one more turn on its old tool,
filed as nobody's message (`origin` trigger `transit-summary`, hidden like any automated turn),
that only reads (the Host's own tools refuse it helpers, jobs and new agents, and Claude Code
refuses it file edits) and is never carried as a turn. Where the agent cannot (its turn fails,
or takes more than four minutes and is stopped), a cheap model writes it from the Host's
record: Claude's Haiku, else Codex. Failing both, the newest part goes under a note that the
older turns were left out. The head says which it is.

`clarp-admin agent transit --session S --backend B [--model M] [--effort E]` starts a change,
waits until it is done or failed, and prints its last state (exit 1 when it failed).

#### Pair conversations: `GET /agent-conversations`

Agent-to-agent exchanges are also readable as one conversation per pair,
independent of direction, retries or renames. Grouping uses stable agent IDs:
`conversation_id` is `pair:<lower agent_id>:<higher agent_id>`.

```
GET /agent-conversations
→ {"conversations": [{"conversation_id": "pair:…:…", "agent_ids": ["…", "…"],
    "participants": [{"agent_id", "session", "name", "avatar_url", "archived"}],
    "title": "C++ Agent & Hugo", "message_count": 4, "latest_revision": 812,
    "latest_activity": 1788750466681,
    "latest_message": {"message_id", "text", "timestamp", "sender_agent_id",
                       "sender_name", "delivery", "revision"}}]}
GET /log?session=pair:…:…&limit=100[&after_revision=N|&before=<message_id>]
```

With feature `agent_conversations_etag` (Rust Host contract 299) the list carries a weak `ETag`:
send it back in `If-None-Match`, and while nothing changed for the same caller the Host answers
`304 Not Modified` with no body, by the rules of [Unchanged lists](#unchanged-lists-etag-and-304-feature-list_etags-rust-host-contract-181).

The pair `/log` shares the ordinary response shape and revision clock. Each turn
carries `sender_*` = the author. A delivered prompt is `role: user`,
`delivery: "sent"`, with `recipient_agent_id`. The recipient's answer is
`role: assistant`, `delivery: "private"`, with `reply_to_*` naming the agent it
answers; it lived only in that agent's own chat. Private user chats with either
agent are never included, and the projection never moves or relays transcript
rows. Sending into a pair conversation is not supported.

### Find a message in any chat: `GET /search` (feature `message_search`, Rust Host contract 196)

`GET /search?q=<words>[&session=<one agent>][&limit=N][&before=<cursor>]` finds the rows of
every conversation the caller may read that have all of the words in `q`, newest first. A Host
that lists `message_search` in `GET /server-info` has it; an older Host answers 404, and a
client then searches only what it has loaded.

- `q`: the words as typed. Each is matched as the start of a word of the row, without case and
  without accents (`pa` finds "på", `møte` finds "møtet", `oslo` finds "Oslofjorden"); `ø` and
  `æ` are letters of their own. Every word must be in the row. Quotes and the search engine's
  own operators are read as plain words. A `q` with no letter or digit is refused, 400 `q is
  required` or `nothing to search for in q`.
- `session`: only that agent's conversation (its session or its id). An agent the Host does not
  have finds nothing.
- `limit`: hits per page, 20 by default, at most 100.
- `before`: the `next_before` of the page before, an opaque string. A cursor that is not one is refused, 400.
- `positions=1` (feature `search_positions`, Rust Host contract 218): with `session`, the answer
  also says where every matching row of that chat stands (below). Without `session` it is
  refused, 400 `positions needs session`; a value other than `1`/`true`/`0`/`false`, 400.

```json
{
  "q": "oslo",
  "hits": [
    {
      "session": "ada-1234", "agent_id": "…", "name": "Ada",
      "message_id": "…", "role": "user",
      "timestamp": "2026-11-25T10:02:03.000Z", "revision": 52428800,
      "snippet": "…Shall we meet in Oslo on Friday?",
      "parts": [{"text": "…Shall we meet in ", "match": false},
                {"text": "Oslo", "match": true},
                {"text": " on Friday?", "match": false}]
    }
  ],
  "next_before": "1807402480000000",
  "partial": false
}
```

- `message_id` is the row's `id` in `GET /log` of that `session`: open the chat and scroll to
  it (page back with `before` until it is loaded).
- `role` is `user` or `assistant` (an agent's note is `assistant`). The rows searched are what
  a person or an agent said: messages, replies and notes, also those an agent brought from
  another Host. Tool cards and the Host's notices are not searched. A reply still being written
  is found once it has settled, within a few seconds.
- `snippet` is the matching stretch of the row, `…` where it was cut; `parts` is the same text
  in pieces, each matched word its own piece with `match: true`. Draw `parts`: no offsets to
  count.
- `next_before` is `null` on the last page.
- `partial: true`: the Host is still reading older history into its index (after an update
  that brings search, or after its index was thrown away). What it has read is answered; older
  rows of an agent may be missing. Ask again later for the rest.

**One chat's matches, for a search bar in the chat** (feature `search_positions`, Rust Host
contract 218). A search with `session` also answers `total`, the number of rows of that chat
that match (0 for an agent the Host does not have or that moved to another Host). A `session`
the reader may not read is refused as before, 403 `bound_conversation`, with no count. With
`positions=1` it also answers where each one stands:

```json
{
  "q": "oslo", "hits": [ … ], "next_before": "…", "partial": false,
  "total": 7,
  "positions": [
    {"message_id": "…", "revision": 52428800, "timestamp": "2026-11-25T10:02:03.000Z"}
  ],
  "positions_truncated": false
}
```

- `positions` lists every matching row of that chat in chat order, oldest first, at most 2000;
  beyond that the newest 2000 are kept and `positions_truncated` is `true` (`total` still counts
  them all). `message_id` is the row's `id` in `GET /log`; `revision` and `timestamp` are the
  hit's own, as in `hits`.
- Chat order is the order of the rows' `timestamp`s, and of rows of one millisecond their
  `revision`s. `/log` writes rows as they happen, so this is nearly always its order. Where a
  row's `timestamp` is not when it entered the conversation, it is placed by its `timestamp`,
  and a client that needs `/log`'s exact place reads it there. The 2000-row cap uses the
  same timestamp and revision order.
- `hits`, `next_before` and `partial` are the page as without `positions`; `partial: true` also
  means `total` and `positions` may miss older rows.
- On a Host without the feature: page `GET /search?q&session=S&limit=100` through `next_before`
  and sort the returned hits by timestamp, then revision, for the same order.

The index is kept by the Host as rows change, in a file of its own beside its data
(`search.db`); it is never built by reading the logs at a request. A row whose words change
(a revision) is found by its new words only. A removed agent, an agent moved to another Host,
and a conversation that began again are never found again, from the moment they are.

Who finds what is decided at each request, as `GET /log` decides it (feature `bound_privacy`):
the words of an agent bound to a provider of its own are not searched for a reader who may not
read them (another agent, another Host, a tool that cannot say whose turn it is), and a
`session` that names such an agent is refused, 403 `bound_conversation`. A device paired with
limited access searches as it reads `/log`. From Rust Host contract 216 (`agent_token_api`),
the local agents' tools token (`CLARP_TOOL_TOKEN`) can search and read `/log` with the
same privacy checks. `X-Clarp-Turn` identifies the reader. On older Hosts, an agent
searches with `clarp-admin search WORDS... [--session S] [--limit N] [--before CURSOR]`
(`--positions` with `--session` from contract 218).

### 3. Stay in sync: `GET /events` (SSE)

The Rust Host advertises `agent_state` (feature number 156) in
`GET /server-info` for the existing `agent-state` and `agent-activity`
events below. Both event types are part of the base protocol, including on
older Hosts that omit the feature advertisement.

With `stalled_turn`, the agent row, `activity` and `live_activity` in the
snapshot and the entering and clearing `agent-activity` events expose
`stalled_since` and `stalled_action`. From Rust Host contract 157,
`stalled_since` is the positive Unix millisecond timestamp of the tool's
last output, or of its start if it has never printed. A stall is still detected
only after the silence threshold while a user or Oracle message waits.
The fields are null when the tool is unstalled.

A turn that waits for this machine's network (a Rust Host, issue 752: its tool lost its
connection to the provider and the Host finds no network) is shown as a turn that waits for an
account, in other words: `agent-activity` `state` `limited` with `summary` "Waiting for the
network", `agent-state` `detail.account_recovery` `"waiting"` with `detail.message` "Waiting for
the network", and `live_activity` `limited` with that `headline`. Show the words as sent; do not
read `limited` alone as a usage limit. From Rust Host contract 188 (feature `waits_for`,
issue 834) each of the three also says what a `limited` turn waits for, as a word to key on:
`waits_for` `"network"` here, `"quota"` for an account wait (the only usage limit). Key on the
feature: without it, and on any state
that is not `limited`, there is no `waits_for`, and `limited` is treated as before. The network
wait itself has no contract number (see [compatibility](compatibility.md)).

No turn is held for the machine's pressure on a Rust Host from contract 194 (feature
`lanes_live`; the owner's decision of 25 Nov 2026). Rust Hosts of contracts 186 to 193
(`turn_pressure_admission`) held the turns nobody waited on while the machine was under
pressure, and those of 188 to 193 showed such a turn `limited` with "Waiting for the machine
(io 45%)" and `waits_for` `"machine"`. A Host from 194 never sends either.

A turn that waits for an account on a Rust Host from contract 176 (feature `quota_pool`) shows the
reset of the tool's pool, not only of the account that ran out: while another seat of the pool
would take the turn (the Host is moving to it), its words carry no reset ("Waiting for a claude
account with available usage"); where no seat has room, the reset is the moment the first seat
regains room, where that is sooner ("... · resets 18:27"). The same reset is the one a turn that
waited in vain fails with ("Usage limit reached · resets 18:27"). These are the words of
`agent-state` `detail.message` (with `detail.account_recovery: "waiting"`), of `agent-activity`
`summary` (phase `account_recovery`) and of `live_activity.headline` (state `limited`). On a Host
with the owner's selector a failed turn asks it at once, so a wait with no reset is short; on one
with only the automatic switcher lane the wait lasts until the switcher's next check, which can be
minutes after idle runs. Which reset is shown is judged for the tool's default model.

One `text/event-stream` per client. Every event is a JSON object with a
`type` field and, when the server recorded it durably, an SSE `id:` line.

Connection rules:

- Send `Last-Event-ID` (browsers do this automatically). The server replays
  every durable event after that id before going live, paging until caught up,
  so a reconnect loses nothing. Without it the server replays the last few
  minutes. On a stream opened with `compact=1` (feature `compact_resume`, below)
  the replay is compacted and told first, and without `Last-Event-ID` there is
  none; a stream without it is replayed as described here.
- After the replay the server always sends `{"type": "agent-roster"}`. Treat
  it as "call `/agents/snapshot` now".
- The server sends a `heartbeat` event (`event: heartbeat`) every few seconds when nothing else happens. If nothing arrives
  for 25 s, reconnect with exponential backoff (250 ms to 5 s).
- The server closes the stream when a client falls too far behind. Reconnect;
  the replay fills the gap. A stream opened with `compact=1` (feature `compact_resume`) is
  not closed: it is sent the catch-up below on the same stream and goes on. A
  stream without it is closed, as always.

With `live_turn_provenance` (Rust Host 369), a heartbeat carries `origin: "heartbeat"`,
`automated: true` and `automation_kind: "heartbeat"` on every `live` event and its
`turn` (also in `GET /live`), and on its state and activity events. Clients still receive
the turn lifecycle. Its private work is available with `include_automated=1`.
Once the provider confirms it read a user's message, new answers to the user
are shown live and filed as user-facing replies. Earlier items stay private. An ordinary reply that mentions the acknowledgement in a
sentence is still an ordinary reply.

Other turns omitted by the automation filter also carry their `origin`, `automated`
and `automation_kind` on the live `turn`. A user message confirmed read in such
a turn makes subsequent replies visible to that user in the filtered log.

When known, a settled live `turn` of any origin carries `head_revision`, the revision
that closed the turn. A filtered transcript for the same `conv` that has reached that
revision can retire unmatched live replies of that turn. Neither the live sequence
number nor elapsed time establishes this. A transcript update can cover multiple turns.

Event types and payloads:

| `type` | Fields | Client action |
|---|---|---|
| `transcript-updated` | `agent_id`, `session`, `backend_session_id`; `head_revision` and `conversation_id` (feature `roster_fields`: as the agent's snapshot row has them); `rows_from`, and to a `rows=1` connection `rows` and `rows_latest` (feature `events_rows`, below) | The conversation changed. Fetch a delta for that session; with feature `roster_fields`, not when the cache already holds `head_revision` of that `conversation_id`; with `rows`, not when the cache holds `rows_from` or more of that `conversation_id` (merge `rows`). The server rate-limits this per session to about 4/s; it is a wake-up, not the data. |
| `agent-state` | `agent_id`, `session`, `kind`; the state watcher adds `persona`, `ts`, `detail`, `status_text`; a dispatch adds `trace_id`, `client_msg_id`, `queue_started`, `queue_remaining`, and `audience` ("agents" for a turn another agent's message started, else "user"; contract 108) with `sender_agent_id` and `sender_name` for such a turn when the sender is an agent of this Host, so an app can say whom the agent is working with; a janitor cancel adds `origin` | Patch the agent's `latest_state`. `kind` is an agent state (below). `thinking` starts a turn; `done`, `idle`, `stopped`, `interrupted` end one. |
| `agent-activity` | `agent_id`, `session`, `persona`, `kind`, `phase`, `status`, `tool`, `action`, `summary`, `file_path`, `ts`, `state`, `call_id`, `started_at_ms`, `turn_started_ms`, `stop_actor`, `stop_actor_verified`, `stop_reason`, `repair_actor`, `repair_actor_verified`, `repair_reason`, `released_trace` | A tool call or phase change inside a turn. Show it as a transient activity row until the next delta lands. `status` ∈ running, ok, error, recorded. `state` is the status-line state of [live-items.md](live-items.md) §1.3 (`responding` while text streams; a finished tool is `thinking` with `phase: tool_finished`); `call_id` is the provider tool call id, `started_at_ms` the tool's start, `turn_started_ms` the open turn's start. Contract 61: an interrupted state from a Stop that recorded its actor adds `stop_actor`, `stop_actor_verified` and `stop_reason`; a `slot_repair` audit state adds `repair_actor`, `repair_actor_verified`, `repair_reason` and `released_trace`. They are absent otherwise, and absent means unknown. |
| `agent-roster` | `kind` ∈ created, relaunched, forked, deleted, persona-created, persona-updated, persona-deleted, portrait-selected, backend-quota, contact-assigned, agent-renamed, janitor-changed, janitor-attention, stale-work, voice-changed, voice-profile, coordination-changed, agent-moved, chat_view, agent-transit, schedules-changed (absent on the reconnect nudge); optional `session`, `persona`, `voice_id`, `backend`, `name`, `voice_profile` (feature `voice_profile`), `coordination_visibility` (with `coordination-changed`: the new effective value, for that `session` or, without one, the Host's; a Rust Host follows a change of the Host's value with one event for each chat without a choice of its own that does not follow it, a helper's own chat, carrying that chat's value, so apply the events in order), `chat_view` (with `chat_view`: that `session`'s new chat view, feature `chat_view`), `agent_id`, `fields` and `parent` (feature `roster_fields`: the changed fields of the agent's snapshot row, and with `helper-state` its maker's) | Refetch the snapshot; with feature `roster_fields`, patch the rows with `fields` and `parent` instead, and with feature `agent_row` read the one row where the kind allows it (see [the roster's events](#one-agents-change-in-its-roster-event-and-one-agents-row-features-roster_fields-and-agent_row-rust-host-contracts-182-and-183)). `created`, `relaunched`, `forked` for a session you have cached means that session's conversation is new: discard the cache. |
| `agent-focus` | `session`, `agent_id` | Server-wide focus moved (someone called `/select`, or hands-free routing picked an agent). Update `focused` flags. A client may follow focus or ignore it; the PWA follows, the native app follows only in hands-free mode. |
| `agent-transit` | `agent_id`, `session`, `transit_id`, `backend`, `model`, `phase` ∈ reading, translating, registering, switching, done, failed, `error` (text on failed, else null), `previous_backend`, `previous_model`, `carried` (on done; its `summary` since contract 161) | Rust feature `agent_backend_transit` (contract 158): how a move of the agent to another backend goes. Show progress, then the result; see [Moving an agent to another backend](#moving-an-agent-to-another-backend). |
| `queue-updated` | `agent_id`, `session`, `queue_depth`, `queue_paused`, `queue_started`, `queue_revision`, optional `client_msg_id`, `queue_change`, `text`, `origin`, `sender`, `read_together` | The agent's pending-turn queue changed (a send while busy was queued, started, or the queue was paused by `/stop`). `queue_change` (Host contract 115, feature `waited_send_order`): `edited` (with the item's new `text`) or `deleted`, for the item `client_msg_id`. An event that names an item (edited, deleted, a retired goal wake) also carries its `origin` and `sender` as `GET /turn-queue` does (R182). `read_together` (Rust Host contract 169, feature `queued_read_together`), on the event a message joined the queue with: as on its `GET /turn-queue` item. |
| `delivery-updated` | `agent_id`, `session`, `message_id` | F4 (feature `send_delivery_state`, Host contract 78): a user send's delivery state may have changed. An invalidation hint only, carrying NO state: clients re-read `GET /log` (`delivery_since`) and merge from there, and never merge the hint itself into history or cursors. Replay emits only these three fields (plus `type`, `event_id`, `ts`): any older stored `delivery` field is dropped, and a stored event whose identity is missing or invalid is left out of replay entirely (stored history is not rewritten; replay continues past it). |
| `user-notification` | `notification_id`, `agent_id`, `session`, `persona`, `done_ts`, `source_message_id`, `cause_message_id`, `origin`, `push`, `badge`, `unread`, `muted`, `preview`, `reason` | The server decided this completed turn deserves the user's attention. Honor the badge and unread flags. Apply ordered `chat-unread` events and durable chat cursors when available. Never infer unread from state changes. An agent's note (`POST /agent-notes`) notifies with `reason` `agent-note` (`agent-note-muted` when muted), `origin: note`, `source_message_id` the note's row, empty `cause_message_id` (contract 108). |
| `audio` | `clip_id`, `url`, `name`, `session`, `agent_id`, `persona`, `trace_id`, `streamable`, `delivery`, `stream_url`, `playlist_url`, `complete_url`, `audio_format`, `preview`; a cross-agent clip adds `herald`; a cached phrase adds `voice_id`, `phrase_key`, `cached_phrase`; a replayed clip adds `voice_id`, `replay`; a message replay adds `ts`; a clip of a listen-first opening turn adds `call_id` and `opening` (ring id, token, epoch, kind and admission id; see agent-rings.md); a tap of proactive thinking said in a call adds `call_id` (feature `afterthoughts_in_calls`) and has no `trace_id` | A voice clip is ready. See §6. |
| `tts-error` | `session`, `agent_id`, `persona`, `message`, `error`, and with the speech_outcome feature `reason`, `provider`, `trace_id` | A reply was not spoken; tell the user instead of playing silence. With speech_outcome: once per turn and reason, `trace_id` names the turn whose reply it is (write the line under that reply), `reason` is an open set (below). |
| `server-version` | `version` | Server restarted on a new version; reload the client when it differs from the last one seen. |
| `remote-action` | `action` ∈ record, record-toggle, stop-agent, controller-event; `ts`; a controller event adds `controller_event_id`, `button`, `controller_event`, `duration_ms`, `age_ms`, `queued` and optionally `controller_id` | A live shortcut/controller asked the client to act. These input events are never replayed after reconnect. |
| `provider-limit` | `schema_version`, `provider_limit_event_id`, `episode_id`, `provider_instance_id`, `provider_id`, `window_id`, `kind`, `threshold_id`, `used_percentage`, `resets_at`, `observed_at`, `freshness`, `source`, `dedupe_key` | A provider usage window crossed a threshold, hit its limit, or recovered. `schema_version` precedes `type` on the wire. Extension surface; ignore if not implemented. From Rust Host contract 176 (feature `quota_pool`) a `hard_limit` is not sent while another seat of the tool's pool would take the turn (the Host moves to it), and when sent it carries `failover` (`none` or `unknown`) and `pool_regains_at` (ISO, UTC to the second: when the first seat of the pool regains room, where none has; else null). `resets_at` stays the window's own. A `hard_limit` not sent for that reason is held and sent, with those fields, if the pool then has no seat for the turn while the limit lasts and the tool is still on the seat it is of; a switch away from that seat lets it go. A `warning` follows the rule of the agents' `near` rows (no new number): it is sent, with `failover: "none"`, only where no other seat of the pool would take the turn from an account near its limit; while one would, or where that cannot be known (a seats reading that is old, failed or missing, `--accounts follow`), it is held, and sent once it is known that none would while the tool is still on that seat and the window has not reset; a switch away from that seat lets it go, and it is never sent on not knowing. `recovered` and `unknown` are sent as before. |
| `artifact-updated` | `session`, `agent_id`, `artifact_id` | An artifact was published or resolved; refetch `/artifacts/<id>`. Extension surface. |
| `artifact-playback-progress` | `session`, `agent_id`, `artifact_id`, `playback_progress` | The user's place in an audio artifact changed (feature `audio_playback_progress`, Host contract 300). `playback_progress` is the whole new object: put it on the row you hold, do not refetch. Sent without an `id:` and never replayed; after a reconnect read the artifact again. See [below](#where-the-user-is-in-an-audio-artifact-playback-progress). |
| `media-changed` | `session`, `agent_id`, `asset_id`, `change` ∈ created, deleted, favorite; `favorite` (only with change favorite); `at` (ms) | A chat's gallery changed (feature `media_manage`): re-read or patch `GET /media`; on `deleted` drop cached bytes of the image. Extension surface. |
| `attention-updated` | `attention_count` | The number of items awaiting the user changed. Extension surface. |
| `background-job-updated` | `change_revision`, `observed_at`, `job_id`, `session`, `agent_id`, `status`, `job` | A durable background job changed; `job` is the full row. Extension surface. |
| `location-request` | `session` | An agent asked for the user's location; show the one-tap share prompt for that session. Extension surface. |
| `oracle-handoff` | `handoff_id`, `parent_handoff_id`, `host_id`, `principal`, `generation`, `revision`, `direction`, `mode`, `state`, `reason`, `oracle_call`, `agent`, `oracle`, `issued_at`, `server_now`, `ttl_ms`, `expires_at` | An Oracle call is being put through to an agent's hands-free session or back to Oracle. Apply the fence and phase rules in [oracle-handoff.md](oracle-handoff.md); act only for your own `principal`. Extension surface. |
| `group-call` | `call_id`, `host_id`, `principal`, `state`, `reason`, `revision`, `started_at`, `ended_at`, `floor`, `participants`, `change`, `server_now` | A group call changed (started, a participant added, removed, held, resumed or given the floor, or the call ended). Apply only for your own `principal` and a `revision` newer than the one held; `GET /calls` is the snapshot. See [group-calls.md](group-calls.md). Extension surface. |
| `agent-ring` | `ring_id`, `session`, `agent_id`, `persona`, `reason`, `opening_line`, `opening_audio_url`, `state`, `created_at`, `expires_at`, `ended_at`, `answered_by`, `call_id`, `server_now`, `conversation_mode` (agent-live rings only, and only to a Live-capable client: an iPhone's VoIP registration or an Android phone's push row declares `agent_live_v1`); a listen_first ring also `opening_mode` and `opening` (state and epoch) | An agent is calling the user (`state: ringing`), or the call was `answered`, `declined`, `missed` or `cancelled`. Show an incoming call while ringing; answer with `POST /calls/ring/answer`. `GET /calls/ring` is the snapshot. A listen_first ring lets the user speak first (feature `agent_ring_listen_first`). See [agent-rings.md](agent-rings.md). Extension surface. |
| `call_thinking.changed` | `session_id`, `call_id`, `session`, `agent_id`, `mode`, `status` ∈ idle, thinking, looking_up, ended; `looking_up` (the names of the tools at work), `revision`, `checks` and `receipts` (how many), `reason` (only with ended) | A model that thinks along in a call began, found or finished something (feature `call_live_thinking`, Rust Host contract 339). It never carries what was said or found: its owner's app reads the [timeline](#a-model-that-thinks-along-in-a-call-call-thinking-feature-call_live_thinking-rust-host-contract-339). Ephemeral. |
| `call_thinking.settings` | `mode`, `agents` | The owner changed whether a model thinks along in calls, as `GET /call-thinking/settings` answers it (feature `call_live_thinking`). |
| `send-settings-updated` | `while_busy` | The owner changed what Send does while the agent works (feature `send_while_busy`, Rust Host contract 208): `steer`, `after_turn` or `take_over`. Send it with the user's sends from now on. |
| `lane-settings-updated` | `codex_chat_lane`, `claude_chat_lane`, `muse_chat_lane`, `opencode_chat_lane`, `agy_acp_chat_lane`, `most`, `memory_mb`, `idle_minutes`; contracts 186 to 193 also carried `pressure_cpu_percent`, `pressure_io_percent`, `pressure_memory_percent` | The owner changed the settings of lanes on this Host (feature `lane_settings`, Rust Host contract 178). Read `GET /lane-settings` again, for what the lanes hold as well. See [the owner's settings of lanes](#the-owners-settings-of-lanes-lane-settings-feature-lane_settings-rust-host-contract-178). |
| `controller-actions-updated` | `revision` | The controller custom actions or their gesture mappings changed. Refetch `GET /controller-actions` when `revision` is newer than the one held. Ephemeral. See [controller-actions.md](controller-actions.md). |
| `calendar-request` | `request_id`, `session`, `title`, `start`, `end`, `time_zone`, `location`, `notes`, `url`, `all_day`, `calendar` | An agent asked the app to write an Apple Calendar event. Extension surface. |
| `goal-updated` | `agent_id`, `session`, `goal` | The agent's standing objective changed; `goal` is the new goal or null. Extension surface. |
| `heartbeat` | `ts` | Sent as `event: heartbeat` (no `id:`) after about 10 s without other events. The stream is alive; nothing to do. EventSource clients listen with `addEventListener("heartbeat", …)`; others ignore it as an unknown type. |
| `live` | `agent_id`, `session`, `conv`, `epoch`, `lseq`, `server_now_ms`, `ops` | Only with `GET /events?live=…` and feature `live_items`: item ops for the open turn. Never replayed, no `id:`; recover a gap with `GET /live?session=`. See [live-items.md](live-items.md). |
| `orchestrator-decision` | `decision_id`, `trace_id`, `action`, `kind`, `target_session`, `confidence`, `reason` | Hands-free routing picked (or declined to pick) an agent for an utterance. Informational. |

`controller-event` is the simulation/relay form of a physical controller
input. `POST /remote-action` with `action=controller-event` also carries
`controller_event_id`, `button` (`primary` or `secondary`),
`controller_event`, `duration_ms`, `age_ms`, `queued`, and optionally
`controller_id`. Controller events are live input, never durable state: the
Host deliberately excludes every `remote-action` from SSE reconnect replay.
Clients must additionally reject `queued=true` or `age_ms>0` to prevent an old
press from acting after a Bluetooth reconnect.

Valid `controller_event` values are `down`, `up`, `single-click`,
`double-click`, `hold`, four `swipe-*` directions, and the reserved
`rotate-clockwise` / `rotate-counterclockwise` pair. Phone-direct Flic Duo
integration supports the button and swipe events. Flic officially requires a
Hub for Hold & Twist, so rotation remains a separately negotiated experimental
input rather than a production-critical command.

#### Who archived an agent (feature `archive_by_anyone`, Rust Host contract 200)

Any agent may put any agent away or take it back: `clarp-admin agent archive --session S
[--restore]`, run from the agent's own verified turn (or a job its turn started), on
`/tools/run`. Before this contract an agent could do it only for itself and its own helpers.
Without a verified turn it is refused (exit 4, "verified turn identity required"), as before;
an unknown session is refused with exit 1, "no such agent". The owner still uses
`POST /agent-archive` with his token.

An agent that is away says who put it there, as `archived_by`:

- `{"kind": "agent", "session": "...", "agent_id": "..."}`: an agent, from its own turn.
- `{"kind": "owner"}`: the owner's `POST /agent-archive`, from a paired device, or from an app
  of his on the Host's machine (the Host's token with `X-Clarp-Client`, or the web app's cookie).
- `{"kind": "host-token"}`: a `POST /agent-archive` with the Host's token from no app (a
  script, or `clarp-admin` with that token).
- `{"kind": "host"}`: the Host itself (a helper's grace period ended, a janitor's rule).

It is on the agent's row in `GET /agents/snapshot` and `GET /agents/archived`, in
`GET /agent-helper-state`, and on the answers to `POST /agent-archive` and
`clarp-admin agent archive`. It is `null` while the agent is not away, and on an agent put
away before this contract. The `agent-roster` event of kind `archive-changed` carries
`archived` (whether the agent is away now) and, while it is, `archived_by`; it is sent too when
an agent that is away is put away again by someone else. Read a `kind` you do not know as
"someone". An agent that moves
to another Host keeps it. The Host writes one line to its log for each archive and restore:
`clarp-host: agent archived|restored: <session> (<agent_id>) by <session> (<agent_id>)|owner|host-token|host at <ISO time>`.
An older Host sends no `archived_by`: show nothing about who.

An agent that its owner puts away (`archived_by.kind` is `owner`) asks them nothing any more (from
contract 383 on). Each decision of it that is open then is withdrawn (`cancelled`,
`resolved_choice` `withdrawn`), one that was put off for later too, and a quiet line in its chat says
what that was, with `said.key` `agent.asked_no_more`. Where another agent, a script or the Host puts
it away, as the Host does with a helper some time after that is done, its decisions stay open, and
the owner's answer reaches it where it is. So do those of an agent that was away before its Host
first ran this contract, whoever put it there. Its requests to come into a chat of its owner's are
withdrawn whoever puts it away, each with a line of its own (`org.request_gone`). The agent is told
nothing of either, and taking it back brings none of them back. What it asks while it is away stands:
its owner wrote to it there.

The open decisions of an agent that is away are in `GET /attention` after each start of the Host,
and the agent is not opened for that: an answer opens it. One that was asked while an older Host ran
is there only once something has opened the agent since the start, such as its chat being read, and
on an older Host that holds for all of them.

In the rooms and chats of an organization an agent that is away keeps its seats, and answers nobody.
The seats go on with what is said there: a `/stop` holds also once it is taken back, and what it was
asked meanwhile is not answered then. What came meanwhile of what it follows there is looked at as
soon as it is taken back.

#### Durable chat reads (feature `chat_read_cursor`, Rust Host contract 250)

The [notification policy](notification-policy.md#durable-chat-reads) defines
`chat_cursor` on agent rows, unread events, reads, focus changes and phone
notifications. The Host records reads before publishing them. A client can
recover missed changes from `GET /agents/snapshot` or `GET /agents/{session}`.
For a read at the bottom of a visible chat, use the latest counter the app
actually saw and the immutable agent ID in `POST /chat-read`. When the Host
identifies the row and its `chat_cursor_message_revision`, check the revision
of that exact displayed row. A notification button may send `if_agent_id`
with the session to mark the whole chat read only for its original owner.
The original session-only request still marks the whole chat read.

#### Notification action targets (feature `notification_action_target`, Rust Host contract 250)

A client acting on a notification may include its immutable `if_agent_id`
alongside `session` in `POST /send`, `POST /agent-mute` or `POST /turn-retry`.
A reply with this guard targets an explicit chat and cannot request voice
routing or open a call. If a new agent has taken the session, the Host
refuses the action with HTTP 409 `notification_target_changed`. A missing
agent or one removed during the operation can return HTTP 404. Never resend
without the guard. An older Host continues to use the original request body.

#### Host-side chat snooze (feature `chat_snooze`, Rust Host contract 234)

A chat's snooze deadline lives on the Host so every app shares the same snoozed state:

- `POST /agent-snooze` with `{"session": "<session or agent_id>", "snoozed_until": <epoch_ms | null>}`
  (owner or full device; limited devices receive 403) sets or clears the chat's snooze deadline
  and answers `{"ok": true, "session", "agent_id", "snoozed_until"}`. A timestamp at or before
  now clears the snooze immediately; a non-integer or non-positive number is refused with 400.
- Snapshot and single-agent rows (`GET /agents/snapshot`, `GET /agents/{session}`,
  `GET /agents/archived`) carry `"snoozed_until": <epoch_ms>` while the deadline is in the
  future, and omit it once cleared or expired.
- Setting, clearing, expiry, or a new message from the agent broadcasts an SSE `agent-roster`
  event:
  `{"type": "agent-roster", "kind": "snooze-changed", "session", "agent_id", "snoozed_until", "fields": {"snoozed_until": <epoch_ms | null>}}`.
- The Host clears `snoozed_until` automatically when `now >= snoozed_until` or when a new
  message from the agent arrives for the user.

#### A gzipped stream (feature `events_gzip`, Rust Host contract 198)

`GET /events?gzip=1` from a client that sends `Accept-Encoding: gzip` is answered with
`Content-Encoding: gzip`: the whole stream is one gzip stream, flushed (a sync flush) after every
event and heartbeat, so each event can be decoded the moment its bytes arrive and nothing waits for
the next one. The events, their order, their `id:` lines and the replay are those of the plain
stream; only the bytes on the wire differ. What the events repeat (their keys, the agents' names
and ids, a reply's words in its `upsert` and again in its `done`) is sent once and referred back to
within the 32 KB window. Measured with the apps' way of listening (`server-rs/tools/build
wire-read`, issue 879), the stream of one short answer went from 19.2 KB to 3.6 KB (the same 49
events).

Without `gzip=1` the stream is never packed, whatever `Accept-Encoding` says: an older app's HTTP
stack asks for gzip by itself and is sent the plain stream it has always read. Send `gzip=1` only
where the stack decodes gzip as the body arrives: URLSession (`bytes(for:)`), OkHttp with its own
`Accept-Encoding` (not set by hand) and reqwest with its `gzip` feature all do, through the relay
and directly, with no event later than on a plain connection beside it (issue 879). A client that
sets `Accept-Encoding` by hand decodes the stream itself.

Through the connection relay the stream is gzipped only where the relay says it hands a packed
answer to the phone untouched (`passthrough_encoding` on each request it passes; the relay in
`relay/` says so from contract 198): it then passes each part on as the Host flushes it. Through a
relay that does not say so, the Host is asked for no encoding and the stream comes plain. A Host
without the feature ignores `gzip=1` too. So read `Content-Encoding` rather than assuming.

What it costs the Host: each gzipped connection keeps its own compressor, about 264 KB of memory
for as long as it is open (the window and the compressor's tables), and the CPU to pack each
event. Ten phones with the stream open hold about 2 MB.

No event carries a credential (a device or administrator token, a key, a pairing code or secret,
a signed address): checked for issue 879 across every event the Host publishes. The listen-first
opening's token is in the answer to `POST /calls/ring/answer` and in requests, never in an event,
and the signed addresses of agents' pictures go only into push payloads. So no secret shares a
compression window with words an agent read, which would let a watcher of the encrypted lengths
guess it. An event that ever carries one must stay out of the gzipped stream (or the field out of
the event), and its review must say so.

#### Rows carried in `transcript-updated` (feature `events_rows`, Rust Host contract 199)

A client that reads `/log` after each `transcript-updated` can have the event carry the rows
instead. The Host's `transcript-updated` events of one conversation follow one another: each
carries `rows_from`, the `head_revision` the one before it of the same conversation told (absent on
the first after the Host starts, and on the first of a new conversation). `GET /events?rows=1` then
adds, to that connection's events:

- `rows`: what `GET /log?session=&after_revision=<rows_from>&include_automated=1&include_tool_details=0`
  answers in `turns` as the event is sent (the same rows, fields and delivery state as `/log`);
- `rows_latest`: that answer's `latest_revision`.

It adds them only when the answer holds all of them (no `has_more`, at most 20 rows, no
`replace_required`, the event's `conversation_id`), they are at most 16 KB as JSON, and the store
answers within about 200 ms; otherwise the event goes as before, with `rows_from` alone. The rows
are read once for every connection that asks, and only for live events, not for the replay after a
reconnect.

A client that holds the event's `conversation_id` at revision `rows_from` or higher merges `rows`
by `id` and `revision` (the rules of `/log`) and then holds `rows_latest`; it reads nothing. One
that holds less than `rows_from` (it missed an event, or holds another conversation), one that was
sent no `rows`, and one that reads `/log` with other options (`view`, `coordination`,
`include_automated=0`, `include_tool_details` other than `0`) reads `/log` as before. A reader
that may not read the agent (bound privacy) is sent its `transcript-updated` without `rows` and
`rows_latest`, and `/log` refuses it (403 `bound_conversation`), as before.
The rows are read with `include_automated=1` and no `coordination`, which is not how the apps
read `/log` (they hide coordination and automated rows): with feature `events_rows_options` below,
the rows are read with the reader's own options.

A connection without `rows=1` gets `rows_from` on `transcript-updated` and nothing more. A Host
without the feature ignores `rows=1`: send it only where `GET /server-info` lists `events_rows`.

#### The carried rows read with the reader's options (feature `events_rows_options`, Rust Host contract 207)

`GET /events?rows=1&rows_automated=0|1&rows_coordination=auto` reads the carried rows as the
client reads `/log`: `rows` are what
`GET /log?session=&after_revision=<rows_from>&include_automated=<rows_automated>&include_tool_details=0`
answers, with `&coordination=auto` when `rows_coordination=auto` is asked. Both are optional;
without them the rows are as above (`include_automated=1`, no coordination). With
`rows_coordination=auto` the event also carries what that read says of coordination, under
`/log`'s names: `rows_coordination` (`hidden`, `source`, `visibility`, as `/log`'s
`coordination`) and `hidden_after` where it has one.

Every condition above stays (20 rows, 16 KB, about 200 ms, the same conversation, bound privacy).
And no rows are carried where `/log` would answer `replace_required`: on a connection with
`rows_coordination=auto`, when the chat's `visibility` differs from the one its last carried rows
of that chat were read under, the event goes without rows, and the client reads `/log` with its
`coordination_read` and is told to read the chat anew. A client that merges carried rows checks,
as on `/log`, that `rows_coordination.visibility` is the one its cache was read under; where it is
not, it reads `/log`. The rows are read once per event for each set of options connections ask
for (at most four), not once per connection.

Measured with the apps' real options (`rows_automated=0&rows_coordination=auto`, and `/log` read
the same way), the medians over six short answers per mode were 27.5 KB without stream gzip,
11.8 KB with gzip, and 4.4 KB with gzip and carried rows (`server-rs/tools/build wire-read`,
issue 928). The gzipped modes had 9 and 0
`/log` reads per answer, respectively. Event-stream bytes rose from 3.6 KB to 4.1 KB with
carried rows. Events arrived a median of 0.2 ms and p95 of 2.5 ms later than on the adjacent
plain stream.

#### A compacted catch-up, and no cut (feature `compact_resume`, Rust Host contract 201)

With many agents working, a phone that fell a few seconds behind was cut off, and its reconnect
was replayed every event the Host had kept since its last one: measured on 26 Nov 2026, 7 to 13
MB every one to four minutes with 105 agents, which made it fall behind again. A client that asks
with `GET /events?compact=1` (only where `GET /server-info` lists the feature) is caught up
instead:

- **A resume that missed events** (`Last-Event-ID`, and the Host gave out events after it, or no
  longer knows what came after it) is sent first
  `{"type": "agent-roster", "resync": true, "truncated": <bool>, "skipped": <n>}`, without an SSE
  `id:`, then what it missed, compacted (below), each event with its own `id:` in order, then the
  plain `{"type": "agent-roster"}`, then the live events. `truncated: true` when the Host no longer holds
  everything after that id (it is older than the oldest event kept, or from before the Host last
  started): read the snapshot and the open chats again. `skipped` counts the missed events that
  are not sent.
- **A connection that falls too far behind** is not closed: it is sent the same marker, then the
  compacted events it missed from the kept ones, then the plain `agent-roster`, then goes on live. `truncated: true` when the
  kept events no longer reach back to the last one it was sent. Its `live` item ops are not
  caught up: the next `live` event's `lseq` shows the gap, and `GET /live` fills it as always.
- **A catch-up starts with the marker and ends with the plain nudge, as every replay does**: the
  rule that a replay ends with the plain `agent-roster` holds for every stream; the marker only adds
  where it starts. After a catch-up that was not `truncated` the client already holds what changed,
  so it need not read the snapshot again on that nudge.
- **Compacted**: of the missed events, only the newest `transcript-updated` of each chat
  (also across a new conversation of it: its `conversation_id` and `head_revision` are the newest) and the newest
  `agent-activity` of each agent are sent; every other event (states, notifications, clips,
  decisions, queue, roster) is sent as before, in order.
- **A connection without `Last-Event-ID`** is sent no replay, only the plain `agent-roster`: it
  reads the snapshot anyway. A resume that missed nothing gets the plain `agent-roster` as before.

A stream opened without `compact=1` is exactly as before: every kept event after its
`Last-Event-ID` (or of the last few minutes, without one) is replayed, then the plain
`agent-roster`, which older apps take as the end of the replay, and it is closed when it falls too
far behind. The marker is never sent to it: an app that takes the first id-less `agent-roster` as
the end of the replay would end it at the marker. A Host without the feature ignores `compact=1`
and behaves the same way.
#### Change what an open stream follows (feature `events_live_change`, Rust Host contract 209)

`live=` is fixed when a stream opens. A client that opens a chat it does not follow yet need not
close the stream and open another (a reconnect, a replay, and through the relay a new tunnel):

1. Open the stream with `live_change=1` (beside `live=`, or without it). Its first event, before
   the replay, is `{"type": "stream", "stream_id": "<32 hex signs>"}`: a random id that belongs to
   the token the stream was opened with. It has no SSE `id:` and is never replayed. With
   `compact=1`, it precedes the catch-up marker.
2. `POST /events/{stream_id}/live` with `{"live": ["rachel", "mike"]}`, with that same token, sets
   what the stream follows, named as `live=` names it (sessions or agent ids, `"*"` for every one,
   `[]` for the status lines alone; blanks and repeats are dropped). It answers
   `{"ok": true, "stream_id", "live": [...]}`. Any other token, and a stream that has ended, get
   404 `stream not found`; a `live` that is not a list of texts gets 400.
3. The stream then sends `{"type": "live-changed", "live": [...]}` (no `id:`, never replayed) at
   the point the change takes effect: every `live` event before it follows the old set, every one
   after it the new set. Changes made faster than the stream takes them collapse: it takes the
   newest, with one `live-changed`.

A newly followed chat starts as it does when a stream opens ([live-items.md](live-items.md) §3,
rule 2): fetch `GET /live?session=` for it and apply its events with `lseq` above the snapshot's,
keeping those that arrive meanwhile. A chat no longer followed gets its status and turn ops only,
as every chat a stream does not follow; stop tracking its `lseq`. A reconnect (with
`Last-Event-ID`) opens a new stream with a new id and the `live=` of its address: send the change
again if it was made after the stream was opened. A stream opened without `live_change=1` has no
id and cannot be changed. A Host without the feature ignores `live_change=1`, sends no `stream`
event and answers the `POST` with 404 too: send it only where `GET /server-info` lists
`events_live_change`.

#### Chat previews on the event stream (feature `events_chat_previews`, Rust Host contract 212)

An app that lists many chats and shows one or two of them need not be sent every change of
every chat. Use it where `GET /server-info` lists both `events_chat_previews` and
`events_live_change`:

1. Open `GET /events?live_change=1&chat_previews=1&live=<follows>&visible=<chats on screen>`.
   `visible` names the conversation panes actually shown, by session or agent id (as `live`
   does, `*` for every one); it is empty on a chat-list-only screen. A chat is **shown whole**
   when it is both followed and on screen. Every other chat is **previewed**; an empty or absent
   `visible` previews every chat. `chat_previews=1` takes effect only with a `live` parameter at
   the opening: `live=` (empty) is a stream for the list alone. A stream opened without `live` is
   an ordinary stream (`events_live_change` as it is) for as long as it lasts, also after a change
   gives it chats to follow.
2. When the screen changes, `POST /events/{stream_id}/live` `{"live": [...], "visible": [...]}`
   with the opener's token. Send both complete sets. The answer is
   `{"ok": true, "stream_id", "live": [...], "visible": [...]}`, the sets as accepted. Another
   token, or a stream that ended, gets 404 first, whatever the body's `visible`. On the caller's
   stream with previews, a body without `visible` keeps the chats on screen the stream had,
   `"visible": []` clears them, and a `visible` that is not a list of texts, `null` included, gets
   400 and changes nothing. A stream without previews ignores `visible` entirely, malformed or
   `null` too: its answer and its `live-changed` carry `live` alone, as without the feature. The
   stream then sends `{"type": "live-changed", "live": [...], "visible": [...]}` where both take
   effect together. Changes faster than the stream takes them collapse:
   take the newest `live-changed`.
3. A chat shown whole is sent everything, as on a stream without previews. When a chat becomes
   shown whole (at its `live-changed`), read its `GET /live?session=` and its `/log` delta from
   the revision its own timeline holds, and buffer the `live` events that arrive meanwhile by
   `lseq`, as [live-items.md](live-items.md) §3 says of a newly followed chat.
4. Of a previewed chat the stream sends no `transcript-updated`, no `agent-activity`, no
   `agent-state` other than a dispatch's (the one that names `client_msg_id`: a send's receipt),
   and of its `live` events only those with `turn` ops, carrying those alone. In their place, at most
   once every 5 seconds per chat (the first about 250 ms after a quiet chat changes), it sends

   ```json
   {"type": "agent-roster", "kind": "preview", "agent_id": "...", "session": "...",
    "fields": {"busy": true, "latest_state": "tool", "latest_state_ts": 1795670000000,
               "status_text": null, "last_activity": 1795670000000,
               "conversation_id": "...", "head_revision": 41, "last_message_id": "...",
               "last_message": "..."}}
   ```

   `fields` are those of the chat's row in `GET /agents/snapshot` at the moment it is sent, with
   the same bounded text and hidden-coordination rule. `conversation_id`, `head_revision`,
   `last_message_id` and `last_message` are left out when none of them moved since the chat's
   last preview on this stream; a preview that would say nothing new is not sent. Patch the row;
   read no `/log`. Its `head_revision` is the list's: it does not move the stored timeline's
   cursor. Its title, persona and unread state are not in it: keep them from the roster's other
   events and from `user-notification`.
5. Everything else is sent for every chat as before: the roster's events (with `availability`),
   `user-notification`, decisions and artifacts, `queue-updated`, `delivery-updated`, clips and
   every other event.
6. A preview has no SSE `id:` and is never replayed. The replay on opening and a catch-up after
   a gap (`compact=1`) leave out what previews stand for (counted in the marker's `skipped`) and
   end with the plain `agent-roster`: read the snapshot then. A send's receipt (the dispatch's
   `agent-state` with `client_msg_id`) is replayed as every other event is. Read the history of a pane on
   screen as usual.

Previews change only what the stream sends. Which chats count as open on the owner's device for
their agents' lanes is decided by `live` alone, as on a stream without previews.

A reader that may not read an agent (bound privacy) is sent its preview blanked, as its row in
the snapshot is. A stream without `chat_previews=1` is unchanged. A Host without the feature
ignores `chat_previews=1` and `visible`, and answers the POST without `visible`.

Agent states (`kind` / `latest_state`): `thinking`, `tool`, `compacting` are
**busy**; `idle`, `done`, `stopped`, `interrupted`, `waiting`, `background`,
`spawned` are not. `waiting` means the agent needs the user (a permission
prompt); `interrupted` means a turn died and was not recovered; `background`
means an out-of-band job is running and the agent is otherwise idle.

### 4. Send a message: `POST /send`

```json
{
  "session": "rachel",
  "text": "…",
  "client_msg_id": "<uuid the client mints>",
  "trace_id": "<optional; from a preceding /transcribe>",
  "synthesize_audio": true,
  "hands_free": false,
  "queue_if_busy": false,
  "transcription_id": "<optional; the X-Transcription-ID the client sent to /transcribe>",
  "client": "<optional; the app's short name, e.g. desktop>"
}
```

Rules:

- **`client_msg_id` is the idempotency key.** Mint one per message, reuse it
  on retry, and paint the optimistic bubble with id `u-<client_msg_id>`. The
  server files the durable user row under that id and ignores a repeated
  request with the same id. Omit it only if you accept the server minting one
  from `trace_id`, in which case you cannot confirm delivery. The id is one per
  Host, not per agent: a send under an id another agent already holds is
  refused with 409 and the text body `client_msg_id is held by another
  agent`, with nothing written (Host contract 129). Mint a new id once and
  send again.
- If the agent is busy with a turn that is not a person's (another agent's
  message, a schedule, an automation or a goal's wake, a janitor; not the
  tool's compaction, and not a Codex native goal's turn, which a cut would
  pause), a user's or the Oracle's plain send (no
  `queue_if_busy`) never waits behind it. Where the turn's tool can take it
  now (Claude Code, agy-acp, a Codex, Muse or OpenCode turn on its chat lane), it is steered
  into that turn as below and nothing is cut (Rust Host contract 192, feature
  `owner_steers`; from issue 784 it reaches an OpenCode or DeepSeek turn on its chat lane too,
  with no new contract number): the send answers `queued: true`, its row gets `read_into`,
  and from its reading on the turn is the user's in the chat (the live turn's
  `audience` is `user`, and the rows it writes after the read are audience
  `user`), until the agent answers the user in a note, after which the rest
  is the agents' again. What it wrote for the other agent before the read
  stays the agents'. No `made-way` message is left. Where the tool cannot
  take it (contract 187, feature
  `owner_preempts`, issue 839): that turn is stopped at once, ending as
  stopped for a newer message, and the send runs next, ahead of everything
  that waits. Behind it the Host leaves the agent a message of origin
  `made-way` (`u-made-way-<turn>`) that quotes the cut message and asks the
  agent to take that work up again and, where another agent sent it, to
  answer that agent when it is done. That message is the Host's own: a chat
  read without automation (`include_automated=0`) leaves it out, as a
  heartbeat's, and where the cut turn was another agent's that the chat hides
  (audience `agents`), the note's turn is the agents' too. It runs after what already waits, and a
  Stop holds it like other background work. A heartbeat, a leader's tick,
  or a watcher come again by themselves and get no such message.
  A turn that carries the user's own words (the user's turn, a front desk's
  relay) is not cut: there the rules below hold. Where the owner lets the
  agent answer through a conversation fork (feature `conversation_fork`), the
  front desk decides what the send does to the turn. A Host from contract 187
  before 192 cuts the turn whatever its tool; an older Host still lets the
  send wait or steers it as below.
- Where no front desk decides (conversation forks off, or Session view), a user's send is steered into the
  running turn if its backend can take it. A Codex turn takes it at once, and its `/log` row
  follows at once. An OpenCode or DeepSeek turn on its chat lane (issue 784) takes it at once
  too, and its `/log` row follows when OpenCode reads it, at its next step after the running
  tool, answering it in the same turn; words still unread when that turn ends, or is stopped,
  run as a turn of their own, except words OpenCode begins by itself as the turn ends: the turn
  stays open for them, and they are read into it and answered there. A send that reaches the lane after
  its turn ended is refused there and runs as a turn of its own. A turn on its own server takes
  none. A Claude turn (Claude Code 2.1.321 or later) takes it while
  the turn has not ended: the follow-up is written to the running CLI, which
  reads it at its next boundary, after the running or next tool call, inside
  the same turn, or right after the turn's result, answering it in the same
  process. On a Rust Host with feature `agy_acp_steering` (contract 168) an
  `agy-acp` turn takes it the same way: Antigravity is given it inside the same
  turn, or right after the turn's answer in the same process, and it is answered
  there. The user's messages go in in the order they were said: a send is read
  into the turn only once none of the user's older sends still waits; from Rust
  Host contract 187 those older sends are offered to the turn first, oldest first,
  and where one of them cannot go in, the newer send waits with them. Only words go so: a send that names a file the user attached (a picture,
  a sound, a PDF), or that begins with `/`, waits for its own turn. Until the CLI reads it the send answers `queued: true` and is a
  queue item that can no longer be edited or deleted; its `/log` row appears
  when it is read, with a `queue-updated` event. A send that cannot be steered
  (another backend, a Claude or `agy-acp` turn that has already ended, a terminal session)
  waits for the running turn and runs as the next turn as soon as it ends; a
  `queue-updated` event follows, as for a send with `queue_if_busy`. A send
  that waits is a queue item until its turn starts and only then a `/log` row
  (Host contract 115, feature `waited_send_order`).
  A send of another origin (a schedule, an automation) waits in the
  same way: no send of theirs ends a running turn; only the user's Stop does,
  and, from contract 187, a person's send to a turn that is not a person's
  (above). A message
  from another agent (`origin: "agent"` with a `sender`) never preempts: it steers a steerable turn (Codex, or Muse or OpenCode on its chat lane) and otherwise
  queues as if `queue_if_busy` were true. `/stop` pauses the queue to
  hold its backlog. The user's next fresh message (a plain user or Oracle send,
  whether it starts a turn or is taken as a follow-up or a steer) ends the
  pause, and what the Stop held runs again in the queue's order: the user's own
  messages first, oldest first, then the rest. On an idle agent the fresh
  message starts at once and the held work follows it; on a busy agent the
  fresh message waits too and takes its place in that order, behind the user's
  older held messages. A Send Now of a held item, another
  agent's message, a goal wake or a schedule does not end it, and a Stop with
  nothing after it stays in force, across restarts too.
  A peer message, a queued user or Oracle send, and a goal wake (from two
  minutes after the stopped turn) also run past it, but they go through the
  queue, so when nothing
  else is held each ends the pause as it starts (logged as
  `queuePauseEndedByDrain` with its origin). Every other `queue_if_busy`
  send, including an agent send that asks for the queue, waits for
  `/turn-queue/resume`.
- While a turn process of the agent is still running, no second one starts:
  every send waits until it exits, even after the Host recorded that turn as
  finished.
- On a Host with `text_turn_ack` (contract 214), a client can mark a typed
  chat message with `"input_kind": "text"`. It can mark spoken input with
  `"input_kind": "voice"`. This identifies how the user supplied the words.
  `synthesize_audio` controls how the reply is presented. Call, hands-free,
  routed speech, utterance and transcription markers take precedence. The
  optional acknowledgment applies only to explicitly marked text messages.
- `synthesize_audio: true` asks for the answer to be spoken: the agent's tool is
  told how to speak, and what it marks with `<speak>` becomes clips. Send it when
  the app's voice output is on. Without it, or with `false`, the answer is text
  only, whoever sent the message (Rust Host contract 171, feature
  `spoken_when_asked`; an older Host speaks a user's send that leaves the
  field out, so send it either way). A person's words in a call that is still
  on (with `call_id`, or the greeting with `call_opening`) are spoken unless the
  send says `false`. The user's messages read together, and a message of the
  user's that steers a running turn, follow the newest of them: each carries the
  app's setting when it was sent, so turning voice off takes effect with the
  next message. Another sender's message read into a turn can only ask for
  speech, and so can any message read into a call's turn, which stays spoken. A message that asks for speech, read into a turn whose tool was not
  told how to speak, tells it then, so its answer is written for the ear.
  Answers to forms (`POST /artifacts/<id>/submit`) take the same field with the
  same rule. The one exception: in hands-free dictation the router of spoken
  messages speaks its own short questions and confirmations ("Was that for
  Nadia?") whatever the send says, because the user started a voice
  conversation with it; the agent's answer still follows the flag.
- `hands_free: true` without `force_session: true` is for dictation: the text goes
  to the agent that is open, or to another one the router of spoken messages
  chose where the owner has it on, and the answer says which `session` got it. The
  Host never reads a name out of the words itself, and never cuts them. An app
  that knows whom a message is for sends `force_session: true`.
- `client` names the app that sent it (lowercase letters, digits and `-`, at
  most 32; anything else is ignored). The desktop app sends `"desktop"`: the
  reply to that message still badges and marks the chat unread, but is not
  pushed to the phone while a desk is present (`push: false`, reason
  `speak-desktop` / `text-reply-desktop`). Once the desk is left it can be.
  Feature `desktop_send_quiet_push`.

Response `200`:

```json
{ "ok": true, "session": "rachel", "dispatch": "codex",
  "queued": false, "trace_id": "…",
  "orchestrator": { "action": "route | fallback | …", "decision_id": "…", "decision": {} } }
```

`dispatch` names the backend that took the turn (`claude`, `codex`, …);
`queued` is true when the turn waits behind a running one.

`queued: true` means the message has no turn of its own yet. It may still join the running
turn: a steer, or a message read together with the turn's own at its start. The live turn's
`read_rows` (Rust Host contract 185), `queue-updated` (`queue_started`) and the message's own
`/log` row's `read_into` (Rust Host contract 189, feature `read_into`) tell that later; the answer to the send never
changes.

Where the turn's trace sits on the state events:

- `agent-state` at a turn's start (`thinking`) and end (`done`, `failed`, …) carries it as
  `detail.trace_id`.
- `agent-state` that is the queue's notice that a waiting message's turn started carries it at
  the top level, `trace_id`, beside `client_msg_id` and `queue_started: true` (and
  `queue_remaining`); it has no `detail`.
- `agent-activity` carries no trace: it is the agent's current activity, and the newest event
  replaces the one before.

At a hand-over from one turn to the next queued one, the events of that moment may come in this
order: the queue's started notice for the new turn (top-level `trace_id` of the new turn), then
the previous turn's `agent-state` `done` (`detail.trace_id` of the previous turn) with its
`agent-activity`, then the new turn's `agent-state` `thinking` (`detail.trace_id` of the new
turn) with its `agent-activity`. A client tells the turns apart by these traces, never by the
kind alone: a `done` ends only the turn its trace names. The order is older than contract 189
and the apps follow it; it is documented, not changed.

A routed send (`hands_free: true`, or `POST /orchestrator/route-delegation`, which
answers the same way) replayed with the same `client_msg_id` answers what the first
answered: the same `orchestrator.action`, `session`, `dispatch`, `decision_id` and
`decision`, and the FIRST request's `trace_id`; the model is not asked again. A send
first answered before this answers `decision_id` and `decision` null and its own
`trace_id`, as before. Same fields, so no contract change.

A dictated message may hold intents for different agents (Rust Host contract 301, feature
`multi_intent_routing`). The delegator's model decides that: most messages go to one agent,
whole and word for word, as before; where it finds distinct intents for several agents it
sends each its own part. The answer then names the first agent that took its part in `session`
and `dispatch`, and `orchestrator.decision` lists every part:

```json
{ "kind": "agent_message", "target_session": "shakespeare", "reason": "three intents",
  "dispatches": [
    { "target_session": "shakespeare", "text": "A novel about a lighthouse keeper.",
      "reason": "novel idea", "dispatch": "claude", "ok": true },
    { "target_session": "neon-fixer", "text": "The send button is broken.",
      "reason": "bug", "dispatch": "codex", "ok": true },
    { "target_session": "dan", "text": "Book the ACME review.", "reason": "ACME task",
      "ok": false, "error": "…" } ],
  "unplaced": [ { "target_session": "ghost", "text": "Write me a poem.", "reason": "poem" } ] }
```

Parts for the same agent are sent to it as one message. A part whose agent is not there is
kept in `unplaced` and sent to nobody; the others are sent. Only when every named agent is
missing is the user asked, as before. The answer is refused only when every send was. The
first part is sent under the message's own `client_msg_id` and `trace_id`; each other part
under `<client_msg_id>-<session>` and `<trace_id>-<session>` of its agent, so each agent's
`/log` row has an id of its own. The first-listed agent is sent its part last, so it is
normally left the open one. Each part is a message like any other for its agent: it carries
the send's other fields (`synthesize_audio`, `call_id`, …), so with voice on every agent that
was sent a part answers aloud.

`200` means accepted, not delivered. Delivery is proven when a `/log` response
contains a turn with id `u-<client_msg_id>`. A client that wants a delivery
indicator should treat a send as failed if that id has not appeared within
about 20 s, unless the answer said `queued: true`: such a send waits as an item
of `GET /turn-queue` (with the same `client_msg_id`) and becomes a `/log` row
only when its turn starts, however long that takes. Draw it as waiting, at the
end of the chat, while it is in the queue; drop it if it is in neither the queue
nor `/log` (it was deleted).

### 5. Stop: `POST /stop`

`{"session": "rachel"}`. Terminates the running turn, records an
`interrupted` state, pauses the queue (until the user's next fresh message or a
resume), and broadcasts `agent-state` and `queue-updated`. Response:
`{"ok": true, "terminated": n}`.

A Stop ends the current turn of that one agent and nothing more. On the Rust Host the
agent's goals stay `active` (`goals_paused` is always `0`; it was a count on older Hosts), and
its helpers and background jobs go on. A goal still wakes its agent at its time, past the
queue's pause, but not within two minutes of the stopped turn's end, so that a goal
already due does not start the agent again at once. The user's next message or a resume
ends that wait. To halt a goal, pause the goal itself (`POST /task-plan/action`, action
`pause`). A Codex native goal (`/agent-goal`) is the exception: its turns are the goal's
own, so a Stop pauses it.

On the Rust Host (issue 747) the user's Stop lets the user's messages that were
already waiting run, oldest first, and they do not end the pause: after they ran,
the queue is still paused until the user's next fresh message or a resume. The
response's `queue_paused` is the queue as the Stop left it, and `GET /turn-queue`
says the same afterwards. The stopped turn's `interrupted` state is told once on
the event stream (one `agent-state` event per Stop). The messages the Stop lets go run next
read together, as they would without a Stop (feature `queued_read_together`): the first
that starts takes the others in at its start, although `paused` is `true`, because the
hold covers only what comes after them (issue 875). A message sent by hand past a hold
(`POST /turn-queue/<id>/send`), or one that takes over a turn after a Stop, reads in only
itself: what the hold keeps stays held.

**The Stop in one sentence** (Rust Host contract 184, feature `stop_receipt_text`, issue
811). The response adds `text`, one sentence for people: `"Stopped."`. It says only what
changed and stays true in the chat's history: it carries no count of the messages that
waited, which went stale once they had run (issue 868). The counts are in the fields
(`queue_paused`, `goals_paused`, and `GET /turn-queue`). Every app that learns of the Stop
without having sent it gets the same sentence as `stop_text`: on the agent's `activity` (the
snapshot's row and the `agent-activity` event) for as long as the Stop is its latest state,
and in the `detail` of the Stop's `agent-state` event. Show this line in place of the fields it is built from; `queue_paused`,
`goals_paused`, `stop_actor`, `stop_actor_verified` and `stop_reason` stay for apps that act on
them. A Host without the feature sends neither field.

On a Host with `personal_agent_commands`, an item of `GET /turn-queue` edited by an agent or script
includes `edit_text` for editing and undoing a deletion, and `edit_note` for read-only display beside
it. The full `text` keeps the replacement, attribution and original together for display. Without
these optional fields use `text` alone. A user edit removes both fields.

Related: `GET /turn-queue?session=` lists queued turns; `POST /turn-queue/<id>/send`
releases one. Each item is `{id, text, enqueued_at, synthesize_audio, client_msg_id,
sent_at, kind}` (the last three from Host contract 115): `sent_at` is ISO,
`kind` is `waiting` (a send that met a busy agent) or `later` (its sender asked
it to wait). Each item also carries `status` (optional; `queued`, `claimed` or `started`): a
`started` item is already being read, by a steer into the running turn or by its own turn,
and is no longer waiting; it leaves the list once its row is written. A message steered into a
running turn is never lost: it counts as read only on the tool's own evidence that the turn
read it (Claude Code's replayed echo of it, or its session file after a restart; agy-acp's
echo; a Codex or Muse lane's user message for it; on an OpenCode lane, as an answer starts,
a message id that sorts at or before the answer's parent, and at the recheck the order OpenCode
stored it in, before the message its answer names, also through OpenCode's own compaction),
and otherwise it runs once as a turn of its own; a message that was read shares the fate of
the turn it was read into. Each item also says who it is from: `origin`, the stored value (an open set:
`user`, `oracle`, `agent`, `automation` for a goal wake or a schedule, `janitor`,
`heartbeat`, ...), and `sender`, `{agent_id, name}` when an agent sent it (`name` is `null`
once that agent is gone), else `null`. A user's send from another device is
`origin: user` with `sender: null`. An app that finds no `origin` is talking to an older
Host and draws only its own sends (R182, issue 491). `PUT /turn-queue/<id>` (`{"text"}`) edits and `DELETE /turn-queue/<id>`
deletes an item of either kind until its turn starts; after that both answer
404. Each sends `queue-updated` with the item's `client_msg_id`, `origin`, `sender` and
`queue_change`: `edited` (with the new `text`) or `deleted`. A goal wake the Host retires
sends `queue-updated` with its `client_msg_id`, `origin` and `sender` too.

**The app's audio setting where a message is changed or an answer is given** (Rust Host
contract 171, feature `spoken_when_asked`). `PUT /turn-queue/<id>` takes an optional
`synthesize_audio` (bool) beside `text`, and `POST /turn-queue/<id>/send` takes an optional
body `{"synthesize_audio": bool}` (an empty body is still accepted; a body that is not JSON
answers 400 `invalid JSON body`). The value sent replaces the item's own flag, so send the
app's current setting: the one the item was queued with is stale if voice was turned on or off
since. Absent or `null`, the item keeps its flag. A Send now that is refused because a turn
still runs (409) has already applied the flag, the item waits with it, and `queue-updated` is
sent. An item a turn gave back to the queue, whose row is already in the conversation, keeps
its own flag on a Send now. `POST /decisions/<id>/resolve` takes an optional `synthesize_audio` (bool):
the message the answer becomes for the agent is spoken only when it is `true`; absent or
`null`, it is not. Any of the three answers 400 `synthesize_audio must be a boolean` for another type.
Older Hosts ignore the field: on Send now and reword they use the item's flag, and on a
resolve the answer is not spoken.

**A waiting message is read into the running turn, or takes it over** (Rust Host contract
197, feature `queue_steer`, issue 867). Both act on one of the owner's waiting messages
(origin `user` or `oracle`) while a turn runs, and take no body. A message already being read
into the turn can do neither. Every refusal is `{"error": words, "code": code}`.

- `POST /turn-queue/<id>/steer` reads it into the running turn now, as a send of it would
  be: the user's older waiting messages go in first, oldest first. `202 {"ok": true,
  "session", "queued": false}`; its `/log` row then carries `read_into` with `at: "steer"`.
  `409` code `not_steerable` while the turn cannot take it now (none runs, its tool takes no
  steered words, not yet, or not any more): it waits on, untouched. `409` code
  `left_for_later` for a message its sender left for later (`kind: later`): it waits for a
  turn of its own; offer steer on `kind: waiting` items only.
- `POST /turn-queue/<id>/take-over` ends the running turn as stopped for a newer message,
  exactly as when the owner's message is said direct (`owner_preempts`), and runs that message
  next, at once, in the same conversation, so the model sees what the cut turn did. The queue
  is not held (a plain Stop holds it); what else waits goes on after it, and a cut turn's
  messages it had not begun to answer wait behind it. A Stop sent after the take-over holds
  the message with the rest. A take-over asked after a Stop, while the stopped turn is still
  ending, is the user's own request for that message: it runs when that turn is over, past the
  Stop's hold, as a Send now does, and what else waits stays as the Stop left it. Where the cut turn was not a person's (another agent's, a
  schedule's), the agent is left the same note to take that work up again. `202 {"ok": true,
  "session", "taken_over": true}`; `409` code `no_turn_running` when no turn runs (send the
  message instead); `409` code `turn_not_cuttable` while the turn is a Codex native goal's own
  or the tool's compaction (stop it instead).

Both answer `404` code `not_waiting` for an id that does not wait or is being read in, and
`409` code `not_the_owners` for another sender's message. `queue-updated` and the turn's end
follow as for a send or a Stop. Which to offer: the live turn's `steerable` ([Live
items](live-items.md) §1.4), also on `GET /turn-queue` as `steerable`: `true`, offer steer on
the owner's waiting messages; `false` while a turn runs, offer take-over. An older Host has
neither: offer nothing.

**What Send does while the agent works** (Rust Host contract 208, feature `send_while_busy`,
issue 920). One owner setting of the Host's, the same in every app:

- `GET /send-settings` answers `{"while_busy": "steer"}`. The value is `steer` (Steer now, the
  default), `after_turn` (After the turn) or `take_over` (Stop and send). A full device, the
  Host's token and a limited device may read it.
- `POST /send-settings` with `{"while_busy": "..."}` (the owner's token, a full device, or an
  agent, which the Host's log names) answers the setting and
  sends every client `{"type": "send-settings-updated", "while_busy": "..."}` when it changed.
  Another value, or none, is refused 400.

`POST /send` takes `while_busy` (one of the three; another value is refused 400). An app that
knows the feature sends the setting's value with every send, or the user's choice for that one
send. Without it a busy send behaves exactly as before. Only the user's own send said to the
agent acts on it (origin `user` or `oracle`, not `queue_if_busy`, not another agent's, a
schedule's or an automation's send, which wait as before whatever they name), and only while
a turn runs:

- `steer`: read into the running turn as above. Where the turn's tool cannot take words during
  this turn at all (a backend without steering, a Codex, Muse or OpenCode turn whose chat lane
  is off or that runs in a process of its own beside the lane, a terminal open on the agent's
  tool, a Claude Code or `agy-acp` turn whose result came), the turn is stopped and the send runs
  next, as a take-over. Where the tool will take words but not yet (its process or lane not
  ready), the send waits and is read in as soon as the turn says `steerable`; if the turn ends
  first it runs next. Where the turn is not a person's and stands between two attempts (it waits
  to be tried again, for the network or for an account), it is stopped too and the send runs
  next, also a send that waited to be read into the attempt that failed. A send that names an attached file or begins with `/` waits for its
  own turn.
- `after_turn`: waits for the running turn and runs next, also where it could be read in, and
  also behind a turn that is not a person's. It stays a waiting message: the user can still
  steer it or have it take over (`POST /turn-queue/<id>/steer`, `/take-over`). Newer sends
  wait behind it in the user's message order.
- `take_over`: stops the running turn now and runs the send next, as `POST
  /turn-queue/<id>/take-over` does: the queue is not held, and a cut turn that was not a
  person's leaves the agent its note.

A turn that cannot be cut (a Codex native goal's own turn, the tool's compaction or summary for
a move, where `POST /turn-queue/<id>/take-over` refuses `turn_not_cuttable`) and cannot take the
send now is waited for, whatever was asked: `steer` or `take_over` answer `while_busy:
"after_turn"` with reason `turn_not_cuttable`. Where such a turn takes words now, `steer` reads
the send in as usual. Where the agent's `conversation_fork` is on, `steer` and an omitted
`while_busy` give a send in Conversation view to the front desk (feature
`conversation_fork_front_desk`, contract 326), which decides what it does to the turn. An explicit
`after_turn` or `take_over` acts on the main turn. Session view keeps its usual busy-send
behavior.

While backend Transit holds the queue, sends wait in ordinary queue order. The Host suspends
automatic steering and take-over at the source, including pending steering retries. A send
that arrives during the hold has no `while_busy` or `fallback` in its receipt.

The send's answer then carries `while_busy`, what the Host did (`steer`, `after_turn` or
`take_over`), and, where that is not what was asked, `fallback`:

```json
{"ok": true, "queued": true, "while_busy": "take_over",
 "fallback": {"from": "steer", "to": "take_over", "reason": "not_steerable",
              "text": "This agent can't take a message mid-turn: stopped and sent"}}
```

`reason` is `not_steerable` (the tool cannot take words in this turn), `not_words` (a file or
`/` command, `to: after_turn`) or `turn_not_cuttable` (the turn can neither take it now nor be stopped, `to: after_turn`, "This turn can't be stopped: your message waits for it");
show `text` for a reason you do not know. `while_busy: "steer"` with `queued: true` means it
waits to be read in. A send that found no turn running, or that is not the user's own,
carries neither field. An older Host has no `/send-settings` and ignores `while_busy`: keep the
behavior above and show no setting.

**The user's word goes first** (feature `queue_user_first`). An agent takes one
queued item each time a turn ends. An item that carries the user's own word is
taken before the others: a send whose origin the Host resolved as `user` or
`oracle` (a send made from an agent's own turn never is, whatever origin it
names); the Host's delivery of a card the user answered in the app, or that an
agent answered on the user's behalf under the decision rules below (excluding expired cards),
and a message sent from the verified turn (`X-Clarp-Turn`) of a session the owner named in
`[agents] front_desk_sessions`, the front desk that relays the user's words. Such a
relay keeps origin `agent` and its sender: it reads and notifies as an agent's
message; it goes first in line, and under hidden coordination it is never left out. A request that only
names a front desk, without that session's turn token, gets nothing. Among themselves such items keep the order they were sent; every
other item keeps its order behind them. An item already taken once (its launch
failed, or the release drain handed it over) is not overtaken. Nothing else
changes: a Stop's pause still holds what it held, the release drain's fence
still holds everything, and the user's items are first when the queue moves
again. `GET /turn-queue` lists `items` in the order the Host takes them, so a
user's item that arrives moves the others one place down; `revision` and the
`queue-updated` event's `queue_revision` change with it. Other agents' messages
still run: the user's items in front of them are only the few the user sent.

**The user's waiting messages are read together** (Rust Host contract 169, feature
`queued_read_together`). When a turn starts for a message of the user's (origin `user` or
`oracle`, said to the agent, not another agent's words) and more such messages wait directly
behind it, the turn takes all of them: its tool is given one prompt that says the user sent
these while the agent was busy and holds each message in the order sent, numbered `[1]`, `[2]`,
and so on, with nothing else added. Where all of them were sent before the agent had finished its
last reply to the user, the prompt says that instead, and asks for what is new, corrected or still
unanswered without repeating the reply; a message that waited alone is told so too. Nothing the
user wrote is left out. Each of them leaves the queue as a started item
(`queue-updated` with `queue_started: true` and its `client_msg_id`) and is a `/log` row of
its own, in order after the first and before the answer, with its original `sent_at`. The
answer is one turn: its rows and its end are on the first message's turn. The run stops at the
first item that is not such a message (an agent's message, one left for later, one sent now,
one a Stop holds, one in a call), which keeps its own turn. A retry of the turn gives the tool
the same prompt again, and no takeover replaces such a turn. When the turn ends before its tool
did anything for them (wrote words of an answer or used a tool, in any attempt), by anyone's Stop but the user's own (an agent's, a routine's, a newer
message sent now) or because its process was lost, the messages it took after the first go back
to the head of the queue, in order (behind a message sent now): each is an item of
`GET /turn-queue` again, announced by `queue-updated`, while its `/log` row stays where it was,
and the turn that takes them again writes no second row; `PUT /turn-queue/<id>` refuses to
reword such an item (409), so its row and what the tool is given stay the same words. A turn that
had begun its work, and the user's own Stop, end them with the turn, as a message steered into it
ends. While a turn runs that cannot take such a message now (the tool cannot be steered,
as on Antigravity, or on Codex without its chat lane, or a steer was not possible), its `GET /turn-queue` item carries
`read_together: true`, as does the `queue-updated` event it joined the queue with: draw it as
queued, to be read with the user's other waiting messages when the turn is over. It is also
`true` while a turn waits for its next attempt: such a message heads the next turn, with the ones
behind it. The field is
`false` on every other item and absent on other events; an older Host sends neither, and takes
one item per turn.

**Other agents' waiting messages are read together** (Rust Host contract 306, feature
`agent_messages_read_together`). When a turn starts for another agent's message and more such
messages wait directly behind it, the turn takes all of them, as it does the user's: each leaves
the queue as a started item, is a `/log` row of its own whose `read_into` names the turn, and
keeps its mark for the agents. The prompt names every sender first and then holds each message
under `[1] From <name> (<session>):`, `[2] From …`. The answer is one turn, on the first
message's; `GET /log?session=pair:…` shows it in the pair of each agent it answers. The run
stops at the first item that is not another agent's plain message: the user's, a front desk's
relay, an automation's, one sent with `queue_if_busy`, one a Stop holds, one that is spoken or in
a call, a command of the tool's own (`/…`), one from an agent this Host does not know, or one
from an agent whose words have other readers (feature `bound_privacy`) than those of the agents
already in the prompt. That item keeps its own turn. When the turn ends before its tool did
anything, whoever stopped it or however it failed, the messages after the first wait again,
behind the user's items and ahead of the rest: the user's Stop holds them like all that waits,
and after a failure each has a turn of its own. When it had begun its work they end with it; the
note an agent gets to take up a turn that was cut short names each of them. Their queue items say
`read_together: false`: that field is about the user's own messages.

**An agent that moved to another Host** (feature `agent_moved`). When another Host (the
Rust Host) has imported an agent and taken up its native session, it marks the agent moved:
`POST /agent-moved {"session", "moved_to": {"host", "id"}}`, and takes the move back with
`"moved_to": null` (an import rolled back, an agent that returns). A full device, the
administrator and an agent may; a limited device is answered `403`. Each answers
`{"ok", "session", "changed", "moved"}`; the same call again changes nothing (`changed: false`),
and a mark to another place while moved answers `409 {"error": "already_moved"}`.
Setting a mark answers `409 {"error": "runtime_not_ready"}` and sets nothing while the
runtime that owns turns does not report the `agent_moves` capability in its status (a
runtime of an older release would ignore the mark); taking a move back is always allowed.
While an agent is moved no turn of it starts here, by any door: `POST /send` (and every relay
through it: `clarp-admin prompt`, a parent steering a helper, a peer Host's request) and
`POST /turn-queue/{id}/send` answer `409 {"error": "agent_moved", "moved_to": {host, id},
"moved_at"}`, and the Host's own wakes (schedules and self-prompts, goal wakes, janitor wakes,
decision deliveries) are refused at the same admission. Compaction and the interactive
terminal are refused too. In the rooms and chats of an organization this Host says nothing in
its name, seats it nowhere it had asked to come into, and wakes it with nothing that it
follows. Its seats stay, and go on with what is said there: a `/stop` holds also once the move
is taken back. What it was asked there meanwhile is not answered then. What came meanwhile of what
it follows, and of what it had asked to come into, is looked at as soon as the move is taken back.
Items already queued stay
queued, are not dispatched, and run in their order when the move is taken back. A turn already
running when the mark is set is not cut. Snapshot rows carry `moved`: `{"to": {"host", "id"}, "at"}`, or `null`; an `agent-roster`
event with `kind: agent-moved` follows each change.

**What such an agent has in its organizations goes along** (feature `agent_places`, contract 397): where it
sits with what it remembers of each room, what it asked to come into, what it follows, how much its
owner lets it answer there and how often what it follows may wake it, and where it shares what it
made. Nobody is asked again, but where an organization runs the Host it goes to (below). What it was
asked is answered once, by the Host that it lives on, and a shared artifact stays one and the same.
Whoever moves the agent asks both Hosts for it, as `clarp-host import` does:

- `GET /agents/places?session=` answers `at`, what the Host is known by at the organizations that the
  agent works for, `{org_id: {name, user_id, host_id}}`, and `along`, what the agent has there. `along`
  is for the other Host alone: it is handed on as it is, and may change with any release. Of an agent
  that moved away it is what went along, and `stays` is what stayed. Without `session` it answers `at`
  for all organizations of the Host.
- `POST /agent-moved` at the Host that the agent leaves takes two more fields: `hosts`,
  `{org_id: host_id}`, what the other Host is known by at each organization that both are in as the
  same person, and `along`, what that one has of the agent already. The answer then has `places`:
  `along`, what this Host let go of; `waits`, `[{org_id, room_id, room, asked}]`, the chats whose server
  could not be told yet, which this Host goes on telling by itself, also after a restart; `asks`, the
  same rows, for the chats whose owner is asked first; and `stays`, the same rows with `why`, for the
  chats that cannot go: `host_not_found`, `seat_exists`, or `seat_moves_unknown` where the server
  hands no places over.
- `POST /agent-moved` with `moved_to: null` and that `along` at the Host it goes to makes it the
  agent's there. A chat between two people is the agent's there as soon as its server says so.

The way back is the same two calls the other way round, and either one can be repeated. An
organization's server hands a place over between Hosts of one and the same member only, which it
checks itself, and only where it has `seat_moves` among its capabilities. In what stays where it was
the agent is quiet, as said above. These fields and this route are the owner's own, and so is `along` in
`POST /agents/import`, which a copy of the agent is made with there: an agent, in whatever turn and by
whatever app, and a request with the agents' tools' token are answered `403`. So is a
[device that an agent paired](#a-device-that-an-agent-paired) before its user has said that it is theirs,
with `device_unconfirmed`, and they are asked.

**Where an organization runs the Host that it goes to**, its administrators can read there what the
agent reads. So the organization's server asks the agent's owner for each chat between two people
that it sits in (`asks`), as for any agent that wants to come into one, and the agent is quiet there
until they answer. With a yes it goes on as it was, with what it remembers and follows, and with
what it was asked meanwhile; nothing is said to it of the yes. Where they let it read less than
before, it answers nothing from before that. With a no it sits there no more, and is told so once.
What it had only asked to come into goes along as it is, because that question names who runs the
Host. On the way back nobody is asked. Whoever moves it says so before they do: such a Host has
`managed_pod_v1` among its features.

### 6. Voice

**In:** `POST /transcribe` with the audio body (`Content-Type` of the
recording, e.g. `audio/webm`), headers `X-Hands-Free: 1` for dictation,
`X-Transcription-ID: <uuid>` for idempotent retries, `X-Transcription-Model`
to pick a model. Response includes `text` and `trace_id`; it carries no
`transcription_id`. The transcription id is the client's own `X-Transcription-ID`
(the Host mints none when the header is left out). Pass `trace_id`, and that id
when you sent one, on the following `/send`.
When the engine cannot be handed the agent's language set (a set such as `no,en` goes only
to Google Chirp or ElevenLabs Scribe), the Host stays within what the owner chose for
transcription: its selected engine when that one takes the set, else its own engine when its
model declares the agent's languages (a model that declares none: unless it is a `.en`
model). An engine this recording already went to and that failed is not sent it again.
The response then adds `engine_fallback`:
`{"from", "to", "reason": "language_set", "languages"}` (`languages`: the codes the engine was
handed, or `"detected"`). Otherwise it answers `422`
`{"error": "language_set_unsupported", "message", "engine", "languages", "engines", "reasons"}`,
where `engines` are the engines that can take a set and `reasons` says in words why none of the
owner's engines could take over (the Host's own engine being off or unavailable is one such
reason, never a 500): show `message`, it says what to change. A
recording is never sent to a provider the owner did not choose for transcription.
An agent's engines are tried in order. A provider the recording reached
is skipped for later models. Chirp and Gemini Transcribe may repeat the same
request once on a temporary refusal or a stalled upload with enough time
for the following engine. Chirp can also renew an expired token once. A refusal before any audio left (a language set the engine cannot
take, no key, an unknown model) does not use up its provider, so its next model may still try.

With `transcription_fallbacks` (389), `GET /transcription-providers` and its
settings writes support `engines`, a comma-separated list in priority order.
`engine` remains its first entry. When both are sent they must agree. Saving
the same `engine` alone preserves the list, changing it alone replaces it.
Clients may supply `expected_engines` with a list edit. A stale list returns 409. Where a remedy is known, the model row includes a fixed HTTPS `problem_url`.
An explicit agent list, call policy, device request, managed route or
long-form override retains its own scope. A Janitor still receives only
the chosen cloud engine and eligible local alternatives.

After personal cloud transcription fails, a compatible local worker may
hear the upload once. Chat can start the worker while another service is
tried. Calls only use a warm backup. An earlier failure starts a cold
backup from the Host list for later clips without delaying this one. Without a language choice the automatic
backup must detect languages. If a backup succeeds after a billing or key
refusal, the Host leaves one quiet note in that chat for that problem until
the service succeeds again. This state is in memory. The answer then
has `stt.local_fallback: true`, `stt.effective_engine` and `stt.backup_for`.
The optional `last_problem` on each cloud model is a short error code
from a real request since startup. A successful request clears it.
`provider_quota_exceeded` indicates a billing refusal, while
`provider_rate_limited` is temporary. No provider probe is needed.

A storage failure does not prevent transcription. The Host returns the
words even when it cannot save the clip or cache the answer for replay.
If transcription also fails and no copy was kept, the failure includes
`clip_retained: false` and no `X-Retained-Clip-Trace` header. A client
that has the original should keep it for retry.

A janitor that writes down a recording names itself in `X-Transcription-Session` (feature
`transcribe_for_janitor`, Rust Host contract 366). The Host's engine hears the clip with the
janitor's own languages, or the Host's. It is nothing the user said to an agent: no agent that
waits to speak takes it for an answer, and the Host keeps neither the clip nor its words, but for
the answer a clip with an `X-Transcription-ID` is given again when it is sent again.

**What an agent sends** (with the tools' token, or with a turn in `X-Clarp-Turn`) is a recording that it has, and
nothing that its user says. It is heard as the agent that `X-Transcription-Session` names, or else as the one
whose turn it shows, with that agent's languages and engines and by its rules, and never as the chat that somebody
has open. An agent that is kept off cloud speech is heard as itself whomever it names, and so is one that works for
an organization, unless whom it names works there too. Without a turn and a name it
is heard as nobody's, with the Host's engines. Where an agent works for an organization or is kept off cloud speech,
a clip that shows no turn may be from that one: it is refused with `403 {"error": "verified_turn_required",
"message"}`, whatever it names but a janitor. The Host keeps nothing of such a clip, as of a janitor's: not the
sound, not the words, no line on the voice timeline and no vocabulary run, and no chat is told that another engine
had to hear it. The answer has `stt` with `effective_engine`, `backup_for`, `speaker_segments` and `timed_segments`.
A clip of a call (`X-Clarp-Call-Id`) is the call's, whoever sends it. Where an organization that manages the
computer has a say in speech, no agent has anything transcribed (`organization_managed`).

In a group call (feature `call_transcription_policy`), a clip captured for a
participant also sends `X-Clarp-Call-Id: <call_id>` and
`X-Transcription-Session: <that participant>`. The Host checks them before any
transcription and refuses with no transcript: 400 `bad call id`, 404 `unknown
call`, 403 `not your call` (another device or Host), 409 `call ended` (+
`call_id`, `reason`), 409 `not a call participant` (+ `session`). The last clip
of a call may come after its end: for 30 s it is taken for a participant who
could take speech when the user hung up. A valid one
answers with `stt`: `{language: {value, source}, engines: {value, source},
effective_engine, attempts: [{engine, outcome, language, ms|reason}],
language_adapted, requested_model}`, sources `agent | call_policy | device |
global`; `attempts[].language` is the language the Host handed at that
engine's boundary (`auto` = no constraint handed, not a detection; `null`, or
no `language` on a skip = the boundary was unobserved, never a statement that
the engine was or was not invoked). `attempts[].outcome` (`ok`, `error`, `skipped`) and a
skip's `reason` (such as `language_incompatible` or `provider_already_sent`) are open sets: a
client shows a value it does not know as plain words and keeps the answer. With a call policy
configured, when no
engine can take the call language the clip is refused, with no provider call:
409 `{"ok": false, "error": "no compatible engine", "language", "engines",
"attempts"}`. A stored call policy that can never work is refused the same
way for every call clip: 409 `{"ok": false, "error": "call policy invalid",
"call_policy_error", "language", "engines", "attempts": []}`. A configured
language set skips ElevenLabs Scribe, which would drop it. Multilingual or
unknown local engines never receive the code, so they are skipped when a call
policy is configured. Without a call policy,
in-call transcription is unchanged. The transcription settings take `call_languages` and
`call_engines`, refuse a combination that can never work, and read back
`call_policy_error`. A settings save writes only the keys it names (an
omitted key is left as stored); an explicit `null` for `engine` or
`turn_taking` is refused with 400. Without the header nothing changes. See
[group-calls.md](group-calls.md).

**Out:** an `audio` event announces a clip. Pick a source in this order:

1. `playlist_url` (HLS) when present: assign it to an `<audio>` element.
2. `stream_url` of the form `/clips/<id>/stream` (progressive HTTP): assign it.
3. `url` (`/audio/<file>.mp3`): the complete file, always playable.

Acknowledge playback with `POST /clips/ack` `{"clip_id": …, "status":
"queued | play-start | play-ok | play-fail", "error": "…", "trace_id": "…"}`.
`GET /clips/recoverable?session=` returns recent clips a client that was
suspended may still want to play.

#### Oracle transcripts

Host contract 308 advertises `oracle_transcript_history` when the Oracle is enabled.
The Host keeps the whole talk of an Oracle thread, across calls and restarts, in its
fleet database. `GET /oracle/transcript` needs full-device or owner authentication and
answers only for the caller's own threads:

- Without `thread_id`: `{"threads":[{thread_id, contact, created_at, updated_at,
  message_count}]}`, the last written first, at most `limit`.
- With `thread_id`: `{thread, messages, typed, next_before}`. `messages` is oldest first,
  each `{index, role, text, at}` with `role` `user` or `assistant` and `at` in epoch
  milliseconds or `null`. Without `before` it is the newest part. Pass `next_before` as
  `before` for the part before it; `null` means there is none. `typed` has the text
  added to WebRTC calls with `oracle_v2.context.add` that was not removed again.
  A message or a typed text with `by_a_tool: true` stands in a call that an agent's tool had a part in
  (Host contract 395). The user need not have said it, and the voice of a later call in the same thread is told so.

`limit` is 1 to 500 and 100 where it is not said. An unknown thread, or another caller's,
is HTTP 404. Work the Oracle handed to agents is in `GET /oracle/delegations?all=1`.

With Host contract 336 (feature `oracle_work_timestamps`), each item in the
`oracle_v2.work` event includes `created_at_ms` and `updated_at_ms`. These are the
delegation's stored `created_at` and `updated_at` from `GET /oracle/delegations?all=1`
in epoch milliseconds. Work from earlier calls keeps its original timestamps when
sent again. Older Hosts may omit both fields.

#### Oracle OpenAI GPT-Live audio

Host contract 264 advertises `oracle_openai_live_model` when the Oracle is enabled.
On a personal Host, `GET /oracle/voice-provider?provider_models=1` adds
`openai: {"model":"gpt-live-1.2","voice":"marin"}` for GPT-Live. The model
reflects the owner's `[openai] live_model`, which also accepts `gpt-live-1` and
`gpt-live-1.1`. Choose OpenAI with `{"provider":"openai"}` and display the
model as read-only. The owner can separately opt into the OpenAI Realtime API
for Oracle with `[oracle] openai_model = "gpt-realtime-2.1"`.

Use the full-device WebSocket `GET /oracle/v2` (alias `/oracle/realtime`). For
GPT-Live, wait for `{"type":"session.started","session":{"model":"gpt-live-1.2","video":false}}`.
The Host keeps additional provider fields and fills in the selected model if
the provider omits it. Continue with the existing Oracle audio and control
frames.

#### Oracle OpenAI GPT-Live WebRTC

Host contract 265 advertises `oracle_openai_live_video`. With full-device or
owner authentication, `GET /oracle/v2/capability` returns the Oracle v2 profile.
A personal Host using GPT-Live 1.2 with an OpenAI key returns
`available: true`, `transport: "webrtc"`, `webrtc: true`, `video: true`,
`mode: "api"`, and its configured `model` and `voice`. The existing
`GET /oracle/status` also exposes this profile in `v2` and `v2_tinkered`.
The top-level fields describe the legacy call transport.

- `POST /oracle/v2/calls` takes `attempt_id`, `sdp`, `mode`, and optional
  `oracle_session`, `thread_id`, `new_conversation` and `delegation_strategy`.
  The strategy is `operator`, `direct_contact` or `agent_mind`
  ([an agent behind the voice](oracle-v2.md#an-agent-behind-the-voice)).
  It returns `attempt_id`, `session_id`, `sdp`, `mode`, `model`, `voice`
  and `video`. Podcast detours are unavailable.
- `GET /oracle/v2/calls/status?attempt_id=…&after=…` polls for a snapshot and
  keeps the call alive. The snapshot contains `attempt_id`, `cursor`, `gap`,
  `events` (each with a numeric `cursor` and a `json` string), `closed`,
  nullable `error` and `usage`, and `work`.
- `POST /oracle/v2/calls/control` takes `{attempt_id, event}` and returns
  `{"accepted":true}` when queued. Supported types include `session.close`,
  `session.input_audio.mute`, `session.input_audio.unmute`,
  `session.thinking.append` (typed text), `oracle_v2.interrupt`,
  `oracle_v2.preferences`, and text-only `oracle_v2.context.add` and
  `oracle_v2.context.remove`.
- `POST /oracle/v2/calls/close` takes `{attempt_id}` and returns the final
  snapshot. `usage.usage_final` confirms a provider close with final seconds.
  Call attempts belong to the authenticated caller. Use a fresh ID after a
  failed or closed attempt. Unknown or expired attempts return HTTP 410.

The [OpenAI WebRTC contract](https://developers.openai.com/api/docs/guides/voice-webrtc#add-video-to-an-existing-app)
calls for a `sendonly` H.264 video transceiver in the initial audio SDP offer.
OpenAI accepts the offer as `transport.sdp` with `transport.type: "webrtc"`
and `session.model: "gpt-live-1.2"`. SDP negotiates the audio format and the
ability to send video. The Host reports `video: true` when the offer and
answer negotiate H.264 in the sending and receiving directions. After setting the SDP answer and receiving
`session.started` on the data channel, enable camera sharing when the video
transceiver's negotiated direction permits sending. Attach or detach the
camera with `replaceTrack`. The peer connection carries media directly to
OpenAI. The Host attaches its authenticated sideband at
`/v1/live/sessions/{session_id}/attach` and uses it for conversation events
and graceful close. The HTTP create reference specifies 201 with
`session.id` and `transport.sdp`. GPT-Live's event reference uses
`session.started` and acknowledges accepted updates with `session.updated`.
Both include `event_id`, `type`, `session`, and optional `client_event_id`.
The documented Live session fields are `id`, `expires_at`, `model`,
`speech_eagerness`, and `status`, with optional `audio`, `client`,
`delegation`, `input`, `instructions`, `safety_identifier`, `store`, and
`triggers`. The separate Realtime API uses `session.created`.
[OpenAI Live API reference](https://developers.openai.com/api/reference/resources/live/)

GPT-Live 1.2 costs $0.05 per active audio minute, $0.07 per active video
minute, and $0.02 per standby minute. The published usage payload reports
`seconds`, optional `active_seconds`, and optional `paused_seconds`. The
Host's audio estimate uses the audio and standby rates. A video-negotiated
call reports duration and finalization without a dollar estimate because
the usage payload does not separate audio and video time.
[OpenAI model pricing](https://developers.openai.com/api/docs/models/gpt-live-1.2)

**Historical Oracle standby: `oracle_v2.standby`** (Python Host contract 110).
The Python Host configured standby on API-key WebRTC calls with
`[openai] live_idle_timeout_s` (5 to 60 seconds, or 0 for off). It relayed
`session.paused` and `session.resumed` as this call event:

```json
{"type": "oracle_v2.standby", "active": true}
```

`active: true` means the provider paused inference after that many seconds
without an input or output transcript; `active: false` means speech woke it and
it is ready again (the provider also says this at the first wake). The call stays
connected throughout and keeps its session: **keep sending microphone audio while
in standby**, because only speech wakes it (muting the microphone does not pause
it, and a muted call cannot wake). The first answer after a wake may take a little
longer. No other path sends this event: the default Oracle and the WebSocket
Oracle hold a WebSocket, and an agent Live call never uses standby. A client that
does not know the event ignores it; nothing else in the call changes.

`oracle_v2.usage` adds `active_seconds` and `paused_seconds` (numbers or null):
present only when the provider reports the breakdown; `voice_estimate_usd` then
prices active time at $0.05 and standby time at $0.02 a minute.

### 7. Focus: `POST /select`

`{"session": "rachel"}` makes that agent the server-wide focus (hands-free
routing target) and broadcasts `agent-focus`. Clients that follow focus must
apply the broadcast, not re-post `/select`, or two clients loop.

### 8. Agent lifecycle

- `GET /agents` — session-keyed map of live agents (a subset of the snapshot).
- `POST /agents` — create, relaunch, or fork: `{"name", "voice_id",
  "backend", "cwd", "model", "effort", "replace_sid" (to relaunch),
  "session" (an id asked for a new agent, honoured only when unused),
  "resume_session_id", "fork_session_id", "avatar_symbol", "personality",
  "parent", "role"}`. `parent` is the creating session or agent id and
  `role` is `agent` (default) or `helper`; a helper needs a parent, and a
  fork without `parent` records its source agent. Self-parenting and cycles
  answer 409 (`self_parent`, `parent_cycle`); an unknown parent 404.
  Answers `{"session", "persona", …}` and broadcasts `agent-roster`. A
  relaunch of an agent whose turn is running stops that turn first (its
  `agent-state` is `interrupted`, detail `source: "restart"`), so its answer
  never goes into the conversation the relaunch ends; unlike a Stop it holds
  nothing, and what waited behind the turn runs in the new conversation.
- **A Codex agent on a model provider of its own (Rust Host contract 170, feature
  `codex_own_provider`).** `POST /agents` also takes `codex_home` (an absolute directory) and
  `codex_provider` (the name its `config.toml` defines the provider under), both or neither,
  for a `codex` agent, and `cloud_speech` (bool). `POST /agent-provider` `{"session",
  "codex_home"?, "codex_provider"?, "cloud_speech"?}` changes them later: what it leaves out
  stays, empty or null `codex_home` and `codex_provider` let the binding go, null
  `cloud_speech` returns to the default. It answers `{"ok", "session", "backend",
  "codex_home", "codex_provider", "cloud_speech"}`, and 400 `invalid_codex_provider` (with a
  `message`) when half a binding is given, the agent is no Codex agent, or the home is no
  directory. Each turn of a bound agent runs with `CODEX_HOME` set to that home and
  `model_provider` set to that provider (exec, chat lane and goal lane alike). A turn whose
  home's `config.toml` does not set `model_provider = "<codex_provider>"` and define
  `[model_providers.<codex_provider>]` is refused before Codex starts; a turn whose Codex
  reports another provider for its thread is stopped at once. Both end the turn as the
  failure kind `provider_mismatch`, never tried again, with the reason "This agent's turn was
  stopped: it ran, or would have run, on another model provider than the one it is bound to.
  Check its Codex home and provider" and the Host's words of what it found below it. A bound agent
  takes any model name (its provider's deployments), runs on its `config.toml`'s model when
  it names none, takes its sessions (`resume_session_id`) from its own home, and cannot be
  moved to another tool (`POST /agent-transit` answers 409 `own_provider`). `cloud_speech`
  defaults to true, and to false for an agent with `codex_provider`; when false nothing the
  agent says reaches a speech provider in the cloud: its lines are not spoken, nothing is
  made in its voice, `POST /preview` for it answers 409, live calls and live rings for it
  answer 409 `cloud_speech_off`, the Oracle is told none of its words, and what is said to it is heard only by the Host's own engine (`POST /transcribe` and a call's clips answer 409 with a sentence where there is none; `GET /stt/stream` answers 409). The Host's own model calls leave a bound agent out: no janitor scope holds it, its tools are explained without a model, and the goal keeper (also of a bound helper), label checker, router and other agents of a call leave its words out. Pushes, questions and the Live Activity of a bound agent carry only a neutral line ("<name> answered", "<name> asks", "<name> is working"). An exec turn whose rollout in the agent's home names no provider within 3 seconds of its first item, or is not there at all within 30 seconds, is stopped, and one whose provider is still not verified when its process is gone (Codex may flush its rollout after the turn's end) fails closed as `provider_mismatch`, its answer not shown; this only detects, the launch settings are what prevent. What other agents read of a bound agent: see the next item (Rust Host contract 179, feature `bound_privacy`; before it, every agent read every word). The snapshot row
  carries `codex_home` and `codex_provider` when the agent is bound, `cloud_speech` (the
  value in effect) when it is bound or the choice was set, and `readers` (below).
- **Who reads a bound agent's words (Rust Host contract 179, feature `bound_privacy`).**
  Its words are read by its owner (a paired device, from any page it reads; the
  administrator's token presented without `X-Clarp-Turn`), by itself and by every agent
  bound to the same `codex_home` and `codex_provider`, and by the agents its owner lets in,
  listed as agent ids in `readers` on its snapshot row. Its forks and the helpers made with
  it as their parent (`POST /agents` with `parent`, `clarp-admin agent create --parent`)
  are bound as it is, unless the request binds them itself; a helper of it on another tool
  is refused (409 `own_provider`). Every other reader sees that it is there, its name and
  its state, and none of its words. Such a reader is a request that presents another
  agent's `X-Clarp-Turn` (any token beside it), an agent's tool token without a turn, or a
  request with `X-Clarp-Peer` (another Host; a Rust Host sends it on its peer reads). For
  such a reader, on every `GET`:
  - A read that names the agent (`session` or `agent_id` in the query, its session in the
    path, an artifact it made, a plan of its) is refused: `403 {"error":
    "bound_conversation", "message": "<name> is bound to a model provider of its own …"}`.
    This covers `GET /log`, `/live`, `/turn-queue`, `/agent-goal`, `/task-plan(s)`,
    `/goal-ledger`, `/artifacts`, `/message-tool-details` and the rest.
  - Every JSON answer of a read of agents' words (`GET /agents/snapshot`,
    `/agents/archived`, `/attention`, `/background-jobs`, `/calls`,
    `/status`, `/live`, `/orchestrator/decisions`, `/controller-actions`,
    `/oracle/delegations`, `/goal-ledger/delegations` and others) has each object that is
    the agent's with every text emptied, lists of texts emptied, and `words_withheld: true`;
    ids, sessions, `persona`, states, kinds, addresses and times stay. An object is the
    agent's where one of these names it: `session`, `agent_id`, `agent_session`,
    `source_*`, `sender_*`, `requester_agent_id`, `requested_session`, `target_*`,
    `delegate_*`, `principal_*`, `owner_*`, `answer_session`, `reply_to_*`, `actor_*`,
    `helper_session`.
  - `GET /events`: each event of the agent is blanked the same way, judged frame by frame
    against the fleet as it is then, so a stream opened before an agent was bound is
    filtered from then on, and a reader the owner stops reads no more.
  - Answers that cannot be blanked (files, terminals, recordings, clips, gallery images,
    sockets, the vocabulary mined from conversations) are given where the read names only
    agents this reader may read: `/agent-file` and `/agent-files` and `/stt/stream` by their
    `session`, `/terminal/<session>`, `/clips/<n>/…` by the agent whose speech the clip is,
    `/media/<asset>` by the chat the image was shown in. Where the read names no agent the
    reader may read, or the route cannot say whose words it serves (`/dirs`,
    `/server-terminal`, `/audio/<name>`, `/media/`, `/transcription-audio`,
    `/calls/ring/live`, `/oracle/v2`, a clip still being made), it is refused while the Host
    holds a bound agent this reader may not read. `/past-sessions`, `/vocab/*`,
    `/dashboards*`, `/widgets*`, `/modules*` and `/proactive-audit` leave out that agent's
    rows instead (`agent_expanded_capabilities`, Host 319; before, they were refused too).
    A read of words that names readable agents and answers other than JSON (an artifact's
    page) is given; one that names none is refused the same way. A route the Host has not
    classed is treated as one that cannot say whose words it serves.
  - The agents' own tools ask the same: `clarp-goal`/`clarp-agent-tasks` about it, and
    `clarp-agent-artifacts list|wait|form-events|history|report-history|attention` about it, exit
    77 with `bound_conversation`; JSON a tool prints is blanked as above.
  - A message it sends to such an agent (`clarp-admin prompt`, a request's reply, a helper's
    report) arrives as "<name> sent you a message. Its words are withheld: …", and the send
    answers `words_withheld: true`. A delayed prompt it schedules (`--delay`) for another agent
    goes out under its name when it is sent, whatever `--from` says; one to itself on this
    Host keeps its `--origin` (with `--server` it goes out under its name, and is refused). `clarp-admin prompt --server` from
    it (or naming it as the sender) is refused (409 `bound_conversation`).
  - `POST /agent-provider` takes `add_readers` and `remove_readers` (lists of sessions or
    ids) and answers `readers` (sessions). From the owner the change is made at once. From
    an agent (its turn), `add_readers` makes one decision card per agent, in the asking
    agent's chat ("Let X read B's conversation?"), listed in the answer as
    `asked: [{reader, artifact_id, decision_id}]`. An agent's `remove_readers` is 403
    `owner_only`; an agent asking a reader of an agent that is not bound is 409 `not_bound`.
  - Its binding is its owner's. On `POST /agent-provider`, a change of a bound agent's
    `codex_home`, `codex_provider` (letting it go included) or `cloud_speech` asked by
    anyone but the owner is not made: a card in the asking agent's chat ("Unbind B from its
    provider?" or "Change B's provider?") is listed under `asked` as
    `{binding, artifact_id, decision_id}`. A caller with no turn to ask from is 403
    `owner_only`. The owner's own call changes it at once. `POST /agents` that starts a
    bound agent again in place (`replace_sid`) with another binding is 409 `own_provider`
    for anyone but the owner.
  - The cards: the Host keeps what each card asks under the decision's id, never on the
    card, and acts only on a card it keeps such a question for: a card an agent made itself
    with a payload or reference of its choosing changes nothing. It acts once, when the
    owner's answer changes the card (a resolve sent again does nothing), and only on his
    own tap in an app: a yes given on his behalf by any agent (`on_behalf_session`,
    the front desk included) is `403 owner_only`. Asking the same question again answers the card
    that still waits; once that card is answered or gone, a new one is made.
    `clarp-admin agent provider --session B --reader X[,Y] | --no-reader X` is the tool.
  - Not covered:
    - Anything run with the administrator's token and no `X-Clarp-Turn` reads as the owner.
      That includes every agent tool run outside a turn (the tool shim falls back to the
      installed file's administrator token: a timer, a delayed prompt as it is sent, a
      durable background job, a subprocess without the turn's environment), and the scripts
      of the `clarp-agent-admin` and `clarp-adopt` skills, which read `[server].auth_token`
      and present no turn. Such a run reads a bound agent and may rebind it as the owner.
    - An agent on the same machine that reads the Host's configuration (its administrator
      token) or the agent's files.
    - A Python peer Host, which sends no `X-Clarp-Peer` on its reads and is answered as a
      paired device.
    - On Rust Host contract 216, goal, decision and artifact changes using the tool token
      check that the agent may read the target's words before returning its document.
      Queue controls using that token require a signed turn and apply the same bound
      privacy rule when resolving the target. A Stop or queue action from an agent
      keeps its verified identity. Voice writes require a signed turn for the tool
      token and check the target agent again when applying the change. Signed agents
      edit the shared persona catalog under its existing contact and built-in rules.
- `POST /agent-helper-state` — `{"session", "state": "done"|"failed"|"running",
  "by"?}` marks a helper. `by` is the marking agent and must be the helper's
  parent; without it the mark is the user's. An agent-origin `/send` from a
  helper to its parent moves it to `reported` on its own, and one from the
  parent back to a reported helper returns it to `running`.
- `POST /agent-notes` — `{"session", "text", "note_id"?}` (`clarp-admin
  tell-user`): an agent's note to the user, written into its own chat as a
  row of its running turn (see Provenance: a note). Accepted only from that
  agent's own running turn, proven by its turn token (`X-Clarp-Turn`): a call
  without one answers 403 for every caller (a device, a peer Host, the Host's
  own token), so does another agent's token, and a call outside a running turn
  answers 409. `note_id` (up to 64 of
  `a-z0-9-_`) makes a retry answer the same note. Answers `{"ok", "session",
  "message_id", "trace_id", "created", "notified", "reason"}`. At most 8000
  characters (413); a note with no words answers 400.
- `GET /coordination-settings` → `{"coordination_visibility": "show" | "hide"}`, and
  `POST /coordination-settings` `{"coordination_visibility"}` (a full device): the Host's
  choice whether coordination between agents is shown, default `hide` (out of the way unless
  the user asks for it; earlier releases defaulted to `show`; a stored choice is kept). A string that may
  gain values. `POST /agent-coordination` `{"session", "visibility": "show" | "hide" |
  "default"}`: one chat's own choice (`default` follows the Host, except in a helper's own
  chat on a Rust Host, where it is `show`: every turn of a helper is started by another
  agent, so under `hide` its chat would be empty); it answers
  `{"ok", "session", "coordination_visibility", "coordination_override"}`. Each change is
  written, then an `agent-roster` event (`kind: coordination-changed`) carries the new
  effective value. An event without `session` is the Host's value, which a helper's own chat
  without a choice of its own does not follow: on a Rust Host each such chat is told its own
  value in an event with its `session` right after. The next snapshot's agent rows carry it too
  (`coordination_visibility`, the effective value, and `coordination_override`, the chat's
  own choice or null). A change writes nothing to any conversation. An agent may make both
  changes, and the Host's log names it; the chat of a private agent it may not read answers
  `403 bound_conversation`. The commands are `pod-admin coordination show [--session S]`,
  `coordination set show|hide` for the Host and `coordination set show|hide|default
  --session S` for one chat.
- `GET /agent-helper-state?session=` — `{"agent_id", "session", "role",
  "parent_agent_id", "helper_state", "helper_completed_at", "archived_at"}`
  for one agent, so a watcher can poll without the snapshot. The Rust Host
  includes `backend` with feature `helper_state_backend` (contract 152).
- `DELETE /agents/<session>` — release the agent (soft delete).
- `POST /agent-mute`, `/agent-snooze`, `/agent-archive`, `/agent-heartbeat`,
  `/agent-voice` — per-agent toggles: `{"session", "<flag>": bool}`.
- On Rust Hosts with `agent_api_status`, a mute or archive change emits
  `agent-roster` with `kind: "mute-changed"` or `"archive-changed"` and the session.
  With `archive_by_anyone` (contract 200) `archive-changed` adds `archived` and, while
  the agent is away, `archived_by`; see below.
  The resulting state and the agent's creation time (`created_at`, epoch milliseconds)
  are available in `GET /agents/snapshot`. A nonexistent explicit working directory in
  `POST /agents` is refused with 400 `cwd_not_found`. Model options report
  `authenticated` when `GET /backend-auth` can establish whether the harness is signed in.
- `GET /past-sessions?backend=&cwd=` (full scope) — resumable backend conversations for
  the start dialog.
- `GET /agent-model-options` — the backend catalogue. `providers.<id>` is
  everything a chooser needs for one CLI: `label`, `detail`, `badge` (a
  bundled mark name), `symbol` (icon fallback), `brand` (`field_top`,
  `field_bottom`, `tint_dark`, `tint_light` as `#rrggbb`), `sort_index`,
  `hidden`, `installed`, the capability flags `supports_fork`,
  `supports_resume`, `supports_steer`, `supports_compact`, `supports_mcp`,
  `supports_routing`, `supports_auth`, `supports_usage`, `login_kind`
  (`none` | `device_code` | `cli` | `api_key`), `effort_ui` (`picker` |
  `hidden` | `folded_into_model`) with `effort_help`, and `models[]` with
  `id`, `label`, `default_effort`, `supported_efforts`, and provenance.
  Clients render this list rather than a bundled enum: cards are the
  installed, unhidden rows (plus the backend an existing agent runs on),
  and every Fork / Resume / Compact / MCP control follows its flag. A flag
  the Host does not send means the client's old default, never "no".
  A row with `runs_through` (DeepSeek's `opencode`) is another card of that row's program and
  sign-in. On a Rust Host with feature `backend_agy_acp` (contract 165) the list has `agy-acp`,
  "Antigravity (ACP)": `agy` driven over the Agent Client Protocol, `runs_through` `agy`, with
  `agy`'s models and sign-in. An agent can be made on it or moved to and from it like any
  backend. `supports_steer` is false, as for Claude: with feature `agy_acp_steering`
  (contract 168) a message sent while its turn runs is read into that turn all the same (see
  [Send a message](#4-send-a-message-post-send)); without it, it waits for the next turn.
- `GET /voices?for=<session>` — voice catalogue with availability.
- `GET /dirs?path=` — directory completion for the start dialog. Answers `{"base", "matches"}`: a path that
  ends in a slash lists the visible directories inside it (absolute paths only); any other path completes its last
  name in its parent. At most 20 matches. A directory that is not there answers no matches.
- `POST /clog` — batched client diagnostics `{"events":[{"event","detail","level","trace_id","clip_id"}]}`.
  With `client_events_kept` (Rust Host contract 146), a bounded store accepts the batch
  regardless of diagnostics settings and answers `{ok,captured,kept,full_capture}`.
  `captured` confirms persistence to the bounded store. `kept` counts the events it took.
  `full_capture` indicates that diagnostics also captured events from the batch.
  Errors, crashes, exceptions, faults, fatal events and hangs keep the preceding 30 minutes
  from their device and stay up to seven days. Ordinary events expire after 30 minutes.
  Capacity is 50,000 events or 50 MiB in total and 20,000 events or 20 MiB per device.
  Oldest events leave first. Details are redacted and capped at 4 KiB. `POST /crash` adds a
  `metrickit_report` row with its counts and file name.
- `GET /client-log?device=&since=&level=&event=&limit=` — full device access required.
  `since` accepts a duration such as `30m` or epoch milliseconds. `level=error` includes
  fault, critical and fatal. `level=warning` also includes warn. The newest matching
  events are returned oldest first in `{events,count}`. Limit defaults to 200 and
  cannot exceed 5,000. `clarp-admin client-log` reads them as JSON lines.

### One agent's change in its roster event, and one agent's row (features `roster_fields` and `agent_row`, Rust Host contracts 182 and 183)

An `agent-roster` event that names one agent once said only `{type, kind, session}`, and an app
read the whole snapshot for it (issue 809). On a Rust Host that lists these features:

- **`roster_fields` (contract 182).** An event of these kinds carries `agent_id` and `fields`:
  the fields of the agent's snapshot row its change moved, with their values as that row has
  them when the event is numbered. Patch the row and read nothing.
  - `helper-state`: `fields` `helper_state`, `archived_at`; and `parent`, the maker's
    `{session, agent_id, fields}` with `fields` `child_count`, `running_children`,
    `background_jobs`, `latest_state` and `status_text` (the maker's line names its helpers
    while it has nothing of its own to say). Patch both rows. A helper whose maker the Host no
    longer has carries no `parent`.
  - `mute-changed`: `muted`.
  - `chat_view`: `chat_view` (the same value as the event's `chat_view`).
  - `agent-transit` as a change of backend begins: `transit`. The event at its end (`done` or
    `failed`) carries no `fields`: the agent's backend, model and what follows from them
    changed; read the row.
  - `transcript-updated` (not a roster event) carries `head_revision` and `conversation_id` as
    the agent's row has them when the event is sent. A client whose cache holds that
    conversation at that revision or later drops the event and reads nothing; otherwise it
    fetches the delta as before. A change that comes while the Host holds the event back (it
    sends at most about four a second for an agent) is in the next one.
  An event of these kinds without `fields` (an agent the Host no longer has, or an older Host)
  is read as before. The values are made by the code that makes the snapshot's rows, so a
  patched row equals a fresh read.
- **`agent_row` (contract 183).** `GET /agents/{session}` answers one agent's row (or a
  janitor's), exactly as `GET /agents/snapshot` has it, put away or not: about 3 kB in place of
  the whole list. A session the Host does not have is 404 `{"error": "agent_not_found",
  "message"}`. A limited device is refused it (403), as it is every route its scope does not
  list: it reads the snapshot. Read it, in place of the
  snapshot, for an event of these kinds, whose change stays in that agent's row:
  `portrait-selected`, `agent-moved`, `stale-work`, `coordination-changed` with a `session`,
  `agent-transit` without `fields`, and a carried kind about a row the app does not hold (one
  put away that `include_archived=0` left out).
- **The snapshot is read** for every other kind (`created`, `forked`, `relaunched`, `deleted`,
  `archive-changed`, `agent-renamed`, `contact-assigned`, `voice-changed`, `voice-profile`,
  `backend-quota`, `schedules-changed`, the personas' and janitors' kinds) and for the reconnect nudge: their change
  reaches other rows or the snapshot's head (a maker's counts, its helpers' states, the voices
  shared, the names in `roster`, `archived_count`).
- **Bound privacy (feature `bound_privacy`).** A reader who may not read an agent's words is
  given its event and its row as the snapshot gives that reader its row: names, states, numbers
  and times kept, words blank, `words_withheld: true`. The event and its `parent` are each
  judged by their own `session`, frame by frame as the stream is sent. `head_revision` and
  `conversation_id` on `transcript-updated` are a number and an id, which such a reader's
  snapshot row has too. A maker's `status_text` names a working helper bound otherwise than the maker (one
  that some reader of the maker may not read) by its session alone, never with its line
  (issue 819), so neither the maker's row nor `parent.fields` carries that helper's words. `GET /agents/{session}`
  of such an agent answers 200 with that row, never 403.

### How far a Host's start has come (feature `host_start_readiness`, Rust Host contract 210)

A release stops one Host and starts the next (issue 935). The next Host answers from the first
moment of its start, and holds what it cannot answer yet until it can: a request is never refused
for being early, and none is answered with what the start has not yet recovered.

- `GET /server-info` and `GET /host/start` answer at once.
- Every agent is read from what its log committed before its own thread opens it, on a
  connection that writes nothing (Rust Host since issue 935's early reads; no new field). Until it
  is open, its row, `GET /log` and `GET /live` are answered from that reading: the conversation,
  its revisions and the running turn (its id, start and the tools it showed) as the Host before
  left them, with no reply that was shown and not stored. An agent whose log cannot be read so
  answers once it is open. What its opening then finds otherwise (a turn that ended while the
  Hosts changed, rows it wrote) is told as any change is: `agent-state` and `transcript-updated`.
- A plain `POST /send` of the owner's in a chat to an agent that is still being opened is first
  checked against what the agent's log committed, as its send checks it: a message the log has
  already is answered as had, a `trace_id` named by the caller that another message has is
  refused `409` as always. It is then kept on disk (`accepted.db`, apart from the agent's log)
  and answered as soon as it is kept, with its `trace_id` and, as the agent's log stood,
  `queued` and `queue_depth` (no `while_busy`: that is decided when the agent takes it). The
  same `client_msg_id` sent again is kept once. The agent takes what was kept for it, in order,
  through its ordinary send before anything else of its mailbox, and lets it go once its log
  has it (one its log has already is had once); if its send answers anything else, it stays
  kept and the agent is not opened. Until then each kept send is shown where the agent's send
  will put it: the first one kept for an agent that was idle (no turn, nothing waiting, the
  mailbox not held) is the newest row of its `GET /log` (its revision above the committed head
  and below what the opening writes, a `transcript-updated` saying so); every other one is in
  its `GET /turn-queue` (answered from the start, with `status: queued`) and is told as
  `queue-updated` with `joined`, behind what waited already. Its turn starts once the agent is
  open. Every other send (in a call, an agent's, the Host's own) waits in the agent's mailbox
  until it is open. A send that belongs to a call (`call_id`, `call_opening`) waits until the
  start is done: the calls are recovered last.
- `GET /agents/snapshot` answers once every agent's row is its own (read or open) and the Host's
  own janitors are installed: no row stands for an agent that is neither.
- `GET /events` answers at once, with the same replay, resync and `Last-Event-ID` rules as after a
  start. A call's ring (`agent-ring`) on it waits until the start has recovered the calls, and
  holds what comes after it on that stream in order, never the stream's answer or what came
  before it: it is shown to whom the recovered calls say.
- Every other route answers once the whole start is done (the gallery, portraits, janitors and
  calls recovered).

`GET /host/start` (the owner's token) says, beside its counts, which run of the Host answers and
how far its start has come; both fields are always there together:

```json
{"instance": "019a6e2f3b10", "stage": "agents", "agents": 664, "opening": 0, "broken": 0,
 "left_out": {}, "not_run": {}, "judged_when_read": true}
```

`stage` is `starting` (the Host answers its liveness, and the roster once every row is its
own), `agents` (every agent is open) or
`started` (the start is done). `instance` is the run, as `GET /live` names it `epoch`: a new run
is a new Host. `install-host` holds an install or rollback good only once the run that answered
first says `started`; another run answering in between is a start that failed. A Host before
contract 210 answers nothing until its start is done and says neither field: its answer is its
start done.

Where `clarp-host.socket` holds the Host's port (install-host since issue 935), the listener
survives a restart: a connection made while one Host stops and the next starts waits in the
socket's queue and is answered by the next Host, never refused. An open event stream still ends
when its Host stops (its last frame `host-updating`) and is reconnected by the app, with the
`Last-Event-ID` of the last frame it read.

Event numbers do not repeat across runs of a Host while its disk accepts their reservation: each
run reserves its numbers on disk before it gives any out, above every number an earlier run may
have given out, whether that run stopped, failed to record its stop or crashed. A stream resumed
with an earlier run's number is then always told it missed something (`agent-roster` with
`resync`, `truncated` on `compact=1`) and reads the snapshot again. Where the disk refuses the
reservation, or the file that holds it is there and cannot be read (it is then kept as it is), the
Host says so once in its journal and numbers its events unreserved: the run after it, whether it
follows a planned restart or a crash, may give out some of those numbers again.

### Whether an agent can answer now (feature `agent_availability`, Rust Host contract 206)

Every agent row of `GET /agents/snapshot` and `GET /agents/{session}` carries `availability`
(issue 918), so an app can show one calm line with the reason and the expected wait. What
follows is the meaning from Rust Host contract 213 (`contract.host`; no feature of its own): the
line says only what keeps the user waiting. On a Host with `agent_availability` below 213,
`busy` ("Busy · N messages ahead of you", or "Busy") is any running turn, `queue_ahead` is
`queued_turn_count`, and a turn's first start is `restarting`.

```json
"availability": {
  "state": "busy",
  "text": "Compacting · 2 messages ahead of you",
  "since_ms": 1795670000000,
  "back_at_ms": null,
  "queue_ahead": 2,
  "last_alive_ms": 1795670004000
}
```

- `state`, one at a time, in this order of precedence:
  - `usage_limit`: no account can take the agent's turn now. The pool may hold a turn before
    its backend launches. A turn also waits here when it has an account failure and no other
    seat would take it, or when the agent is idle and its row's `backend_quota` says `exhausted`; or its
    last turn ended failed with kind `usage_limit` (any tool) and no other seat would take the
    next (shown for up to five hours when no reset is known; the next turn tells again).
  - `switching_account`: its turn waits while the Host moves its tool to another account, after a
    usage limit or after a sign-in that ran out; or its last turn was refused for a usage limit
    and another seat takes the next (shown for two minutes).
  - `restarting`: its process is starting again after an attempt failed (or waits to), or the
    agent is reopening after a Host restart. A turn's first start is ordinary work: `ok`.
  - `unresponsive`: a running turn has shown no sign of life (output, a tool event, or the
    process starting) for 180 s.
  - `busy`: a message the user sends now, as the apps send it (words, with the Host's
    `while_busy` setting, feature `send_while_busy`), can neither be read into the running turn
    nor take its place, and waits for it (`turn_not_cuttable`): the tool's compaction, its
    summary for a move to another backend, or a Codex native goal's own turn, where that turn
    does not take the user's words now; or a move to another backend holds the queue.
  - `ok`: it can answer now. That includes a turn at work, whoever it is for, that such a
    message is read into or takes the place of (issue 839, `send_while_busy`; a turn whose tool
    takes no words is stopped for it under `steer` and `take_over`): ordinary work, shown by
    the chat's preview and activity, not here. Under `after_turn` the message waits for the
    turn because the user chose that order: still `ok`. A `POST /send` without `while_busy`
    keeps its admission: behind the user's own turn whose tool takes no words it queues (the
    user can still take it over from the queue), which `availability` does not describe.
- `text`: the Host's line without the time part, the same in every app: `usage_limit` "Usage
  limit", or "Waiting for account" when the pool holds a launch without a known cause;
  `switching_account` "Switching account (usage limit)" or "Switching account (sign-in)";
  `restarting` "Restarting"; `unresponsive` "Not responding"; `busy` what the message waits for,
  "Compacting", "Moving to another backend" or "Working on its goal", followed by " · N messages
  ahead of you" (" · 1 message ahead of you") when `queue_ahead` is not 0; `ok` "" (show
  nothing). There is no generic "Busy". The app adds the time part: from `back_at_ms` ("· back in ~20 s", "· back at 14:05")
  or, in `unresponsive`, from `last_alive_ms` ("· last sign of life 4 min ago").
- `since_ms`: when this state began. `back_at_ms`: when the Host expects the agent to answer
  again, or `null` when it cannot tell (a usage limit's reset; for a process start, the median of
  that tool's last starts on this Host, else 20 s after the start). Both are the Host's clock in
  epoch ms: count with the offset to the Host's clock, so a value never goes stale.
- `queue_ahead`: the waiting messages the Host takes before a message the user sends now: the
  user's own earlier ones, a front desk's relay of the user's word, a card the user answered, a
  take-over (feature `queue_user_first`), less those a Stop holds or the running turn reads in.
  Other agents' messages and automation wait behind the user's word and are not counted, so this
  is not `queued_turn_count`. It is 0 in `ok`, where nothing keeps the user waiting.
- `last_alive_ms`: the running turn's last sign of life, set in `busy` (while a turn runs) and
  `unresponsive`, else `null`.

**Live.** An `agent-roster` event of kind `availability` carries `session`, `agent_id` and
`fields: {"availability": {...}}` whenever `state`, `text`, `back_at_ms` or `queue_ahead` changes,
never for a sign of life alone. Patch the row as for other `fields` (`roster_fields`). The Host
looks at an agent as soon as its status or queue moves, or whether the running turn takes the
user's words now changes, at every agent when the `while_busy` setting changes, and at every agent every 15 s (a turn that
fell silent, an account that changed). Snapshot rows and roster events use the same cached quota observation. A new observation
wakes the roster watcher.

**A Host that stops.** Just before the Host stops (SIGTERM: an update or an install), every event
stream is sent one last frame and then ends:

```json
{"type": "host-updating", "text": "Host updating", "since_ms": 1795670000000, "back_at_ms": 1795670045000}
```

It has no `event_id`. `back_at_ms` is the Host's own last measured restart (from the stop to
listening again), else 45 s. Until the app has reconnected and read the snapshot, show "Host
updating · back in ~40 s" on every agent of that Host. A snapshot never says the Host is updating:
when it answers, it is up.

An older Host sends no `availability` and no `host-updating`: show nothing new.

### The sync algorithm

A client that follows these steps never shows a duplicated, missing, or
stale message:

```
on agent-roster with fields (feature roster_fields):
    patch the row of session with fields; patch the row of parent.session with parent.fields
on agent-roster of a one-row kind (feature agent_row), or of a carried kind for a row not held:
    row = GET /agents/{session}; replace that row (404: drop it)
on start / reconnect / any other agent-roster:
    snapshot = GET /agents/snapshot
    for each agent with a cached chat:
        if cached.conversation_id != agent.conversation_id: drop cache
        else if cached.revision < agent.head_revision: fetch delta

open chat(session):
    if no cache: GET /log?session&limit=100  → store turns, latest_revision, conversation_id, has_more
    else: fetch delta

fetch delta(session):
    r = GET /log?session&after_revision=<cursor>
    if r.replace_required or r.conversation_id != cached.conversation_id: reload tail
    else: upsert r.turns by id; cursor = r.latest_revision; if r.has_more: fetch delta again

on transcript-updated(session): if it names head_revision and conversation_id and the cache
    holds that conversation at that revision or later: nothing; else debounce ~100 ms, then fetch delta(session)
on agent-roster created or reset for a cached session: drop cache, reload
    (a relaunch or a conversation fork keeps conversation_id: fetch delta)

send(text):
    id = new uuid
    show turn {id: "u-"+id, role: user, text, optimistic: true}
    POST /send {client_msg_id: id, …}
    delivered when a /log response contains id "u-"+id
```

One fetch per session at a time. If a wake-up arrives while a fetch is in
flight, run one more fetch after it completes rather than starting a second.


### OpenCode provider usage

With feature `opencode_provider_usage` (Host contract 215), the administrator and
full paired devices also receive `opencode_provider_usage` from `GET /backend-usage`.
The older response keeps its existing schema. The new object contains
`source: "clarp-turn-accounting"`, `providers` keyed by OpenCode provider ID, and
`unattributed` local windows or null. OpenCode and the DeepSeek card share this
accounting because both run through OpenCode.

Each provider has `local` and `remote`. Local windows are named `five_hour` and
`seven_day` and carry `turns`, `window_minutes`, `tokens_in`, `tokens_out` and
`cost_usd`. Null amounts mean the tool supplied no amount for that window.
The amounts sum the measurements OpenCode supplied for completed steps on this Host.
A turn can contribute to more than one provider. A step without explicit
provider attribution and older unsplit tallies go into `unattributed`.

The remote `status` is `available`, `unavailable`, `unsupported` or `disabled`.
An available OpenRouter reading has `source: "openrouter_key"`, an ISO
`observed_at` and nullable `usage_monthly_usd`, `key_limit_usd`,
`key_limit_remaining_usd` and `key_limit_reset`. These amounts describe the
configured inference key. The reset period may be `daily`, `weekly` or
`monthly`. Wallet credits are separate.

The Host reads its saved OpenCode inference credential for the stock OpenRouter
provider, or its OPENROUTER_API_KEY when there is no saved entry. The Host reads
the key metadata when its existing `--ask-usage` option is on.
Results and failures are cached by credential for five minutes, including on
`?refresh=1`. Fireworks is unavailable and Hugging Face has no supported remote
reading for ordinary inference credentials. Local totals can still be shown
for either. Limited access and older Hosts omit the new object.

## Extension surfaces

These are the routes only the native app uses today. A new client may adopt
any subset. Payload shapes are documented with the Host's handlers in
`server-rs/crates/clarp-host/src`. The last column names the module of the
retired Python Host each surface came from, kept as a record.

| Surface | Routes | Server module |
|---|---|---|
| Device pairing | `GET /pairing/identity`, `POST /pairing/issue`, `POST /pairing/exchange`, `GET /paired-devices`, `POST /paired-devices/confirm`, `POST /paired-devices/revoke`, `GET /devices`, `GET /server-info` | `device_pairing.py`, `server_identity.py` |
| Push notifications | `POST /devices` (APNs token, or an Android FCM token with `"platform": "android", "provider": "fcm"`: [push-android.md](push-android.md); an FCM registration may declare `"supported_conversation_modes": ["agent_live_v1"]`, which makes the phone Live-capable for `POST /calls/live` and Live rings, feature `agent_live_fcm`: [Live calls](push-android.md#live-calls-feature-agent_live_fcm-host-contract-94)), `DELETE /devices`, `GET /devices/push-tokens` ([unregistering](push-android.md#unregistering-and-revocation)), `POST`/`DELETE /devices/live-activity` (an ActivityKit token; or `"platform": "fcm"`, the agents-working summary for an Android phone, feature `live_activity_fcm`: [agents working](push-android.md#agents-working-feature-live_activity_fcm-host-contract-95)), `GET /notification-avatars/…`, `/attention` | `apns.py`, `fcm.py`, `user_notifications.py` |
| Harness sign-in and usage | `/backend-auth` (`?harnesses=all` lists every harness), `/backend-auth/login`, `/backend-auth/login-code`, `/backend-auth/logout`, `/backend-usage` | `backend_auth.py`, `backend_usage.py` |
| Hotseat account status (read-only snapshot, `accounts_hotseat`) | `/hotseat/status` | `hotseat_status.py` |
| Model providers inside a harness (OpenCode, DeepSeek card) | `GET /harness-providers?harness=`, `GET /harness-providers/models?harness=&provider=`, `POST /harness-providers/login` (`key`, or `method` for OpenCode's own device/OAuth flow), `/harness-providers/login-code`, `/harness-providers/logout`; full-device scope; keys go to OpenCode's own `auth.json` and are never returned (see `docs/compatibility.md` row 75) | `harness_providers.py` |
| Files and media | `POST /upload` (headers `X-Session`, `X-File-Name`, `X-Upload-ID`), `/media`, `/media/<id>/favorite`, `DELETE /media/<id>`, `/media/delete`, `/media/deleted`, `/agent-files`, `/agent-file` | `upload_results.py`, `media_store.py`, `agent_files.py` |
| Artifacts and decisions | `/artifacts`, `/artifacts/<id>`, `/decisions`, `/decisions/<id>/resolve`, `/task-plan` | `artifacts.py`, `task_plans.py` |
| Portraits and personas | `/agent-portraits`, `/agent-portrait-generation`, `/agent-profile`, `/personas`, `/personas/update`, `/personas/restore`, `/personalities/settings`, `/avatar-settings` | `agent_portraits.py`, `portrait_generation.py`, `personas.py`, `model_avatars.py` |
| Autonomy | `/heartbeat/settings`, `/agent-heartbeat/status`, `/automation-settings`, `/herald/settings`, `/orchestrator/settings`, `/orchestrator/route-delegation` | `heartbeat.py`, `herald.py`, `orchestrator.py` |
| Transcription | `/transcription-capabilities`, `/transcription-guidance`, `/transcription-models/install`, `/transcription-models/remove` | `transcription_models.py`, `vocab.py` |
| Voice providers | `/tts/providers`, `/voice-catalog`, `/voice-preview`, `/cartesia-voices`, `/cartesia-voice-preview` | `voice_catalog.py` |
| Background jobs and updates | `/background-jobs`, `GET /background-jobs/<job_id>` (see below), `DELETE /background-jobs/<job_id>` (cancel), `/server-update`, `/status`, `/compact`, `/managed-skills`, `/diagnostics/settings` | `background_jobs.py`, `server_update.py`, `managed_skills.py` |
| Location and calendar | `/location`, `/location/request`, `/calendar/request`, `/calendar/response` | `location.py`, `calendar_request.py` |
| Prompt history | `/identity/prompt-history` | `prompt_history.py` |
| Voice timeline | `POST /voice-events`, `GET /voice-events`, `GET /voice-events/utterances`; `/transcribe` headers `X-Utterance-ID`, `X-Client-Ts` | `voice_events.py`, `audio_metrics.py`, `docs/voice-tracing.md` |
| Voice barge-in arbiter | `POST /voice/barge-in-arbiter` (feature `voice_barge_in_arbiter`, Rust Host contract 288) | `server-rs/crates/clarp-host/src/voice/barge_in_arbiter.rs` |
| Diagnostics | `/crash` (MetricKit), `/diagnostics/health` | `ios_diagnostics.py`, `health.py` |
| Tool explanations | `POST /tool-explanations`, `GET /tool-explanations/stats` (see below) | `tool_explanations.py`, `tool_explanation_learning.py`, `docs/tool-explanations.md` |

### Saving a voice provider: `POST /tts/providers`

`{"provider", "fallback", "voice"}` saves the choice and answers the provider
status plus `restart_scheduled`. Every provider but Cartesia needs a Host
restart; the Host restarts its own service half a second after the answer.

Only the installed Host does that (Host contract 99). Any other Host still saves, and answers
`restart_scheduled: false` with
`restart_refusal: {"reason": "not_in_unit" | "no_definition" | "foreign_directories" | "disposable_host", "message": "…"}`.
`restart_refusal` is absent whenever a restart was scheduled or none was
needed. The same Hosts answer `POST /server-update` with
`409 {"ok": false, "message": "This Host is not the installed Clarp service: …"}`.

### Stateless voice barge-in arbitration: `POST /voice/barge-in-arbiter` (feature `voice_barge_in_arbiter`, Rust Host contract 288)

Requires full device access (or administrator). Enforces `bound_privacy` when `session` names a bound agent.

Decides how to handle a voice interruption after the client's local speaker-duck reflex, inheriting the named session's configured frontier model (when read-only capable) or the Host's `janitors/defaults` via stripped read-only `Backend::reads` (zero MCP/tool/skill cold boot). Empty or whitespace-only `user_utterance` returns `ignore_noise_and_resume` immediately (`model: "fast-path"`) without invoking a model.

Request JSON:
```json
{
  "session": "optional-session-slug",
  "interrupted_clip_text": "Exact text of the clip that was playing",
  "spoken_ratio": 0.45,
  "queued_clips": ["Optional queued follow-up clip text"],
  "user_utterance": "What the microphone captured",
  "in_active_call": true,
  "locale": "nb-NO"
}
```

Response JSON:
```json
{
  "action": "discard_and_pivot | resume_seamlessly | acknowledge_aside_and_continue | ignore_noise_and_resume",
  "aside_ack": "Optional short spoken acknowledgment (only for acknowledge_aside_and_continue)",
  "reason": "One concise sentence explaining why",
  "elapsed_ms": 420,
  "model": "gpt-5.4"
}
```

### Fluid calls: `call_mode` and `heard_playback` (feature `fluid_call_mode`, Rust Host contract 310)

In a call the user can talk in one of two ways. In ping-pong, the default, one speaks and then
the other. In a fluid call the user talks over the agent as people do: the client stops the
agent's speech at once, measures how far it got, and sends that with the user's words. Nobody
classifies the interruption: a client in a fluid call does not ask
`POST /voice/barge-in-arbiter`. The agent's own model sees what was heard and what was said, and
decides what to take up again.

`POST /send` takes two more optional fields:

```json
{
  "session": "theo", "text": "Yes, but use the staging server.",
  "call_mode": "fluid",
  "heard_playback": [
    {"clip_id": "811", "played_ms": 1400, "duration_ms": 1400, "completed": true},
    {"clip_id": "812", "played_ms": 3100, "duration_ms": 6200, "completed": false,
     "interrupted_at_ms": 1790000000000},
    {"clip_id": "813", "played_ms": 0, "completed": false}
  ]
}
```

- `call_mode` is `"ping_pong"` or `"fluid"`; absent or empty is `"ping_pong"`, and any other
  value is `400`. `heard_playback` is read only in a fluid call.
- `heard_playback` lists the clips that left the player or its queue since the user's last
  delivered message, the oldest first; the newest 32 are read. `played_ms` and `duration_ms` are
  in the clip's own time, whatever the playback speed. `duration_ms` is left out where the
  player never learned it, and `interrupted_at_ms` (epoch milliseconds) where the user's speech
  did not stop the clip.
- The Host knows every clip's words and joins them by `clip_id`, so none are sent. A clip that is
  not the agent's, or an entry that cannot be read, is left out and never fails the send. Later
  lines of the same turn that had not played are told as not played.
- **A fluid send stops what the agent is doing.** While a turn runs, the send takes it over as
  `while_busy: "take_over"` does ([What Send does while the agent works](#5-stop-post-stop)),
  whatever the owner's setting or the request's own `while_busy` says: the tool is interrupted at
  once and the new words run next, in the same conversation. The answer carries `while_busy:
  "take_over"`, or `"after_turn"` with its `fallback` where the turn cannot be cut. What the
  agent had yet to say is not spoken. The tool is told that its work was stopped there, and, when
  it had done nothing yet for the user's earlier words, those words and their clips again, since
  it may never have read them. Two sends that come while one turn is on its way out are answered
  as one. A turn that was not a person's leaves the agent its note to take it up again.
- The tool is also told how long the user waited: from the last fluid message reaching the Host to
  the first `play-start` of its answer (`POST /clips/ack`), and how much of the agent was heard
  after that; or, where nothing of an answer began to play, how long that has been so. An answer
  heard in a call that has since ended is reported by nobody, so nothing is told of it. The Host
  keeps these times in memory alone, so the first message after a restart tells none.
- The tool is given the list with the user's words, as provider-only context that is never part
  of the conversation. Where a clip was cut, the words heard are estimated from the share of it that played, to
  a whole word; without a length no split is claimed.
- A fluid send is answered aloud, whatever `synthesize_audio` says.

What the tool was told is kept in the [voice timeline](voice-tracing.md#fluid-calls).

### Live thinking in voice messages (`voice_message_thinking`, Host contract 370)

Calls and dictated chat messages share the read-only helper described below. As in calls
before this change, it runs on the agent's own model and effort when that tool supports
a read-only session, including Codex. The Live Agent model can stand in for a tool
without read-only support where the agent's provider rules permit it. The organization, gateway and device rules still apply.

`GET /call-thinking/settings` and the settings event retain the call fields. They add
`voice_message` with its own `mode` (initially `off`) and `agents`, and `recordings`
(the Live Agent enabled flag, null if unavailable). To change just dictation, POST
`{"scope":"voice_message","scoped_mode":"notes"}` or use `"off"`. Include `session` to
override, or set `scoped_mode` to null with a session to follow the default. For
`scope:"recordings"` the switch changes only the Live Agent. With it off, the listener
does no work. With it on again, the listener follows its own unchanged preference.
A phone also keeps its Recorder switch. Merely opening Settings changes nothing.
The scoped field keeps older Hosts from interpreting a write as a call setting.

For a dictated message the owner's app opens `POST /call-thinking/sessions` with
`{"session":"theo","scope":"voice_message"}` and no call ID. Each capture gets its own
ticket and sends its complete preview in `unsettled` with an increasing revision.
Send the ticket once in `call_thinking` with `POST /send`. It expires there, with no next
nonce. Each lookup or reading names the revision of the words it was based on.
`words_at_each_revision` gives the whole preview at those revisions. The agent can compare
it with the message as sent, including corrections and changes in spelling or wording.
On cancellation the app must DELETE the session. If the user edits the transcript by
hand before Send, the app must also end that lookup and send the edited message without
its ticket. The Host does not compare the sent text against earlier previews. A speech
recognizer revising its own words does not count as a user edit.

**What is saved in calls and voice messages.** When a send carries findings, the
agent's journal stores them with the message in `looked_up`. That includes the latest
preview and the words behind each lookup or reading. They can include words omitted
from the final transcript. An opening agent's accepted-message file can also hold that
data until admission. The agent's own tool can retain the prompt it receives. A model
reading alone or a receipt for an unfinished or failed lookup can also form a brief.
With no brief attached, the message carries no preview through this feature.
Cancelling before Send creates no message in the agent's journal. The session itself
expires after the same idle period as a call.

On iPhone a manual chat dictation supplies the same preview that the user sees.
The source depends on the live stream independently of the engine selected for a file.

- When live streaming is available and enabled, Gemini Transcribe Live 1 and
  ElevenLabs Scribe v3 Live both deliver complete previews via `/transcribe/live`.
  The phone uses `interim.text` and `segment.full_text`. The shorter `delta` or
  individual segment would lose words already spoken. A verified live final
  can supply the message without uploading the recording.
- Apple Dictation supplies accumulated speech recognition partials when selected
  on the phone, when streaming is unavailable or when the live connection fails.
  Selecting Apple also uses Apple recognition for the saved file.
- Local engines, adapters, Google Chirp and batch Gemini, ElevenLabs batch Scribe,
  Cartesia Ink, Deepgram Nova and OpenRouter file models provide no previews from
  the upload itself. While recording, the phone can still get the separate live
  stream or Apple preview above. Provider turn-taking in calls uses a separate path.
- If no words arrive before release, the helper has no lookup to do. The normal
  final transcription, review and delivery path runs without waiting for it.
  A preview alone does not authorize sending a message.

### A model that thinks along in a call: `/call-thinking` (feature `call_live_thinking`, Rust Host contract 339)

While the user is still speaking to an agent in a call, another model can follow the words and look
things up: files and Git history in the agent's folder, the agent's own conversation, and what runs
on the Host. It only reads. When the words are sent, what it found by then goes to the agent with
them. The send never waits for it, and without it the call is as before.

It is **off** until the owner switches it on. `GET /call-thinking/settings` answers
`{"mode": "off", "agents": {"theo": "notes"}}`: the setting for every agent, and the agents with one
of their own, by session. `POST` to it with `{"mode"}` sets the first, and with
`{"session", "mode"}` one agent's own, which goes first; `"mode": null` with a session has that agent
follow the others again. The modes:

- `off`: no model hears the words before the agent does.
- `notes`: what was found goes to the agent, which answers.
- `direct`: kept as the owner's choice, and run as `notes`. No Host lets the model answer in the
  agent's place yet.

Everything under `/call-thinking/sessions` is for the user's own app alone: the owner's token, or a
paired device of scope `full`, in a call of its own (`POST /calls` or a ring it answered). An agent,
another Host and a `limited` device get `403`, and a session of another device's is `404`.

**1. Open.** `POST /call-thinking/sessions` with `{"session": "theo", "call_id": "…"}`. `mode` may be
sent to ask for less than the setting, never for more.

```json
{"session_id": "…", "nonce": "…", "mode": "notes", "helper_available": true,
 "helper": {"backend": "claude", "model": "…", "effort": "…", "own_provider": false}}
```

`mode` is what runs. Where nobody thinks along, the answer is still `200`, with `session_id` and
`nonce` `null`, `helper_available: false` and the reason in `unavailable_reason`: it is switched off,
the agent's words are kept to a provider whose tool cannot be held to reading, or an organization
manages the Host. Go on with the call without it. A call the caller is not in with this agent is `404`. Opened
again for the same call and agent, it is the same session and the words begin anew under a new
`nonce`; opened for the app's next call with the agent, the one before ends.

**2. The words so far.** A `nonce` names what the user says until it is sent. `PUT
/call-thinking/sessions/{id}/words`:

```json
{"nonce": "…", "revision": 7, "unsettled": "and is the lamp",
 "segments": [{"seq": 0, "text": "What about the pier,"}]}
```

- `revision` is the client's own count, higher each time. `unsettled` is the whole of the end that may
  still change, and replaces the last one. `segments` are the settled pieces that are new or were
  written again, by `seq`; those sent before need not be sent again.
- The answer is `{"ok": true, "accepted", "revision", "nonce"}`. `accepted: false`: the same or newer
  words came before, and nothing changed.
- `409` with `error` and `nonce`: these words were sent already, or given up. Say the next under that `nonce`.
- `403`: the session never had this `nonce`. `404`: the session is over. Open another if the call goes on.

**3. Send.** `POST /send` takes `"call_thinking": {"session_id": "…", "nonce": "…"}`. The agent is
given, before the user's words and as material that is not the user's, what was looked up, what the
model made of it, and which words each finding was made for. The words may have changed since, and
the agent judges what still applies. The journal retains the attached brief as described
above. The chat and `GET /log` display the user's own words without the brief. What the agent's tool cannot take in one message is named there as left out.

The answer has `"call_thinking": {"session_id", "nonce", "brief_revision"}`: `nonce` is for the user's
next words, and `brief_revision` the `revision` that the agent was given findings for, left out where
it was given none. The same message sent again (the same `client_msg_id`) is given the same. An answer
without `call_thinking` means that the session is over: the message was sent without findings, and the client may open another.
A send is refused with `403`, before anything is done with it, where the session is another device's,
another agent's or another call's, or never had this `nonce`.

**What goes on.** `GET /call-thinking/sessions/{id}/timeline` answers what `call_thinking.changed`
says, with `nonce`, `helper` and `utterances`, the newest 20, the oldest first. Each has `revision`,
`segments`, `unsettled`, `thinking`, `sent_as` (the `client_msg_id` it was sent as, or `null`),
`checks` (each time the model was asked: `revision` and the fields of a recording's `checks`),
`receipts` (each thing looked up: `id`, `revision`, `kind`, `argument`, `status` of `running`,
`completed` or `failed`, `result`, `started_ms`, `finished_ms`) and `reading` (`revision`, `notes`,
`draft` and the receipts it rests on in `cite`).

**The end.** `DELETE /call-thinking/sessions/{id}` ends it and answers `{"ok": true}`. The Host ends
it too when the call is over, when nothing was heard from the app for ten minutes, when it is
switched off, and when the agent is no longer the one it was opened for: another model, folder,
provider or conversation. Active sessions end on restart. This does not erase briefs stored with sent messages.

### An agent's voice and hearing: `voice_profile` (feature `voice_profile`, Host contract 109)

Each agent row in `GET /agents/snapshot` that is not archived carries `voice_profile` (an
archived agent speaks to nobody; its row has none, in the snapshot and in `GET /agents/archived`
alike): what the agent is heard saying and how it hears, as the Host
resolves it. The Host computes it with the same functions that speak and transcribe, so a
client shows it and derives nothing from `voice_id`.

```json
"voice_profile": {
  "speech": {"provider": "cartesia", "provider_label": "Cartesia Sonic",
             "voice_id": "…", "voice_label": "Brooke", "origin": "own",
             "streaming": true, "silent_reason": null, "shared_with": 0},
  "hearing": {"engines": [{"id": "elevenlabs:scribe_v2", "provider": "elevenlabs",
                           "model": "scribe_v2", "label": "ElevenLabs Scribe v2"}],
              "engine_origin": "own", "device_may_override": false,
              "device_cloud_languages": null,
              "languages": ["no", "en"], "language_origin": "own",
              "configured_languages": ["no", "en"]}
}
```

- `speech.provider` is the provider the next clip is spoken with (a per-agent override
  and the configured fallback included), or `"none"`. `voice_id` is null when nothing is
  heard; `silent_reason` then says why. `voice_label`, `provider_label` and each engine's `label` are a real name or null, never
  an empty string; a client shows its own words for null.
- `speech.origin`: `own` (the agent's or its contact's own voice) or `default` (the
  provider's one default voice, the same for every agent without its own); null when nothing
  is heard (`voice_id` null, `silent_reason` given).
- `speech.voice_label` comes from the Host's own tables and a names file it fills in the
  background, never from a request: Cartesia's catalogue name and ElevenLabs' name for a voice
  in use (null until the Host has fetched them, and for a voice the provider does not know),
  ElevenLabs' built-in voices, Gemini voices in the voice picker's words (a prebuilt voice by
  its name, a Voice Design voice as `<Contact> (designed)`, the contact it is stored under in
  `[gemini_tts.voices]`; null for an id in no map), Google's and Deepgram's voice names.
- An archived agent has no `voice_profile`: not on its snapshot row, and not in the creation
  answer or a roster event about it.
- The rule the Host holds: no voice of its own =
  the provider's default voice where the provider has exactly one, silence (`no_voice`) where
  it has none; a migrated agent must not fall silent where it spoke before.
- `speech.shared_with`: how many other active agents speak with the same provider and
  voice (0: its own). Say it when it is not 0.
- `speech.streaming`: whether audio begins before the whole clip is made.
- `hearing.engines`: in the order they are tried, each only after the one before fails.
  `hearing.languages`: ISO codes the first engine is handed; empty means it detects the
  language itself (a multilingual local model, or ElevenLabs Scribe given a set).
- `hearing.engine_origin`, `hearing.language_origin`: `own` (this agent's setting) or
  `default` (the Host's).
- `hearing.configured_languages` (Host contract: next free at merge): the language set chosen
  for this agent, else the Host's default set, as ISO codes, whatever the first engine is
  handed. Show it as "listens for": an agent on ElevenLabs Scribe with `no,en` reads
  `languages: []` (Scribe detects) but `configured_languages: ["no","en"]`. `language_origin`
  says whose set it is (`own` or `default`), except when the first engine is a local model:
  then `languages` is the model's own and `language_origin` is `default`.
- `hearing.device_may_override`: the one rule for a client. When it is true (the engine
  is the Host's default), a phone that sends its own `X-Transcription-Model` is heard
  with that model instead; such a client shows its own setting.
- `hearing.device_cloud_languages` (null unless `device_may_override` is true): the codes a
  hosted engine chosen on the device is handed for this agent (its own set, else the Host's
  default). When the phone's own model applies, show the phone's engine, and with it these
  languages for a hosted engine, or for a local or adapter model the `languages` of that
  model's row in `GET /transcription-capabilities`; never this profile's `languages` beside
  the phone's engine. A local model chosen on the device ignores the agent's languages (its
  language is fixed when it loads: English for a `.en` model, detected otherwise), and a
  custom adapter is handed no language at all.
- `GET /transcription-capabilities` (and `GET /transcription-providers`): each hosted model
  row has `accepts_language_set`, whether it can be handed a set such as `no,en`. An engine
  that cannot refuses a recording for an agent with a set, so a client can warn before
  recording ("this model cannot hear this agent's languages").
- Hosted engines (Rust Host contract 302, features `transcription_scribe_v3` and
  `transcription_openrouter`): `elevenlabs:scribe_v3` beside `elevenlabs:scribe_v2`, and the
  provider `openrouter` with `openrouter:microsoft/mai-transcribe-2.5`,
  `openrouter:elevenlabs/scribe-v3` and `openrouter:mistralai/voxtral-mini-transcribe-3-1`.
  An OpenRouter engine is never handed a language (each detects it), so its `languages` in a
  profile are empty and it accepts a set. A client lists the rows it is given and needs no
  table of its own.
- Live engines (Rust Host contract 305, feature `live_transcription_scribe_v3`):
  `WS /transcribe/live` streams to `google:gemini-transcribe-live-1` or
  `elevenlabs:scribe_v3_live`. `GET /transcription-capabilities` and
  `GET /transcription-providers` add `live_streaming_engines` (each row `id`, `name`,
  `provider`, `available`: whether this Host has its key) and
  `live_streaming_engine_choice` (the owner's choice, `""` for the default) beside
  `live_streaming_engine`, the engine a stream goes to first: the choice where it is
  available, else Gemini, else Scribe. `POST /transcription-settings` (or
  `/transcription-providers`) takes `live_streaming_engine`, one of the two ids or `""` /
  `"auto"` for the default; any other value is a 400. When the first engine cannot open
  (refused key, quota, a socket closed during setup, a timeout), the stream opens with the
  other available one, audio sent before `ready` included; `ready` and `final` name the
  engine that heard it, and `interim`, `segment` and `final` keep their shape. Scribe takes
  PCM16 at 8, 16, 22.05, 24, 44.1 or 48 kHz (`sample_rate` of `start`); another rate goes
  to Gemini, or is refused with `unsupported_sample_rate` when Scribe is the only engine.
- What an engine is told to listen for (`POST /transcribe`, `WS /transcribe/live`,
  `/stt/stream`): one list a model curated in the background for the chat, sent as the model
  wrote it, cut only to what the engine accepts. The model is shown the chat, the folder, the
  names of the agents the user talks to and the words the user wrote down
  (`/transcription-guidance`, `/vocab/*`), and decides which of them belong. A chat that has no
  list yet, and a stream that names no chat, gets the list curated for the whole Host; words
  the user assigned to the agent come before that one. A Host where no model has made a list
  uses the words the user wrote down. The names of agents are never added by the Host. The chat
  of an agent bound to a provider of its own, or kept off cloud speech, is shown to no model
  for this.
- **`origin`, `engine_origin`, `language_origin` and `silent_reason` are open sets.** The
  documented values are `own` and `default` (a later Host adds `parent`), and for
  `silent_reason`: `no_voice` (no voice for the provider), `voice_unavailable` (the agent has a
  voice of its own the provider refuses, such as a Google voice off its list, or a Cartesia or
  ElevenLabs voice the provider has deleted (it answered 404 when the Host looked it up; the
  Host logs `voiceGone` once); with feature
  `voice_provider_maps`), `provider_off` (the Host speaks with no provider), `not_configured` (the provider
  has no credential or is refused) and, with feature `voice_pool`, `voiceless_role` (a role
  that is never heard: a Janitor).
  A client shows plain wording for a value it does not know; it never fails on one.

The snapshot head carries `voice_defaults` (the same `speech` and `hearing` shapes for an
agent not yet created: `speech.voice_id` is null and `speech.assignment` says how its voice
will be chosen: `pool` with feature `voice_pool`) and `voice_profile_version`, which changes whenever a
Host-wide input of any agent's profile changes.

Freshness: `voice_profile` is also in the `POST /agents` answer's `agent` and in the
`agent-roster` events `created`, `relaunched`, `forked`, `contact-assigned`,
`agent-renamed` and `voice-changed` (after `POST /agent-voice`). A change that can alter
every agent (`POST /tts/providers`, `POST /transcription-providers`, a configuration
edit) sends `agent-roster` with `kind` `voice-profile`: re-read the snapshot.

### A stored voice and its edits (feature `voice_provider_maps`; Host contract: next free at merge)

A stored `voice_id` (agent or contact) is a provider map, compact sorted JSON such as
`{"cartesia":"<uuid>","gemini":"Kore"}`; `{}` means no voice of its own. A bare value stored
before this release is still read as an ElevenLabs id; `clarp-admin voice migrate` brings
stored values to the map shape and writes only rows that sound the same under every provider.

- `POST /agent-voice` `{session, voice_id}` without `provider`: the id goes under the provider
  its form names (a uuid: Cartesia; a Chirp 3 HD name: Google; 20 letters and digits:
  ElevenLabs; otherwise ElevenLabs), merged into the agent's map. With `provider`, as before.
  Agents may share a voice: one another agent has is given too. `taken_by` in the catalogues
  only says who has it.
- `POST /personas/update` merges `voice_id` into the stored map per provider. Optional
  `base_voice_id`: the map the app last read. A provider whose incoming value equals the base
  keeps the stored value (another app may have changed it since); one in the base but not in
  the incoming map is removed. Without `base_voice_id` nothing is removed by its absence; an
  empty value for a provider removes it. Only the incoming value is read by its form: an edit
  never moves a stored value to another provider.
  The agent that goes by the persona's name, archived or not, changes with it (`personality`,
  `voice_id` per provider, `avatar_symbol` with the picture) wherever it still has what the
  persona had, and its tool is told from its next turn on in the same conversation. What the
  agent was given itself stays, and so does its name. An edit whose `personality` is missing or
  empty never takes an agent's away. An agent's edit leaves out a private agent that it may not
  read.

  Of a built-in contact the user's own version is kept beside the original (feature
  `built_in_contact_edit`, contract 355; before it, another name, voice or personality was `409`).
  What is empty stays. The contact says `original_name` while anything of it is changed, and
  `POST /personas/restore` `{name}` makes it the original again: `409` while another contact has
  the original's name. With `only_original: true` a change is `409` for all but a built-in contact
  that nobody has changed: so an app hands a version on without replacing another. A changed one
  also says `revision`, the same for the same content (feature `built_in_contact_revision`, contract
  368); an update or a restore with `if_revision` is `409` unless that is what stands there, so an
  app never replaces or takes back a version its user has not seen. A Host from before that says no
  `revision` and ignores `if_revision`. Of a built-in
  contact's change only the symbol and the picture reach an agent that is there already; one made
  under the contact's other name keeps all it has when the contact goes back.

### Agent tags (feature `agent_tags`, Rust Host contract 386)

Each agent keeps its own set of manual labels in its Host record. A roster row
(`/agents/snapshot`, `/agents/{session}` and the archive) includes `"tags":["Research","Work"]`
when nonempty. Missing means empty. Tags belong to the stable `agent_id` and travel with
the row on import. Renaming, relaunching, changing conversations, archiving and restoring
keep them. Creating an agent, including a branch or a helper, starts with none.

* `GET /agent-tags` returns `{"tags":["Work"],"agents":[{"session":"maya","agent_id":"…","name":"Maya","archived":false,"tags":["Work"]}]}`.
  The list includes readable tagged agents on this Host, including archived ones. It leaves
  out hidden system agents, janitors and copies known to have moved. An archived source
  may still appear after restart until its log opens and restores the move mark. Edit
  the active copy on the destination. `GET /agent-tags?tag=Work`
  filters the agents to those carrying that exact tag and leaves the list of names intact.
* `POST /agent-tags` accepts JSON. To add one membership, send
  `{"action":"add","tag":"Work","session":"maya","agent_id":"…"}`. To remove it use
  `"action":"remove"`. Include the observed stable ID on a profile edit to reject a
  replaced session. For a batch use `"sessions":["maya","eli"]` instead of `session`
  and omit `agent_id`. The whole batch commits together.
* `{"action":"rename","tag":"Work","to":"Projects"}` renames across all readable
  agents on this Host. Renaming into an existing tag merges memberships.
  `{"action":"delete","tag":"Work"}` removes that tag everywhere on this Host.
  Neither operation deletes any chat. No separate empty tag survives its last removal.
* The reply is `{"ok":true,"changed":2}`, counting agents changed. Repeating a change
  that is already in effect returns zero. An unknown session gives 404 and an ID mismatch
  or a moved session gives 409. Use the destination of a move. Tags are case-sensitive,
  trimmed, nonempty, single-line strings with no count limit. Use the names as returned.
* After a change, one `{"type":"agent-roster","kind":"agent-tags"}` announces the batch.
  Refresh the snapshot and any open tag list. There is no partial row patch. A client
  with several computers combines equal names into one chip and edits each affected
  Host separately. Report a partial failure and reload before retrying. The same name
  or session on another computer by itself does not identify an agent.

Clients use a single scrolling row after All and Unread. Offer only tags on visible
agent chats. An active tag shows exactly matching chats in normal order. Rooms and
person-to-person chats keep their existing All and Unread behavior. Archived chats
stay in Archive, with their tags available for management. Return to All if the
selected chip disappears. Older Hosts need no new requests.

### One agent's own profile (feature `agent_profile_edit`, Rust Host contract 350)

`GET /agent-profile?session=` answers `{session, agent_id, name, personality, voice_id,
avatar_url}`: how that agent speaks, and the picture of its own (`""` where it has none).
`POST /agent-profile` `{session, personality?, avatar_base64?}` changes that agent and no
contact, and answers the same. What is left out stays; an empty `personality` is the one of its
name. The picture becomes the one it wears, and the one it wore stays among its portraits. A
request that cannot be kept whole is refused and keeps nothing: `400` for a picture that is no
JPEG, PNG, GIF or WebP or is too large, and for a personality that is too long; `404` for an
agent this Host does not have.

### A working voice for every new agent and contact (feature `voice_pool`)

A new agent (`POST /agents`, an adopted session, an anonymous launch, an assigned or minted
contact, the first-install roster) and a new contact (`POST /personas`) end with a voice that
is heard under the Host's configured provider and under its configured fallback. The Host keeps
every voice the request gave and adds, for each of those providers it has none for, a free
voice from its pool (`[cartesia] pool` when set; else, for an English agent, the curated list
in `server-rs/crates/clarp-kernel/src/cartesia_voice_pool.json` less the voices Cartesia no longer offers, and for
another language Cartesia's catalogue in that language; the ElevenLabs and Gemini
catalogues). A free voice is one no agent (archived ones included) or contact speaks with; when
there is none, one is reused (below). With this feature an app may create an agent or contact
with no voice at all and trust the Host; a phone's `auto-<uuid>` stand-in voice is replaced.
The stored value is always in the one shape (a bare Cartesia uuid on create becomes
`{"cartesia":"<uuid>"}`). A `voice_id` of `{}` means "no voice given", as `""` does: a new
agent then takes its contact's voice, and a relaunch keeps its own. `POST /personas/update` fills
a contact stored in the one shape the same way a contact assignment does (a pool voice for each
of those providers it has none for, an empty map included). Existing agents are not changed. A Janitor gets no voice: no app can
send it a message, so it never speaks. Renaming an agent keeps the voice it spoke with.

With feature `voice_for_helpers` (Host contract 135): a helper (`role` `helper`) is created
with its parent's voice for each provider it has none for, the voice the parent is heard with,
and takes a pool voice only where the parent has none; a helper is heard only when the user
opens its chat, and giving each of them a voice of its own would empty the pool within days.
A fork gets a pool voice like any new agent. When every pool voice is taken, one is reused: a
voice that only archived agents hold first (reusing a voice the user still hears is worse),
then the least recently used one (the voice whose holders' newest clip, else their creation,
is oldest); the Host logs `voicePoolExhausted`. At start the Host writes every stored voice in
the one shape where that changes nothing anyone hears under any provider (the rows
`clarp-admin voice migrate --apply` writes), and logs `voiceShapeMigrated` with the rows it
left because they would sound different. The same pass copies each agent's own transcription
engine and language settings, today matched by its name or session, under its agent id
(`transcription.agent_engines`, `transcription.agent_languages`); an existing entry under the
id is kept, and nothing is removed.

### A reply that is not spoken: `tts-error` (feature `speech_outcome`, Host contract 109)

When a reply's speech ends without audio, the Host sends `tts-error` with `reason`, `provider`
and `trace_id`, also when no provider had a voice for the agent (before this feature that case
sent nothing). It is sent once per turn and reason, however many clips of that reply fail.

- `reason` is an open set: `no_voice`, `voice_unavailable`, `not_configured`, `provider_off` (the same words and causes
  as `voice_profile.speech.silent_reason`), `provider_failed` (the provider did not make the clip)
  and `host_failed`. A client shows plain words for a value it does not know.
- `message` is a sentence built from the reason and the provider's name ("Not spoken: Cartesia
  has no voice for Rachel."), never from an error's text; Google's own failures keep their
  words. `error` now carries the reason, not provider-internal text.
- `trace_id` is the turn whose reply was not spoken: an assistant row of `GET /log` with the same
  `trace_id` is that reply, so write the line under it ("Not spoken: this agent has no voice").
  No retry and no notification.
- Lines spoken outside a turn (announcements, notes) have no reply row and send nothing yet.
- An older client shows `message` where it shows `tts-error` today (a status line).

### A lane started while the user writes: `POST /agents/{session}/warm` (feature `agent_warm_on_intent`, Rust Host contract 347)

An app may tell the Host that its user began to write or dictate to an agent. The Host then starts
the agent's lane as the agent's next turn would, so that the message finds it there. The request has
no body: what the user writes stays on the device until they send it, and a request with anything
in its body is `400 body_not_allowed`. No model is asked anything.

The answer comes at once and does not wait for the lane:

```json
{"ok": true, "warming": true}
{"ok": true, "warming": false, "reason": "already_warm"}
```

`reason` says why nothing starts: `already_warm` (the agent has a lane), `starting` (an earlier ask
is starting it), `busy` (it works, its queue is held, it has a goal of its own or an open terminal),
`lane_off` (the owner keeps no lane for it, or the organization it works for lets its tool run no
turn now) or `no_session` (its first message has not been sent).
Treat one you do not know as any other. `warming: true` is no promise: where the lanes' limits
have no place left, none starts, and no other agent's lane is sent away for it.

Ask once when the draft goes from empty to not empty or when dictation starts, not at each key, and
not again for the same agent within a minute. Never wait for the answer, and never show an error of
it: `POST /send` does the same without it. A send that comes while the lane starts waits for that
start, which it would have made itself. `403 owner_only` for an agent's own request, and `403
other_organization` where it names an agent across the line between organizations. `404` for an
unknown agent, and the Lockdown refusal of `POST /send` where that holds.

### The owner's settings of lanes: `/lane-settings` (feature `lane_settings`, Rust Host contract 178)

A Rust Host can keep an agent's tool running between its chat turns (a lane: Codex's app-server,
a kept Claude Code, a kept `muse serve`). The owner switches lanes on per tool and sets two limits that all lanes of
the Host share. A full-scope device or the Host's own token reads and changes them; an agent's
own tools (`CLARP_AUTH_TOKEN` in a turn) may read them. A limited device may do neither.

`GET /lane-settings` answers:

```json
{
  "codex_chat_lane": true,
  "claude_chat_lane": false,
  "muse_chat_lane": false,
  "opencode_chat_lane": false,
  "agy_acp_chat_lane": false,
  "most": 8,
  "memory_mb": 2200,
  "idle_minutes": 15,
  "ranges": {
    "most": {"min": 1, "max": 32},
    "memory_mb": {"min": 256, "max": 16384},
    "idle_minutes": {"min": 1, "max": 240}
  },
  "held": {
    "lanes": 2,
    "memory_mb": 412,
    "unanswered": 0,
    "tools": {
      "codex": {"lanes": 1, "busy": 0, "memory_mb": 140},
      "claude": {"lanes": 1, "busy": 1, "memory_mb": 272},
      "muse": {"lanes": 0, "busy": 0, "memory_mb": 0},
      "opencode": {"lanes": 0, "busy": 0, "memory_mb": 0}
    }
  }
}
```

- `codex_chat_lane`, `claude_chat_lane`, `muse_chat_lane`, `opencode_chat_lane`: whether that
  tool's chat turns run on lanes (off unless set). `opencode_chat_lane` covers the `opencode` and
  `deepseek` backends, which run one program.
- From contract 253, `agy_acp_chat_lane` enables reuse of the personal ACP
  transport between eligible turns of one agent. It defaults to false.
  The tool key in `live` and `held` is `agy-acp`. Its idle timeout is two minutes
  unless the owner explicitly sets a shared timeout. The switch covers every agent. The
  owner can instead name single agents in the Host's `config.toml`
  (`agy_acp_chat_lane_agents`); this route neither tells nor changes that list, so `live` and
  `held` may count `agy-acp` lanes while the switch is `false`.
- `most`: how many lanes the Host keeps, of every tool together. `memory_mb`: what they may hold
  together, in MiB of proportional set size. A lane starts only when both allow it; the one idle
  longest leaves first. `idle_minutes`: a lane with no turn leaves after this long.
- These are the values the Host uses now (its defaults where the owner set none). A Host
  configured by hand may hold a value outside `ranges`; show it as it is.
- From Rust Host contract 180 (feature `lane_auto_limits`, issue 792) the limits follow the
  machine's memory by default:
  - `limits`: `"auto"` (the default) or `"fixed"`.
  - In auto, a lane starts while the memory the machine has free (`MemAvailable`), less the new
    lane's typical size, stays at or above `reserve_percent` of its memory (20 unless set, range
    5-50), however many lanes run: from contract 186 auto has no count (`ceiling` is still told,
    with its range, and bounds nothing; a `POST` that names it changes nothing). Idle lanes leave
    first, as they do
    for the fixed limits, and each one that leaves gives back what it weighed. Idle lanes also
    leave when the kernel reports memory pressure between starts. A lane started in the last
    minute, or one that has not weighed itself, is counted at its tool's typical size until it
    has grown, so a burst of starts cannot overshoot the reserve. `most` and `memory_mb` are not
    used in auto, and are kept for `"fixed"`.
  - A `POST` that changes `most` or `memory_mb` switches the Host to `"fixed"` with that value,
    unless the same request names `limits`: the owner setting a count or a budget chose fixed
    limits. An app that only knows `lane_settings` (contract 178) needs no change for it.
  - In fixed, `most` and `memory_mb` bound the lanes as before.
  - `held` gains `available_mb` (what the machine has free now), `reserve_mb` (what auto keeps
    free) and `room_mb` (what is left for lanes), each `null` where the Host cannot read its
    machine's memory. In auto, a machine whose memory cannot be read keeps the fixed limits.
  - `POST` takes `limits` (`"auto"` or `"fixed"`, else `400` `wrong_type`), `reserve_percent` and
    `ceiling` as it takes the other limits. They are the top-level keys `lane_limits`,
    `lane_reserve_percent` and `lane_ceiling` of the Host's `config.toml`. From contract 186
    `ceiling` is no longer written by a `POST` or carried by `install-host`; one in the file is
    still read and told.
  - Show the auto settings, and what is free, only where the Host lists the feature.
- From Rust Host contract 194 (feature `lanes_live`) the answer says what lives and what starts
  anew, and nothing of the machine's pressure, which holds no turn (the owner's decision of
  25 Nov 2026):
  - `live`: the processes that live now, apart from the turns that start a tool anew:
    `{"lanes", "busy", "idle", "tools": {"codex"|"claude"|"muse"|"opencode": {"lanes", "busy",
    "idle"}}}`, as `held` counts them. Many live lanes are fine; what loads the machine is tools
    started anew.
  - `cold_starts_last_hour`: the turns that started without a lane in the last hour, `total` and
    `tools` by the agent's tool (`{"claude": 3, "scripted": 1}`), counted since the Host started.
  - Neither is a setting: the `lane-settings-updated` event carries neither, and they are read
    anew.
  - Rust Hosts of contracts 186 to 193 (feature `turn_pressure_admission`) sent the same two, and
    held the turns nobody waited on while the machine was under pressure: they also said
    `pressure` (the figures read, `cpu_source`, `high`, `thresholds`) and `held_for_pressure`,
    and took `pressure_cpu_percent`, `pressure_io_percent` and `pressure_memory_percent`. A Host
    from 194 says none of them and lists no `turn_pressure_admission`. A `POST` passes those keys
    over beside a setting, and refuses one that names nothing else as it refuses any request
    that names no setting (`400`). Show `live` and `cold_starts_last_hour` where the Host lists `lanes_live` (on an
    older Host, `turn_pressure_admission`); show no pressure, thresholds or held count.
- `held`: the lanes that run now, from each lane's own reading of its memory. `busy` counts those
  that hold a turn. A lane that has not weighed itself yet counts at its tool's typical size, as
  the budget counts it. The lanes are asked all at once, and the Host waits for them at most about
  two seconds together. A lane that has not answered by then is left out of `lanes` and
  `memory_mb` and counted in `unanswered`. Reading this never starts a lane.

`POST /lane-settings` takes any of `codex_chat_lane`, `claude_chat_lane`, `muse_chat_lane`,
`opencode_chat_lane`, `agy_acp_chat_lane` (booleans), `most`,
`memory_mb`, `idle_minutes` (whole numbers within `ranges`), and answers as `GET` does after the
change. A key that is missing or `null` is left as it is. Other keys (`held`, `ranges`) are
ignored. A value equal to the one the Host uses now is no change: it is not checked against its
range and not written. So an app may send back what it read with one value changed, also where the
owner set a value outside `ranges` by hand, and a default the owner never set is not written into
the file. Every value that changes is checked before anything is written: one refusal changes
nothing. Refusals have a `code`:

- `400` `{"ok": false, "code": "out_of_range", "error": "most must be between 1 and 32", "setting": "most", "range": {"min": 1, "max": 32}}`;
- `400` `wrong_type` (with `setting`, and `range` for a number);
- `400` `nothing_to_change` (no known key named);
- `400` `bad_json` (the body is not a JSON object);
- `403` for a limited device. An agent may change them, and the Host's log says so;
- `409` `config_unreadable` when the Host's `config.toml` is not TOML, or holds a table under one
  of these keys. It is not written over;
- `500` `config_unwritable`.

The settings are the top-level keys of the Host's own `config.toml` (`codex_chat_lane`,
`claude_chat_lane`, `muse_chat_lane`, `opencode_chat_lane`, `agy_acp_chat_lane`, `codex_lane_most`, `lane_memory_mb`,
`codex_lane_idle_minutes`). A change is
written into that file, with every other line, table and comment of it kept, and replaces the
file in one rename. It takes effect at each tool's next turn: a lane switched off leaves before its
agent's next turn, and a lower limit applies when the next lane starts. When something changed,
every client is then sent `lane-settings-updated` with the new settings (without `held`). Read `GET /lane-settings` again
on it. An older Host, or the Python Host, does not list `lane_settings` and answers `404`.

### Proactive thinking: `/proactive-settings` and `/agent-proactive` (feature `proactive_thinking`, Rust Host contract 304)

Two opt-in ways a frontier model thinks on after the user talked with an agent. Both are **off**
until the owner turns them on, globally or for one agent, and both stay silent unless the model
finds something worth saying.

- **Second Thought**: when a turn the user asked for completes in a chat where it is on, the Host
  runs one check over the conversation: up to ten exchanges before, then the turn whole with the
  tools the agent used and what they gave back. It runs in the agent's folder and under its name,
  and speaks into that chat only when it found a new, verified fact, a real mistake or a clearly
  better option. The user and the agent can go on while it looks: a new message does not end it. When
  anything came meanwhile, the same model is shown it and judges
  [what is to become of the finding](#right-before-a-finding-is-said). It is
  also told which cards, questions about a goal and Stories the user was shown from that chat. An
  answer nobody has seen yet is corrected in place instead
  ([below](#an-answer-corrected-in-place-edited_at_ms-and-edit_history-feature-message_self_edit-rust-host-contract-314)),
  and every correction is followed by [deep research](#deep-research-after-a-correction). It
  runs on the user's own turns only, so idle agents cost nothing.
- **Lingering**: one shared background mind (never one per agent). At most every six hours, outside
  quiet hours, it reads the exchanges that are new since it last read each chat where it is on
  (rapid messages before one answer are one exchange; turns started by another agent or a trigger
  are left out) and the taps delivered there meanwhile. It is told the local date, day, time and time
  zone. It looks further where it finds that worth it: a loose end in the work, or something real
  in the world, found on the web, that meets what the user loves, where they are and what day it is.
  It keeps one plain notebook, its lasting memory of the user and of what led to each tap
  (`lingering-notebook.md` in the Host's data folder, the version before each change kept as
  `lingering-notebook.md.bak`) and rarely taps the user in the chat it is about, which may be any
  chat where it is on. It works from the Host's default folder and as no agent. With nothing new to
  read it asks its model once a local day at most, since what the notebook holds may meet the date,
  and never while the notebook is empty.

Second Thought, deep research and Lingering keep full tool access. They are instructed to
investigate and report findings to the user, leaving action to the user. They may follow
leads, search even when a search uses POST, and keep notes or downloads in a temporary
folder of their own. They must leave existing files, online records and settings alone,
never send messages or submit forms, and never direct another agent to act. For research
longer than the 15-minute run they may start a detached helper with the same limits and
announce it only after confirming it started. These are model instructions. The Host
does not enforce them. Second Thought can still report a correction by revising an unseen
reply. The checks run outside the agent's session. Claude Code still respects any MCP
selection for the agent and any applicable organization policy.

Never read: helpers (and chats that were a helper's), janitors, internal agents, archived agents,
and agents bound to a model provider of their own (`codex_provider`, `agy_provider`). The hard limit
the Host keeps on what reaches the user is quiet hours, in the Host's local time, checked again as
each tap is written. There is no cap on taps a day: whether a finding is worth a tap is the model's
own judgement.

Second Thought checks a turn whatever the hour. The model is told as facts how many taps the user got
today, what they said, and whether it is quiet. A finding of the quiet hours is held on the Host's
disk (`proactive-held.json` in its data folder, mode `0600`), and a restart keeps it. Once they are
over, the same model reads the finding, what else waits and what was said since, and rewords it,
lets it go, or leaves it for another day. One held finding is said at a time. What an older Host held
because the day's taps were spent is judged the same way, as soon as it is not quiet. Turning the
track off drops what is held. Lingering begins no sweep in quiet hours; what one that ran into them
found is held as well.

#### Right before a finding is said

A check, its deep research and a sweep take minutes, and the chat goes on meanwhile. So each of their
findings is held against the chat as it is by then:

- **The agent answers the user**, and they are in no call with it (a turn of theirs runs or waits for its next attempt, their message
  waits behind another turn, or the front desk has it): the finding is held in the same way, and nothing
  is asked of the model. It is looked at within about a second of that answer. In a chat where each
  answer is followed by the next message at once it waits for two answers at most; then it is judged
  against the chat as it is and said, though the agent is at work. A turn that works for another
  agent, hidden from the user's chat, holds nothing up.
- **Nothing came since, and no call is up**: it is said as it was written, and no model is asked.
- **Anything came since**: the same model reads all of it whole, in the order it came: the
  exchanges with the tools the agent used, what the agent did in turns nobody asked for (a job of its
  own that ended), other taps, and what it made for the user or the user decided. It lets the finding
  go, says only what is left of it, words it anew, or says it as it is. What it answers is held against
  the chat once more, since that went on while the model read, and the model is asked again where it
  did, three times at most.
- **The user is in a call with the agent** (feature `afterthoughts_in_calls`, Rust Host contract 327):
  the model is always asked, also while the agent is at work, and chooses how the finding reaches
  them ([below](#a-finding-in-a-call-feature-call_floor_state-rust-host-contract-338)). Said aloud in a
  call of `docs/group-calls.md`, it is a line of the agent's own: an `audio` event with the `call_id`
  of the call, after the lines that wait. An app plays it as any clip of that call, never over its
  user, and an app that is in no such call plays nothing. In a ring held live the voice is handed the
  words for the next pause of both sides, and no clip is sent. Quiet hours hold in a call too.

The checks run outside the agent's session, so the agent is told what they said. Every delivered tap,
and every answer corrected in place, is written down as untold in the agent's own log, in the same
append as the row. The agent's next turn, whoever starts it (the user in text or in a call, a
decision, another agent, a schedule), has them all in one block at the head of its own prompt:

```
<clarp-afterthoughts>
Since your last turn, checks that ran outside this session followed up on this chat in your name. ...

[2 h ago] Message to the user (second thought). They have it as text in the chat:
On second thought: ...
(For you alone; the user has not seen this:)
...
</clarp-afterthoughts>
```

What the user reads or hears is always the agent speaking to them: "I" for the agent, "you" for the
user, whichever check wrote it. Facts for the agent alone (a path, a source, a finding)
go in `note_for_agent`, which must contain no instructions or requests. It is kept with a finding that waits and is
told in this block, marked as above. It is in no row, push, notification, clip or audit entry.

They count as told once that turn's tool has started, and are not told again; a restart changes
nothing of that. Only the new turn's prompt grows: the standing instruction and everything said
before stay byte for byte as they were, so what the provider has cached of the session stays good,
on every tool. The block is no part of the user's message in the chat and is not spoken. Each tap is
told with how it reached the user: as text in the chat, heard in the call to its end, cut off, never
played, being said right now (which it is not to repeat), or left for the agent to say. The opening
of a call and a command of the tool's own (`/compact`) go without it, and the turn after them has it.

The model is told to leave `wake_agent` false. The field still works. If a model sets it
on a tap outside quiet hours, the Host starts a turn behind whatever runs and tells it to
treat the finding as information only. A woken turn is never checked.

#### A finding in a call (feature `call_floor_state`, Rust Host contract 338)

A phone in a call says when its user begins and stops talking:

```
POST /calls/floor
{"call_id": "gcl_...", "user_speaking": true, "for_ms": 0}
-> 200 {"ok": true}
```

- `user_speaking` is true from the moment the app takes the user's words until it has them all: not
  false at each breath. Say it on every change, and again every 20 s while it is true. A `true` that
  was not said again for 60 s is no longer believed; a `false` stands until the next `true`.
- `for_ms` (optional, 0 by default) is for how long that has been so by the phone's own clock, so that
  a late or repeated request tells the right time. The two clocks are never compared.
- `404 no live call`: the call is over, or not this phone's. `400`: a field is missing or wrong. The
  floor is kept in memory alone, so say it again after a reconnect.

An app that does not say so still gives a sign: it opens `GET /transcribe/live` with its `session` when it
hears its user begin. The Host remembers when that stream opened, and whether it is still open, was ended
by the phone (`end`: the words are on their way, for 30 s) or broke off, until the user's words come for that
agent (`POST /transcribe` or `POST /send`) or the phone takes it back (`cancel`). An engine may close a stream
while the user talks on, so one that broke off counts for 15 minutes from its opening. It is told to the model as
that, with how sure it is, and blocks nothing by itself; what `POST /calls/floor` says goes before it.

All findings that wait for a call are judged together, in one question: none is said as it comes, and what
piled up while the user talked is not played one after the other. The model is told of each finding what was
checked, how long ago it was found, how often it was put off and what became of it where it was said before;
and of the call whether the user talks and for how long, whether the agent is at work on an answer, how many
of its clips are still to be played, when it was last heard, and which findings are on their way already. It
answers with `messages`, each for one finding or several: what belongs together is one message, and a finding
that is in none is let go. Each message has a `delivery`:

- `now`: aloud, in these words, at the first moment the phone can play it. While the user is known to
  talk the Host makes no clip; it does once they are done, and asks nobody again where nothing else
  waits. One message at most is `now`: another waits for the pause after it.
- `next_pause`: nothing yet. When nobody talks and no clip is left to be played, and that was not so
  when it was judged, the model is asked again with what was said by then. Where a live audio stream is all
  that says the user talks, it is asked again after five minutes.
- `with_next_reply`: the agent is told it in its next turn, as not said to the user yet, and there is
  no row and no clip. Where the call ends before such a turn it is judged as a finding out of a call.
- `chat_only`: a row, and no clip.

What the Host adds is that nothing is played over the user, that quiet hours and the owner's switches
hold, and that a finding whose model gave no answer in a call waits ten minutes and is asked about
again. A finding said aloud counts as said once `play-ok` came for its clips (`POST /clips/ack`); in a
ring held live, once the voice was heard after it took the words. A clip that failed, or that no app
said anything of for ten minutes, was not heard: the model is told that and chooses again. Its row
stands, so said again it is a new clip and no second row.

By default `provider` and `model` are the Deep tier of the
[Janitor Defaults](#host-janitor-defaults-get-janitorsdefaults-and-patch-janitorsdefaults), which the
Goal Keeper and the speech vocabulary curator run on too (Rust Host contract 313). `model` is empty where
the tool's own is used.

`GET /proactive-settings` answers:

```json
{
  "second_thought_enabled": false,
  "lingering_enabled": false,
  "provider": "claude",
  "fallback_provider": "claude",
  "model": "claude-opus-5-6",
  "effort": "",
  "quiet_hours_start": 22,
  "quiet_hours_end": 8,
  "daily_budget": 50,
  "audit_log": false,
  "taps_today": 0
}
```

- Set `provider` to `claude`, `codex` or `agy-acp` to choose a fixed Deep provider. Setting a
  different tool clears the old model and effort unless the request names new ones.
- With `proactive_agent_model` (contract 371), set `provider` to `agent` to have Second Thought
  and deep research each use the chat agent's provider. Each asks just that tool. Claude Code
  supplies its installed model menu, aliases, resolved names and effort levels. The first
  available model in the fresh cached catalogue wins, followed by the bundled catalogue.
  Offer order alone does not establish rank. Without a usable ranking the check stays with
  the chat model. If both the model and the list are missing, that same tool chooses its
  default model and effort. Held findings reuse the most recent list until the Host
  invalidates it. A missing list alone never sends the chat to another provider.
  The effort is the highest listed for the selected model while reasoning by itself.
  Codex stops at `max` and skips delegation and long-running modes. Where no level is
  known for that model, the tool chooses. Antigravity can encode the level in its model ID.
  If Claude Code rejects a model before doing any work, the Host tries the next distinct
  ranked offer once, then the shared Deep setting. An unsupported tool also falls back to
  Deep. A delivered finding or edit reason explains a fallback, as do the Host log and
  the audit entry when enabled. A silent check remains silent.
  Lingering sweeps always use Deep. A judgment covering both a Lingering finding and
  a Second Thought in the same call follows the chat agent. Choosing a fixed provider
  again ends agent mode.
- From contract 371, `fallback_provider` shows the Deep provider (read only). `model` and
  `effort` are the Deep settings in both modes. An empty effort uses the tool's default.
  Setting either field also changes it for other Deep janitors. Setting only
  `{"provider":"agent"}` leaves those defaults alone.
- `quiet_hours_start`, `quiet_hours_end`: local hours 0-23; quiet runs from start up to end, across
  midnight when start is later. The same hour twice: never quiet.
- `taps_today`: taps delivered today by both tracks, across the fleet (read only).
- `daily_budget`: deprecated and without effect. An older Host capped the taps of a day at it. It is
  always `50`, the highest number the apps from then can show, and what a `PUT` gives for it, of
  whatever type or size, is ignored. Do not show it in a new app.
- `audit_log` (contract 309): whether the Host keeps why each check spoke or stayed silent
  ([the audit trail](#the-audit-trail-proactive-audit)).

`PUT /proactive-settings` takes any of the settable fields, answers the whole object, and every
app is told with `{"type": "proactive-settings-updated", ...the same fields}`. A value out of range
or of the wrong type answers `400` with `error` naming the field; what is not settable is ignored,
so an app may send back what it read.

Each agent row (`GET /agents/snapshot`) carries:

- `second_thought`, `lingering`: the agent's own choice, `"default"` (follow the global switch),
  `"on"` or `"off"`. Effective: `on` runs, `off` does not, `default` runs when the global switch is on.
- `proactive_eligible`: `false` for an agent that is never read (above); show no controls for it.

`POST /agent-proactive` with `{"session": "...", "second_thought": "on"}` (either key or both)
sets the agent's choices and answers `{"ok": true, "session", "second_thought", "lingering",
"proactive_eligible"}`. `400` for another word, `404` for no such agent, `409 not_eligible` for an
agent that is never read. Apps are told with
`{"type": "agent-roster", "kind": "proactive", "session", "agent_id", "fields": {"second_thought",
"lingering", "proactive_eligible"}}`.

A delivered tap is a quiet row of the Host's in that chat (`GET /log`): `origin: "system"`, the
message in `text`, and `proactive`: `"second_thought"`, `"lingering"` or, from contract 314,
`"deep_research"`. It is not spoken. An app
that does not read `proactive` shows it as any system row. A silent check leaves nothing in the
chat and tells nobody.

The user is told of a delivered tap as of an agent's note: a `user-notification` with
`event: "update"`, `origin: "note"`, `reason: "agent-note"` and `source_message_id`/`message_id`
the tap's row id, and, where the owner's `update` choice is on, a push titled with the agent's
name whose body is the tap's words and which opens that chat. A muted or snoozed chat and a
helper's are told silently (no alert, push, badge or unread mark), as for any note; unlike a note,
a tap does not end a snooze. Lockdown and a phone's own switches hold as for every push.

#### An answer corrected in place: `edited_at_ms` and `edit_history` (feature `message_self_edit`, Rust Host contract 314)

A colleague who spots a mistake in a message nobody has opened yet edits the message; once it was
read, they write another. Second Thought does the same. Its model is told when an answer is certain
to be unseen, and may then give the whole answer as it should read, with a short reason. The answer's
row in `GET /log` (and wherever that row is sent) then has:

```json
{
  "id": "r-msg_01",
  "role": "assistant",
  "text": "Your notice is three months: see section 4 of your contract.",
  "timestamp": "2026-12-26T12:44:08.000Z",
  "revision": 5120,
  "edited_at_ms": 1798289101000,
  "edit_history": [
    {
      "text": "Your notice is 14 days.",
      "edited_at_ms": 1798289101000,
      "reason": "The contract says three months, not 14 days."
    }
  ]
}
```

- `text`: how the answer reads now. `id`, `timestamp` and the row's place do not change.
- `edited_at_ms`: when it was last edited, epoch milliseconds. Both fields are absent on a row that
  was never edited.
- `edit_history`: every version before this one, the oldest first, never empty. The first entry's
  `text` is what the agent first wrote. An entry's `edited_at_ms` is when that version was replaced,
  so the last one's is the row's. `reason`: a short line in the user's language on why; it may be
  empty. A very long `text` is cut in a page read with a budget, as the row's own is.

The row's `revision` rises. An app is told as of any changed row, by `transcript-updated` (with the
row in `rows` where it asked for `rows=1`), and reads it with `after_revision`. There is no event of
its own. Show a small "Edited" by the answer that opens the history. Nothing is pushed or spoken and
no notification is sent, no tap of the day is taken, and quiet hours do not hold it.

An answer counts as **seen**, and is never edited, unless the Host can rule out all of these:

- The chat's read cursor reached it (`/chat-read`, `/focus`). A muted or snoozed chat counts as read.
- The chat is in a pane (`visible` on `/events`).
- It is the chat opened last (sending to it opens it) and an app may have been in front since the
  answer was written. An app says so with `/application-activity`: report `foreground: false` when
  it leaves the screen, or it counts as in front for 45 more seconds. Where no app ever reported,
  this is not known.
- The user wrote again, or a turn runs or waits.
- A line of it was made to be spoken, it was said in a call, or a phone holds a live voice.

What is not known counts as seen. All of it is looked at before the model is asked and again as the
edit is written: where the answer was seen in between, the correction is a message after it. The push that announced the answer
may have shown its first words on a lock screen; that alone does not count as seen. The agent is told
in its next turn how its answer reads now.

#### Deep research after a correction

An answer that had to be corrected once has more to it than it seemed. Whenever a correction of Second
Thought's is in the chat, in place or as a message, the Host runs one more pass with the same
model selection, access and time limit as a check. It is given the question, the first
answer and the correction, digs into primary sources, the workspace and edge cases, and is told to
stay silent unless it finds something the correction missed. What it says is a tap of its own
(`proactive: "deep_research"`): it is pushed, counts in `taps_today`, and is held in quiet hours
as a Second Thought's is. There is one for each corrected turn at most, also over a restart, and none
after a silent check or after what deep research itself said. It runs where Second Thought is on.
Agent mode uses the highest effort for the resolved model. With a fixed provider, deep research
asks for `max` (`high` on Antigravity, where a thinking level in the model id takes precedence)
and preserves a higher or unrecognized Deep effort.

#### The audit trail: `/proactive-audit`

Feature `proactive_audit_log`, Rust Host contract 309. Off by default; the owner turns it on with
`PUT /proactive-settings` `{"audit_log": true}`. While it is off the Host writes no entry. While it
is on it keeps the last 300 in `proactive-audit.jsonl` in its data folder (mode `0600`), never the
conversation a check read. Turning it off keeps what was written until it is cleared.

`GET /proactive-audit?limit=100` (1-300, default 100) answers the newest first:

```json
{
  "audit_log": true,
  "entries": [
    {
      "id": "9f2c41d07ab3e655",
      "timestamp_ms": 1798275600000,
      "track": "second_thought",
      "session": "reader",
      "agent_name": "Reader",
      "turn_id": 42,
      "outcome": "silent",
      "private_note": "The answer is right and complete; nothing to add.",
      "message_preview": "",
      "provider": "claude",
      "model": "claude-opus-5-6",
      "effort": "max",
      "duration_ms": 18250,
      "steps": [
        {"kind": "web_search", "tool": "WebSearch", "detail": "example form deadline 2026"},
        {"kind": "fetch", "tool": "WebFetch", "detail": "https://example.com/form"},
        {"kind": "read", "tool": "Read", "detail": "/srv/example/notes.md", "failed": true},
        {"kind": "thought", "detail": "The page confirms the date in the answer."}
      ]
    }
  ]
}
```

- `track`: `second_thought`, `lingering` or `deep_research` (contract 314).
- `provider`, `model` and `effort` (effort from contract 371) record the resolved request.
  An empty effort leaves the choice to the tool. Older entries omit the field. When present,
  `fallback` explains the choice and names the replacement.
- `outcome`: `spoke`, `silent`, `edited_unseen` (contract 314: the answer was corrected in place,
  and nobody was notified), or `held`, `skipped`, `dropped` or `error` followed by a colon and the
  reason (`held: quiet hours`, `held: the agent is answering`, `held: not written`, `held: for another day`, `dropped: turned off`,
  `error: no answer`). Entries an older Host kept can
  also say `dropped: quiet hours`, `dropped: the agent is answering`, `held: daily budget spent`, `dropped: daily budget spent` and `skipped: no taps allowed`.
  In a call (contract 338) there are also `held: for the call` (found, and judged next with all that waits
  there), `joined: said with another finding`, `held: playing in the call`, `held: for the next pause in
  the call`, `held: until the user stops talking`, `held: not heard in the call`, `held: not judged`,
  `passed on: for the agent's next answer`, `spoke: in the chat only` and `spoke: in the chat, not
  heard in the call`; there a plain `spoke` means that it was heard to its end.
  A finding the model judged moot because the chat went on, or by the time it
  could be said, is `silent: no longer matters`. An app reads the word before the colon and shows an
  unknown one as it is.
- `freshness` (contract 327; left out where the model was not asked again): what became of the
  finding when it was held against the chat right before it was said: `unchanged`, `recalibrated`
  (worded anew) or `dropped`.
- `steps` (feature `proactive_audit_steps`, contract 329; left out where there are none): what the
  check looked at on the way to its answer, in order. `kind` is `web_search`, `fetch`, `read`,
  `search`, `list`, `exec`, `edit`, `write`, `mcp`, `agent`, `todo`, `other` or `thought` (what the
  tool tells of the model's reasoning; it has no `tool`). `tool` is the tool's own name, `detail` the
  query, address, path, command or thought, up to 300 characters, without what is plainly a secret,
  and `failed` is there and `true` where the call failed. Up to 40 are kept, calls before thoughts;
  `steps_left_out` says how many more there were. What a tool gave back is never kept, nor what a
  sub-agent of the run did, and a thought that quotes what the agent alone is told is left out.
  A run that gave no answer (`error: no answer`) has no steps, nor has the later entry of a held
  finding. Each entry of one Lingering sweep has the steps of the whole sweep; a reader that may not
  read every agent gets them without.
- `private_note`: the model's own line on why, up to 2000 characters (500 before contract 329); empty where no model answered.
  Where the chat went on while a check looked, or its finding was held, it has two lines:
  what the model found, then why that still matters or no longer does. Of an edit the second is the
  reason in its `edit_history`. Where the model asked for the agent to act at once, a last line says
  whether it was woken, and one that was said in a call says so. `message_preview`: up to the
  first 160 characters of what it said, or would have said where it was held or dropped; else
  empty. What is plainly a secret is taken out of both, and what is cut ends in `…`.
- A Second Thought has one entry for each turn it looked at, with `turn_id`, and the deep research
  after a correction has one with the same `turn_id`. A held finding has
  another, with the same `turn_id`, each time its model judges it or it is dropped. A Lingering sweep has
  no `turn_id`: one entry for each chat it wanted to tap, or one with an empty `session` and
  `agent_name` where it tapped none. The times Lingering wakes and asks no model are not entries.

`DELETE /proactive-audit` removes every entry, answers `{"ok": true}` and leaves the switch as it
is. From Host 319 (`agent_expanded_capabilities`) an agent may read the trail, without the entries of
private agents it may not read, and clear it from a verified turn on a Host no organization manages;
before, and for a limited device, both are `403`.

### Listing background jobs: `GET /background-jobs`

`jobs` holds everything that runs, then what ended within the last day, the last changed first: 100 of
those. Since Host contract 330 (feature `background_jobs_ended_pages`) `ended_next` says where the rest
begin, and is `null` when all are listed. `GET /background-jobs?ended_before=<ended_next>` answers
`{"jobs", "ended_next", "observed_at"}` with the next 100, and so on.

The list has a weak `ETag` for the owner, and a changed one can come as a patch of the list an app
holds: see [Changed list transfers](#changed-list-transfers). Prefer that to `after_revision`.

`snapshot_revision` is the number of the Host's newest change when the list was made. It counts with the
`change_revision` of `background-job-updated`: a list with a lower number than an event the app has seen
is older than that event, so the app keeps what it shows and asks again.

`?after_revision=N` (feature `background_jobs_delta`, contract 238) takes the `revision` of an earlier
answer and gives, with `delta: true`, the rows that changed since in `jobs` and in `removed` the `job_id`s
that are no longer in the first page (they ended a day ago, or were pushed off it), or, with `full: true`,
the whole page. It does not say the order: what runs comes first, then the last `updated_at`, then the
higher `job_id`. A `revision` counts for the list and the Host process that gave it, and begins at a random
number below 2^52 in each: it is no count, and may be lower after a restart. Any other number, and one more than
256 changes old, is answered in full. `GET /agents/snapshot?after_revision=N` has numbers of the same
kind. Hosts without this correction (they number from 1) name every job by an empty id there, and can miss
rows after a restart.

### Listing a directory: `GET /agent-files`

`?session=&path=&root=` lists a directory beneath where an agent works: directories first, then files, by
name. A page is 1000 `entries`. Since Host contract 330 (feature `agent_files_pages`) `total` says how many
there are, `next_offset` where the next page begins (`null` at the end), and `&offset=<next_offset>` asks for
it. `truncated` is true while something is left after the page.

### Inspecting a background process: `GET /background-jobs/<job_id>`

Returns 404 for an unknown job, otherwise:

```json
{
  "job": { "…": "the same row as /background-jobs, plus progress_text, progress_at, log_path, worker_cwd, started_trace_id" },
  "handle": "bg1:2:sub-agent-stream-a",
  "is_process": true,
  "owner_session": "nadia", "owner_agent_id": "…",
  "started_trace_id": "0123456789abcdef",
  "helper_session": "",
  "progress": {"text": "running tests 3/10", "at": 1756800000000},
  "timeline": [
    {"event_id": 41, "observed_at": 1756799000000, "status": "running", "note": "", "change": "status"},
    {"event_id": 57, "observed_at": 1756800000000, "status": "running", "note": "running tests 3/10", "change": "progress"}
  ],
  "log": {"path": "/var/tmp/clarp-sub-agents/stream-a.log", "available": true, "reason": "",
          "text": "…last 64 KB…", "size": 181234, "truncated": true}
}
```

- `started_trace_id` is the trace of the owner's turn that registered this
  generation, or empty when it was registered between turns.
  `helper_session` names the helper agent this job mirrors (then
  `is_process` is false), else it is empty.
- `timeline` is the job's change feed, oldest first, at most 200 entries:
  `change` is `status` when `status` differs from the entry before,
  `progress` when the entry carries a progress `note`, else `update`.
- `log` is the tail of the file the worker registered with `clarp-agent-bg
  SESSION job-log HANDLE /abs/path`: the last 64 KB, starting on a line
  boundary when `truncated`. It is read only when the fully resolved path is
  a regular file under the worker's working directory, the owner agent's
  cwd, or `/var/tmp`; otherwise `available` is false and `reason` is one of
  `no_log`, `not_absolute`, `outside_allowed_roots`, `missing`,
  `not_a_regular_file`, `unreadable`. A limited device gets `reason:
  "forbidden"` and no text.
- Progress written with `clarp-agent-bg SESSION job-progress HANDLE "text"`
  also arrives live as `background-job-updated`, whose `job` carries
  `progress_text`. Cancel stays `DELETE /background-jobs/<job_id>`. Since Host
  contract 23 (feature `background_job_cancel_generation`) it accepts
  `?expected_generation=N` or a JSON body `{"expected_generation": N}` (the query wins): the cancel applies only if the job is still run N,
  checked atomically with the update. A different run answers `409
  generation_mismatch` with `expected_generation` and `current_generation` and
  changes nothing; see docs/compatibility.md row 23 for every response.
- The Host's stale-work reconcile writes its own notes, prefixed
  `reconcile:`. An agent's running job with no worker PID to verify whose
  heartbeat and progress have been silent for `[agents]
  job_stale_after_minutes` (15) gets a `reconcile: heartbeat stale` note,
  and after `job_heartbeat_grace_minutes` (15) more fails with
  `terminal_reason: "heartbeat_lost"` (`worker_freshness: "stale"`,
  `outcome_state: "unknown"`, like `heartbeat_expired`). A helper moved to
  `reported` for idleness is noted on the job that mirrors it.
- An agent that is idle with nothing counted has its own `status_text`
  cleared once it is older than `[agents] custom_status_ttl_hours` (2); a
  declared `background` state it left behind settles to `idle`, and
  `agent-roster` with `kind: "stale-work"` asks for a refetch. Janitor
  labels keep their own validity window.

### Delivery admission in `GET /status`

`delivery_admission` is process-local health of the F4 delivery admission
(reset when the Host restarts; never used to admit anything). It has fixed
keys: `scope` ("process"), `reset_on` ("process_restart"), `gate`
(`inflight_limit` 1, `rate_per_s` 2, `burst` 2, `probes_per_log_response` 1,
`inflight_now`, `tokens_now`), `probes` (`started`, `reaped`, `bound`,
`last_duration_ms`), `omitted` (one counter per fixed reason),
`unexpected_by_type` (at most 16 exception type names plus `_other`), `budget`
(`deadline_ms` 2000, `caps_ms` {`o1` 500, `b` 1000, `b_reap_reserve` 250,
`o2` 500}, and `last_ms` / `max_ms` per phase `o1`, `b`, `snapshot`, `o2`,
`total`: bounded health metadata, not a benchmark) and
`reconcile` (`passes`, `laps`, `last_lap_ms`, `failures`,
`consecutive_failures`, `last_failure_type`, `refused`, `findings` per fixed
kind). The optional delivery part of one `GET /log` has ONE monotonic 2.0 s deadline
from its start (after the core read): the first runtime observation (shared
status of at most 1 s, else one RPC of at most 0.5 s), the manager read (at most
1.0 s plus its 0.25 s kill / reap reserve, both inside the deadline), the read
snapshot (its SQL is interrupted past the deadline) and the fresh second
observation (one RPC of at most 0.5 s); each is clamped to what is left. When
nothing is left before a step, or a step times out or fails, every delivery
field is omitted and the step is counted (`deadline_exhausted`,
`o1_unavailable`, `o2_unavailable`); nothing is retried and no partial field or
cursor is returned. A first observation that misses the shared status first
takes the request's manager-read permit (the same 1 in flight / 2 per second
gate), so no status RPC starts while that gate is exhausted; its result refreshes
the shared status only if that is free at that moment and holds nothing newer.
While the shared status is busy (another status read in flight) the delivery
fields are omitted (`status_contended`) rather than waiting or reading twice. A
failed observation is logged at most once per step and exception type per 10 s
(type name only); every one is counted. The `start_mismatch` reason counts any main start time the Host could not
confirm equal: a different start, a process that is gone, or an unreadable
`/proc` entry (fail-closed; it is not evidence of a different process). Reading
it does no database, manager, runtime or file access. It is at
most 8 KiB; past that it is `{"overflow": true, "serialized_bytes", "limit",
"scope"}`.

### Runtime status in `GET /status`

`runtime` always carries the same keys: `available`, `reason`, `release_id`,
`fenced`, `sealed`, `draining`, `drain`, `active_turns` and `observed_at`
(epoch ms). `fenced` is the graceful drain's soft admission fence (no turn
starts, arrivals are held durably), `sealed` the hard fence of the moment
before the handoff, and `draining` is either. `drain` is the graceful release
drain of [runtime-restarts.md](runtime-restarts.md):
`{"mode": "natural | fenced", "phase": "idle | waiting_idle | draining |
backoff | handed_over", "running_release",
"target_release", "attempt", "fenced_since", "deadline", "next_attempt_at",
"blockers": {kind: [agent ids]}, "last_blockers", "last_outcome",
"last_event": {"kind": "fenced | retargeted | reverted | withdrawn | sealed |
seal_missed", "at", "target_release", "reason"}}` with times in epoch ms.
`waiting_idle` is the natural drain (the default) waiting, with nothing
fenced, for a moment with no blockers; `seal_missed` means its brief seal
check found something and lowered the fence at once. `blockers` is non-empty
only while the phase is `draining` or `waiting_idle`; the previous attempt's
are `last_blockers`. A runtime from before the drain reports
`{"phase": "unsupported"}`, and an embedded Host `{"phase": "idle"}`.

When the runtime does not answer its status call, the block is explicitly
unavailable, never idle: `available` false, `reason` one of `timeout`,
`unreachable`, `protocol_error`, `empty_status`, `error`; `fenced`, `sealed`,
`draining` and `active_turns` are `null` (unknown); and `drain` is
`{"phase": "unavailable", "last_known", "last_known_at"}`, the last real drain
block this Host saw and when. It is diagnostic: no client contract depends on
it, and clients must tolerate it missing. Contract 62 (`runtime_drain_status`)
introduced this shape; before it `draining` meant sealed.

### Read-only HTML reports: `html_form` with `read_only`

An `html_form` artifact (see `docs/html-forms/README.md`) may be a read-only
report. Create it with `POST /artifacts`:

```json
{"session": "solu", "type": "html_form", "title": "Audit findings",
 "summary": "Three issues", "artifact_id": "report-audit-findings-1a2b3c4d5e6f",
 "payload": {"content": "<!doctype html>…", "version": "1", "read_only": true}}
```

- `read_only` is an optional boolean; absent means `false`, and existing forms
  are unchanged. When it is `true`, `answer_schema` may be omitted and is
  stored as `{"type":"object","properties":{},"additionalProperties":false}`;
  any other schema is rejected with 400.
- The artifact carries `read_only: true` at the top level as well as in
  `payload`, so `representation=flat-v1` clients see it too.
- `POST /artifacts/<id>/submit` for a read-only report returns 400
  `{"error": "read-only report; it does not accept answers"}`.
- The HTML is self-contained and rendered by the same confined form viewer;
  it is never served on the Host origin. Clients before contract 19 show it as
  a form with an empty answer set. Feature `html_reports`.

### What an artifact was: revisions and restore

Feature `artifact_history` (Rust Host contract 349). Before it only reports kept what they had been.

An artifact keeps every version of itself: what it was called, who wrote it, and its whole content
with the files it names. The kinds that have a life of their own do not: `decision`, `question`,
`plan`, `widget` and `browser_handoff`. A kind added later does.

**On the row.** `history_revision` is the number of the revision that is shown: 1 at first, and one
more with each. It is absent for the kinds that keep no history. `version_label` is what the maker
calls this version (`v2`; one line, at most 40 characters), and absent where it has no name. Show it
beside the title, and before the number where both are shown (`v2 · version 5`); never read a version
out of a title. The `revision` in the payload of a native layout is not this one: it counts its live
changes.

**What makes a revision:** a new title, summary, `version_label`, payload, page or file. Reading,
pinning, putting away and playing make none, nor do an answer to a form, `org_sync`, or a change that
says what the artifact says already. The live data of a native layout makes none; its layout, title
and label do.

**`GET /artifacts/<id>/revisions`** lists them, the newest first, `limit` (default 50, at most 100)
from `offset`:

```json
{"revisions": [
   {"revision": 3, "version": "", "version_label": "v1", "title": "Release podcast", "summary": "",
    "created_at": 1782727200000, "author": "human", "restored_from": 1, "size": 412},
   {"revision": 2, "version": "", "version_label": "v2", "title": "Release podcast", "summary": "",
    "created_at": 1782727100000, "author": "agent:Alice", "restored_from": null, "size": 398}],
 "current_revision": 3, "has_more": true}
```

| Field | Value | |
|---|---|---|
| `revision` | integer | Its number. Numbers only grow, and none is used twice |
| `author` | text | `human` for a person in an app, `agent:<name>` for an agent in its turn, also one that a person's message began, and `unknown` for what was written before histories were kept. The Host knows it from the request; a body cannot say it |
| `restored_from` | integer or `null` | The revision this one brought back |
| `size` | integer | The bytes of its content, without its files |
| `version` | text | The version a report or a form gives itself |

`?revision=N` answers one of them whole, `{"revision": {…, "artifact_id", "payload"}}`; the page of a
report or a form is in `payload.content`. `?version=V` answers the newest with that version. A Host
that lost the bytes of one says so and shows nothing in their place: `410 {"error", "code":
"revision_not_kept"}`. `404` with `revision_not_found` for a number or a version it never had.

**`POST /artifacts/<id>/restore`** `{"revision": 1, "expected_revision": 2}` brings an earlier revision
back **as a new one**, so nothing of the history is lost and a restore can be taken back like anything
else. The artifact keeps its id, its state and its answers. `expected_revision`, which may be left out,
is the revision the caller shows. The answer is `{"artifact": {…}, "changed": true, "current_revision":
3}`, and `changed: false` where the artifact says the same already. `current_revision` is where the
artifact is for whoever asked, and what they send as `expected_revision` next. An agent is told the number
of its own text, also where its owner is shown what others in an organization made of it since.

**A new version of the same artifact.** `PATCH /artifacts/<id>` changes what an artifact says, for every
kind that keeps a history but native layouts, which have [their own](native-artifacts.md). It takes
`title`, `summary`, `version_label`, `payload` (only the fields that change; `payload_patch` is another
name for it) and `expected_revision`, and all of it is one revision. What is left out stays, except the label: where the file
or the page changes and no `version_label` is sent, the artifact has none. The answer is that of a
restore. With `?validate_only=1` nothing is written and it is `{"valid": true}`.

A recording or a film takes a new file by its `url`. Its `duration_ms` is measured where it is not sent,
and a recording takes the chapters that are written into the new file where it has some. The chapters it
had are kept only where they fit: one past the end of the new file refuses the change and is named, and
where all of them fit the answer says how many were kept (`chapters_kept`). A `transcript` in the payload
goes with the recording it was made of; where the change brings no new one the answer says
`transcript_dropped: true`. The revision before still has it.

| Refused | `code` | When |
|---|---|---|
| `409` | `revision_conflict` | It was changed since `expected_revision`. `current_revision` says where it is now |
| `409` | `not_restorable` | A kind that keeps no history, or a form drawn by the app (`render_spec`) that was answered |
| `409` | `form_changed` | An answer to a form (`POST /artifacts/<id>/submit`, with the `version` it was read with, and `revision` if you like) that says something else now. The receipt of one that was taken names the `revision` it answered |
| `404` | `revision_not_found` | |
| `410` | `revision_not_kept` | |

Restoring and changing are for whoever may change the artifact: the administrator, a full device, the agent that
made it and, with `agent_all_settings`, another agent in its turn. Whoever may read an artifact may read
what it was.

**Files stay.** A published file is kept for as long as any revision names it, also a picture that was
[deleted from the gallery](#a-chats-gallery-list-favourite-delete-feature-media_manage). Nothing takes an
earlier revision away. There is no limit on how many there are, each keeps its whole payload, also each
update of a `progress`, and discarding the artifact frees none of them and none of their files, but for
such a picture. `pod-admin doctor` says what they weigh. An agent that moves to another Host brings them
along.

**A page that is lost.** Where the Host does not have the page of a report any more, the row says
`"content_missing": true` beside an empty `content`, and `GET /artifacts/<id>/html` answers `410` with
`revision_not_kept`. Say that it is gone; do not show an empty page.

Agents do the same with `pod-agent-artifacts history`, `restore` and `publish-version`.

### Answers the user can take back, approvals in own words, spoken answers (Rust Host contract 228)

Three features, each opt-in: an app that sends none of the new fields sees no change.

**`decision_undo`.** `POST /decisions/<id>/resolve` takes an optional `undo_ms`, an integer from
0 to 15000 (anything else is 400 `{"error": "undo_ms must be an integer from 0 to 15000"}`).
Absent or 0 is the old behaviour. Otherwise the answer is saved at once (status, answer,
revision) and its message to the agent is held until `now + undo_ms`; the Host wakes on time and
delivers it with no polling. The hold is ignored for an answer given on the user's behalf and for
the Host's own bound-privacy cards. While the answer is held, the artifact's `decision` carries
`undoable: true` and `undo_until` (epoch ms); the fields are absent otherwise, and the artifact
is sent again on the event stream when the hold ends. An agent's `agent_artifacts wait` keeps
waiting while an answer is `undoable`.

`POST /decisions/<id>/undo` `{"expected_revision": n}` (the revision the resolve answered with)
is for the administrator and paired devices; the agents' tools token gets 403. It answers 200
`{"artifact", "undone": true}` with the request `pending` again (answer and `resolved_*`
cleared, `revision + 1`, artifact status `active`); 200 `{"artifact", "undone": false}` when it
was pending already; 409 `{"error": "too_late"}` when the agent has the answer (its message was
delivered and its turn started), the request expired or was cancelled, or an agent answered it
on the user's behalf; 409 `decision revision changed` or `decision not found`. After the hold, an
answer whose message still waits in the agent's queue can be taken back too: the message goes
as with `DELETE /turn-queue/<id>`. An answer given after an undo reaches the agent as a message
of its own (`u-decision-<id>-u<n>`).

Forms work the same way. `POST /artifacts/<id>/submit` (a `render_spec` or an `html_form`) takes
`undo_ms` beside its other fields; the receipt carries `undoable` and `undo_until` while held, as
does a render spec's row (top level), its opened `submission`, and an HTML form's
`latest_submission`. `POST /artifacts/<id>/submissions/<submission_id>/undo` (owner and devices)
answers 200 `{"artifact", "undone": true}` with the submission gone and a render spec open again
in its earlier status, 200 `{"artifact", "undone": false}` for a submission that is not there,
or 409 `{"error": "too_late"}`. A submission id that was taken back is never accepted again: send
the answers anew under a new id.

**`approval_custom_text`.** An approval takes `answer: {"text": "..."}` instead of `choice`
(exactly one of the two). It ends `answered` (`resolved_choice` `answered`), and the agent is
told that the user neither approved nor rejected the action, with their words, and that this is
not approval. Approval rows say `allow_custom_text: true`; a `single_choice` request keeps its own
value.

**`decision_voice_match`.** `POST /decisions/<id>/match` `{"text": "<transcript>", "commands":
{"next": [...], "undo": [...], "cancel": [...]}}` (`commands` optional: the app's own command
words in its user's language, matched before the Host's) changes nothing and answers one of
`{"kind": "option", "option_id", "label"}`, `{"kind": "approval", "choice": "accepted" |
"rejected"}`, `{"kind": "custom", "text"}` (the transcript as said; `""` when nothing was heard)
or `{"kind": "command", "command": "next" | "undo" | "cancel"}`. Only a clear answer is an option
or a yes or no: a letter, a number or ordinal, an option's label, a yes or no word, with filler
and lead-ins ("velg", "option") left out. Anything more is the user's own words. A text request
always answers `custom` unless the words are a command. The cases are in
`contract/fixtures/decision-voice-match.json`; apps read them and never match by themselves. The
tools token gets 403.

### Cards in the Host's own words (`host_words`, Rust Host contract 357)

The Host itself writes the cards on which an owner is asked about an organization, or whether one
agent may read another. They call people, agents, artifacts and organizations by name, and hold an id
only where no name is known. Since anybody may take the name of somebody else, whoever is to read an
artifact is told by name and by the address they were let into the organization with, or by their id
where its server tells no address. An artifact is called what its owner sees it called, also where
others gave it that name. Such a decision has `said`, on its artifact's row and in `GET /attention`:

```json
"said": {
  "key": "org.ask.take_out",
  "params": { "asker": "Otto", "agent": "Otto", "from": "Acme", "to": "" },
  "title": { "en": "Take Otto out of Acme?", "nb": "Ta Otto ut av Acme?" },
  "question": {
    "en": "Otto asks to work for you alone from now on. It works for Acme now.",
    "nb": "Otto ber om å arbeide bare for deg fra nå av. Nå arbeider den for Acme."
  },
  "context": { "en": "…", "nb": "…" },
  "yes_label": { "en": "Yes", "nb": "Ja" },
  "no_label": { "en": "No", "nb": "Nei" }
}
```

An app shows these five texts in its user's language, and the English for a language that is not
there. They are whole: no words of the app's own are needed. `title` and the row's `question`,
`context`, `yes_label` and `no_label` hold the English, for an app that knows nothing of `said`.
Names are as others gave them, and `question` and `context` may quote what others wrote, each line
behind `> `: show all of it as plain text. Other people, their agents and rooms have their names in
quotation marks. Somebody who gave no name goes by their address: `question` and `context` tell it, and
`title` says "a colleague". `key` is what kind of a card it is, with its names in `params` (bare, and
empty where a name is not known): `org.ask.take_in` and `org.ask.take_out` (`asker`,
`agent`, `from`, `to`, where an empty one is the owner alone), `agent.ask.reader` (`asker`, `reader`,
`agent`, `org`), `org.ask.end_sharing`, `org.ask.do_without`, `org.ask.remove` and
`org.ask.change_readers` (`asker`, `artifact`, `org`), `org.ask.share` (the same and `from`: whom it
says that it came from by a link, or empty),
`org.ask.change_profile` (`asker`, `org`), and for what came up in [a room, a chat or a
change](#what-a-room-can-have-done-here-org_shield) `org.ask.for_message` (`agent`, `org`, `person`,
`room`), `org.ask.after_messages` (`agent`, `org`, `people`, `room`: one of these people asked for it, and it
is not known which), `org.ask.after_change` (`agent`, `org`, `artifact`) and `org.ask.after_call` (`agent`,
`org`). One about [a link](#sharing-with-a-link-share_links) is `link.ask` (`asker`, `artifact`, `to`:
whom it is for in the agent's words, or empty), and one about [a device that an agent
paired](#a-device-that-an-agent-paired) is `device.confirm` (`device`, and `agent`, which is null where it is not
known). `org.ask.delete_recording` and `org.ask.delete_transcript` (`asker`, `person`: whom the call was with,
and `at`) are about what is left of a call. `org.ask.join` (`asker`, `place`, and `invitation`: whether the
owner becomes a member by it), `org.ask.leave` (`asker`, `org`, and `release`: whether the agents that work for
it are the owner's own then, null where none does) and `org.ask.invite` (`asker`, `org`, `email`, `role`,
`groups`, and `rooms`, where an empty one is a room that the owner is not in) are about belonging to one.

An agent is given such a decision in other words, wherever it reads it: on its artifact's row, in a
list or a search, in `GET /attention`, and in the answer to what it does with it. There `title`,
`summary`, `question` and `context` are what agents are told of it, with ids in place of names and
addresses, and there is no `said`. Of a card that came here with its agent from another computer
they are told its `title`. The list of chats is one for everybody: an agent that reads it finds the
`title` of an answered card there, with the names in it. The owner who types `pod-agent-artifacts`
at this computer themselves reads what an app shows them.

A notification of it goes through the service of a phone's maker. The push, and the
`user-notification` event beside it, name people without the address they were let in with, and say
"a colleague" of somebody whose name another one there has too. Where that is less than the card says
it offers no answers (no `options`, an empty `response_type`), and a tap opens the card. What tells
the owner of the card in words of its own is given the same as the notification, with what stands
beside the question: the voice in a call, the janitors, the Decision Catcher and Second Thought.

The agent that asked is told of the answer with the ids instead, which its commands need. In the
list of chats (`last_message` and `last_message_preview`) the answer stands beside the card's
`title`. The row of that message in `GET /log` has `said` with the card's `key`, `params`, `title`
and `question` (feature `answered_card_words`, Rust Host contract 383), so that an app shows the
owner what they answered with the names they read on the card. `question` there is as a notification
has it, with no address. A row from before, and the answer to a card in an agent's own words, have
no `said`.

### A form the user has to fill in (`html_form_attention`)

From Host contract 318 (Rust Host). Whether an `html_form` waits for its user is judged by the
Decision Catcher janitor, not read off the form. The janitor is asked when a chat has been quiet
for a few seconds after a reply, a `tell-user` note or a new form, a helper's form included. It is
shown the conversation, what the agent made since the user last spoke (`artifacts`: id, type,
title, summary, status, and for a form `takes_answers`, `answered`, `card_open` and the
`answer_schema` of a new one) and the user's cards.

Where it says that the form waits, it makes a decision card: `response_type` `text_input`, with
`form_artifact_id` on its row in `GET /attention?decision_format=2` and `GET /artifacts`, and the
reference `decision-catcher:<agent_id>:<form_id>`. `POST /decisions` takes the same thing as
`payload.form_artifact_id`. While such a card is open the form has `attention_bucket` `blocking`,
otherwise `review`; the badge counts the two once.

- `POST /artifacts/<form>/submit` closes the card in the same write: `answered`, nothing to
  deliver, `payload.answered_by_submission` naming the submission. The agent gets the form's
  answers and no second message. Undoing the submission opens the card again.
- Cancelling or discarding the form withdraws the card.
- An answer to the card goes to the agent as any text answer does. Then, and when the card is
  dismissed, the form is `review` and can still be answered. The janitor does not ask again.

The janitor is also asked about open cards of every kind when the user writes in their chat. One
it finds left behind by what the user said is withdrawn as `POST /decisions/<id>/withdraw` does it
(`cancelled`, `resolved_choice` `withdrawn`), and `run_log` has `withdrew` with the reason. It
never answers a card.

### Sharing with a link (`share_links`)

Feature `share_links` (Rust Host contract 380). The sender's Host seals the artifact as its owner is
shown it now, with its files, and brings it to the server named by `--share-links`. That server has
neither the key nor a readable word: the key stands behind the `#` of the link. The receiver's Host
takes it, opens it and files it. No app holds the content or seals anything.

A Host reports the feature only while it was started with `--share-links`. Hosts of contract 380 to 382
may report it also without. Without it, making or opening a link is answered `503 share_links_off`, and
`GET /artifacts/{id}/links` says `can_link: false` with the same in `why_not`. An app takes that as "not set
up on this computer", not as a fault. A Host that reports the feature without `--share-links` answers an
`https://` link with `400 elsewhere` instead. What came by a link before stays in the library and can be read as
before, its page too, and a link that is still open can be ended, whether the feature is reported or not.

All of these are for the administrator and devices of full scope. A refusal is `{error, message}`.

- **`POST /artifacts/{id}/links`** `{expires_at?, one_person?, from_name?, share_unchecked?}` answers
  `{link, looks_private, as_text, taken_out, contains_place, unchecked}`.
  Without `expires_at` (milliseconds) it is open for 7 days. The link is there at once; its `state` is
  `sending` until the server has all of it. `looks_private` counts what looks like a key or a password in
  the text. It is sent as it is.
- **Photos and films** go out without where and with what they were taken: everything in the file that is
  not the picture, its colors, how it is turned, its sound or its subtitles stays behind, also in a photo
  written into the text as `data:`, in whatever way a browser reads that address, and in a
  drawing that stands in such an address itself. What a script puts together from pieces when the page runs
  is not found. Nothing is drawn anew. `taken_out` says that something was left out.
  Subtitles in which a camera wrote its position stay behind too.
  Only an artifact of the type `file` is sent as the file it is, and `contains_place` says that it tells
  where it was taken. An app says either in one line before it is sent.
- **What cannot be checked**: a photo or a film of a kind that is not read here, a broken one, one that lies
  deeper than a drawing in a page, and one in a text that is not UTF-8. `unchecked` is
  `{count, as}` where there are any, and else `null`. They would go out as they are. So no link is made: the
  answer is `409 unchecked` until the user was told of it and the request says `share_unchecked` with what
  `as` said. That is a yes to these alone: `as` is another word as soon as one of them is another. An agent
  cannot give it. With `--ask` it stands on the card, and the yes to the card is for it too.
- **A plan, a widget and a native layout** go as a `document` with the text that can be read in them, and
  `as_text` says so. Nothing that acts goes along, and of a plan neither its history nor its limits.
- **`GET /artifacts/{id}/links`** answers `{can_link, why_not, checked, links}`, the newest first, and what
  a link made now would be told: `looks_private`, `as_text`, `taken_out`, `contains_place`. `checked` is false
  where the server could not be asked how they stand now.
- **`DELETE /artifacts/{id}/links/{link_id}`** lets nobody new open it and stops downloads. Where the server
  cannot be told now, the state is `ending` and `reason` `unreachable`. It is tried until it was told: till
  then the link may still open. Discarding an artifact ends all of its links the same way, since they are
  shown with it alone, and so does deleting the agent whose artifact it is. Whoever has a copy keeps it.
- **A link** has `link_id`, `url`, `state` (`sending`, `open`, `taken`, `expired`, `ending`, `ended`,
  `failed`), `reason`, `created_at`, `expires_at`, `one_person`, `from_name`, `made_by` (an agent's session,
  empty for the user), `taken`, `received` and `bytes`.
- **An artifact with open links** has `share_links: {open, ends_at, received}` on its row wherever it is
  listed: how many links somebody may still open, when the last of them ends, and how often what they lead to
  was received. Without one the field is absent. An app leaves out what is past `ends_at` by itself. The server
  is asked once an hour how often they were used, and whenever `GET /artifacts/{id}/links` is. It is no change
  of the artifact: `updated_at` stays.
- **`POST /received`** `{link}` takes `https://…/s/…#…` or `pod://share/…#…`. It answers
  `{own: true, artifact_id}` for a link this Host made, which takes nothing, or `{own: false, received}`.
  The same link again answers the same receipt.
- **`GET /received/{receipt_id}`** answers `{received}`: `state` (`taking`, `downloading`, `asks`, `received`,
  `failed`, `stopped`), `reason`, `bytes`, `bytes_here`, `artifact_id` once it is there, `title`, `type`,
  `from_name` and `sent_at`. Title, summary and the sender's name are kept whole, however long they are: an
  app shortens them where it shows them on one line, and has them whole on the artifact's own page. In a
  list (`GET /artifacts` in every representation, and what agents are given) the Host shortens them itself:
  `title` to 300 letters, `summary` to 4,000, `version_label` and `from_outside.name` to 80, and `version` to
  300, each with `…` at its end. `GET /artifacts/{id}` has them whole.
- **`POST /received/{receipt_id}/go-on`** is the yes to a receipt in the state `asks`. Its `reason` is
  `very_large`: all of it is here, and its text alone is so much that opening it takes a good deal of this
  computer's memory. It is opened when the user says so, however much it is, and waits until then. Where
  the Host stops before it is in the library, it asks again after the start. Nobody is asked about how large its files are, and nobody is refused or asked when they send something.
- **`DELETE /received/{receipt_id}`** stops what is still on its way, or what asks. Nothing of it stays, and
  the state is `stopped`. It is `stopping` in the answer while the line has still to let go. What is in the
  library by then stays there, and the answer says `received`. The same link opened again asks for it anew,
  also where it is for one person. Two rare cases are left. Where the library took longer to answer than
  the Host waits, and the receipt is stopped before the artifact is filed after all, the artifact can be there without its files.
  Where nothing was ever received and some other agent of this computer cannot be read, a receipt whose files are
  stored already stays as it is, and the Host goes on trying, until that agent can be read.
- **Refusals of a link before it is asked for**: `damaged`, `elsewhere`, `no_link`. **Reasons of a receipt
  that failed**: `damaged` (also where the library would not take it: nothing of it is kept then), `newer`, `no_such_link`, `taken`, `received`, `expired`, `ended`.
  While it still tries: `unreachable`, `not_ready`, `disk_full`, `not_kept`. There is
  no limit to how much it is, and `bytes` says it. Whether there is room is asked before the download and
  while it runs. Where there is none, nothing of it stays, and it begins anew when there is. A line on
  which nothing has come for a minute is given up, and the download goes on from there on another.
- **Why something cannot be sent**: `not_shareable` (it asks or acts), `nothing_to_read` (a plan or a layout
  without a word in it), `file_gone`, `file_of_another`,
  `file_of_organization`, and `organization_only`: what an
  organization's agent made or what came from an organization's chat.
- **Events** carry no link: `received_changed` `{received}`, without `title`, `type`, `from_name` and
  `sent_at`, and `artifact_links_changed` `{artifact_id}`.

**What came** is an artifact in the library `received`, made with the first arrival. What is in it can be
moved out and back. Nothing else can be put in it, and it cannot be made, changed, nested or deleted by hand
(409). Its rows carry an `agent_id` and a `session` as every row does, but they name nobody: no list of agents
has them, and nothing can be sent there. A row has `from_outside: {name, sent_at, received_at, page?}`; the
name is what the sender wrote, and nothing vouches for it. `page` is there for an HTML page. Every other route
answers a note in its place; **`GET /artifacts/{id}/received-page`** answers `{artifact_id, page, content}`
for an app that opens it as somebody else's website: in a web view and an origin of its own, without a login
or a cookie of the app's, and without a way to the app, the Host, another artifact or a private address. It
may use the internet as any website does. Forms take no answers here, and a file that did not come along
leads nowhere.

What came can be [shared with an
organization](#an-artifact-that-an-organization-has-too-org_artifact_share-org_artifact_refs) like an
artifact of an agent's here. From then on it is kept together with what others there make of it, and is found
by either of its ids (contract 383). An HTML page cannot yet: it is `409 not_shareable`, for the user and for
every agent, and goes on by a link. An agent hands on what came only where it may make a link of it: in a turn
in which its user wrote to it, while that turn runs. Everywhere else the same request puts a card (`asked`,
with `said.key` `org.ask.share`) that says what it is, from whom it says that it is, with whom it is to be
shared and what they may do with it. The user's own yes, and nobody's on their behalf, has the Host share it
with those once.
There it asks for people, for a group or for everybody, and not for a chat (`400 invalid_request`).

An agent is answered a received artifact as `{artifact_id, type, …, from_outside, framed}`, with every word
of the sender's in `framed`. So is what its commands find, and a file that came and can be read as text. The
history of what was played gives it no titles of them. What the Host itself answers, where an agent shares one
with an organization, sends it, ends that or throws it away, stands beside the frame as for any other
artifact. It makes and ends links only in a turn in which its
user wrote to it, for as long as that turn runs, also while it waits for a tool, a job or a card. What an
agent's tool sent or asked for is not the user's word here, whether or not it says in whose turn. Neither is
what such a tool had the Oracle hand on, what was said in a call that one opened or wrote something into, what
was picked up during a recording, or what came from [a device that an agent
paired](#a-device-that-an-agent-paired) before the user said that it is theirs. What the front desk hands on to an agent at work is the word of whoever
wrote it. In every other turn, and once that one is over, it can ask for a link:
`pod-agent-artifacts link ID --ask [--to WHOM]` puts an ordinary decision card that says what, for whom and for
how long. The user's own yes, and nobody's on their
behalf, has the Host make that one link once, for the time it names from the yes on. Where the artifact was
changed after the card was made, no link is made. The agent is told either in a
[note of the Host's](#cards-in-the-hosts-own-words-host_words-rust-host-contract-357) that its user is not
shown, and the user reads a line of their own. A janitor finds the link with `links ID`.

### Moving a render spec: `GET /artifacts/<id>/export`

For the administrator's token, and from Host 319 an agent's verified turn, and only when the token comes
in the `Authorization` header: the same token in a query string or a cookie is refused (403), as any
paired device is, limited or full, and the client header plays no part. For a `render_spec` it answers
`{"kind": "render_spec", "render_spec": {"artifact": ..., "stored": ..., "submission": ...}}`:
the row as `GET /artifacts` lists it, the stored payload as kept (the spec, its catalog and
schema identity, its content identity), and the accepted submission or `null` (its
`submission_id`, `version`, `answers`, `accepted_at`, `payload_hash`, `synthesize_audio`,
`delivery_status` and `delivered_at`). Another kind is refused with 409 and its `kind`; the body
is shaped so a kind can be added later. The answers are the user's: no log line carries them.

### Which turn published an artifact: `source_trace_id`

An artifact row carries `source_trace_id`: the trace of the turn that published it, or `''`.
The Host sets it from the request's turn token (`X-Clarp-Turn`, which the publishing tools
send) and only when that turn belongs to the artifact's own agent and is that agent's running
turn when the artifact is created. A card published after its turn ended, by a job the turn
started for example, has `''` and is placed by time. A Codex agent through the shared
app-server has no per-turn token, so its artifacts have `''` too. A later revision of the
artifact keeps the trace it was created with. `source_message_id` stays `''`.

### A chat's gallery: list, favourite, delete (feature `media_manage`)

The images of one chat are what `GET /media?session=<session>` lists. A Host that does
not advertise `media_manage` answers `404` on the three writes below, and its rows have
no `favorite` key: show no heart and no bin there.

**The row.** Every asset row (in `GET /media`, in the favourite answer, in a publish
answer) carries, besides its other keys, `favorite` (bool), `favorite_at` (ms the mark
was set, else `null`) and `used_as`: a list of `{"kind": "portrait", "agent_id",
"persona"}` for each agent whose live portrait is this picture (made from this image, or
the very same file), usually empty.

**The list.** `GET /media?session=…` takes, all optional: `limit` (1 to 500, default
100), `before` (the `next_before` of the previous answer, an opaque string; a string the
Host did not write answers `400 {"error": "bad before"}`) and `favorites=1` (only
favourites, newest mark first, paged with the same `before`). The answer is
`{"session", "assets", "next_before", "total", "favorites_total"}`: `next_before` is
`null` on the last page, `total` counts the chat's images that are not deleted and
`favorites_total` its favourites. Order without `favorites`: newest first by
`created_at`, ties by `asset_id` (descending). A deleted image is never listed.

**Favourite.** `POST /media/<asset_id>/favorite` with `{"favorite": true}` or
`{"favorite": false}` answers `200` with the asset's row. Setting what is already set
answers the same row and leaves `favorite_at` as it was. `400` for a body without a
boolean `favorite`, `404` for an unknown id, `410` (below) for a deleted image, `422
{"error": "not_an_image"}` for a file, audio or other asset that is not an image.

**Delete.** `DELETE /media/<asset_id>` answers `200 {"asset_id", "deleted": true,
"deleted_at", "still_used_as"}`; `still_used_as` is the row's `used_as` (a portrait made
from the image is not affected: it keeps showing), and since Host contract 349 also `{"kind":
"artifact", "artifact_id", "title"}` for an artifact that shows it, now or in an earlier
[revision](#what-an-artifact-was-revisions-and-restore); the id and the title are left out for a caller
that may not read that artifact. Repeating it answers the same `200`
with the first `deleted_at`. `404 {"error": "not_found"}` for an unknown id, `422
{"error": "not_an_image"}` as above. Several at once: `POST /media/delete` with
`{"asset_ids": [...]}` (1 to 200 ids, else `400`) answers `200 {"results": [...]}`, one
entry per id in the order sent: the delete answer above, or `{"asset_id", "deleted":
false, "error": "not_found" | "not_an_image"}`. One bad id does not stop the others.

The image's bytes leave the Host's disk. Images are stored by content, so when another
image that is not deleted, a portrait or an avatar holds the very same file, the file
stays for it and goes with the last of them. The row is marked deleted first and the
file removed after; a crash between the two leaves the file, and the next delete of the
same id removes it.

An image that an artifact shows, now or in a revision it can go back to, leaves the gallery
all the same: it is in no list, it is in `GET /media/deleted`, and it takes no favourite. But
`GET /media/<asset_id>` goes on answering it, so that the artifact and its history stay whole
(Host contract 349). Discarding the last artifact that shows it is what removes the bytes.

**Afterwards.** `GET /media/<asset_id>` answers `410 {"error": "removed", "asset_id",
"deleted_at"}` for ever, once no artifact shows the image (before Host contract 349 also while
one did): show
"Image removed" and offer no retry. `404` stays an id the Host never had; any other
status that is not `200` is "not reachable", retry as before. The chat's `/log` row is not
rewritten: it keeps its `clarp-media://asset/<id>` markdown. Drop a cached copy of the
image on the `410` or on the event below.

**A device that was away.** The events stream does not promise to replay
`media-changed` after a reconnect, and a device with the bytes in its own cache never meets
the `410`. So ask `GET /media/deleted?since=<ms>` (optional `&session=…`, without it every
chat; optional `limit`, 1 to 1,000, default 1,000) when the app starts and whenever the
events stream comes back, then drop the cached bytes of every id listed. It answers `200
{"deleted": [{"asset_id", "session", "deleted_at"}, …], "next_since": <ms> | null,
"server_now": <ms>}`: the images deleted strictly after `since`, oldest first by
`deleted_at`, ties by `asset_id`. A page never ends inside a millisecond: when the limit
falls among images deleted in the same millisecond, the page takes all of that millisecond,
so a page may exceed `limit` by the size of one millisecond. `next_since` is the
`deleted_at` (an integer of ms) of the page's last image when more remain, else `null`; ask
again at once with `since=next_since`: it never repeats an image, never skips one and always
advances. `since` is a Host time: when `next_since` is `null`, keep the answer's
`server_now` for the next time (use `since=0` on the very first call). Every image deleted
after `server_now` comes in a later answer; one deleted in the millisecond of the read may
come twice. The Host keeps the record of a deleted image for good. `400` for a missing or
negative `since` or a `limit` that is not a number from 1 to 1,000. Any device that may read `GET /media`
may read this.

**Freshness.** `media-changed` (see the event table) with `change: "created"` is sent
once for every image added to a chat's gallery, whatever made it: published through
`POST /media`, a podcast companion's concept image once it is saved, or an image a
portrait generation run kept, when the run ends. `"deleted"` is sent once per image a
delete removed, also from the batch call, and for each image a portrait generation run
discarded, when the run ends. `"favorite"` (with `favorite`) for each favourite change that
changed something. Each is sent after the change has committed; a save that rolls back
sends nothing. `at` is the change's time in ms. `created` is a hint, idempotent per
`asset_id`: a client may receive it more than once for the same image (rarely: a late write
to a long-finished portrait run after the Host has stopped tracking that run) and must patch
or re-read by `asset_id`, never append.

**Who may.** A full device and the administrator. A limited device is refused the three
writes with `403 full device access required`; it still reads `GET /media`, new keys
included. An agent may write all three, and the Host's log says so. Publishing is unchanged.

### Chapters of an audio artifact, in up to three layers

Features `audio_chapters` (Host contract 269), `nested_audio_chapters` (Host contract 316) and
`audio_chapter_thumbnails` (Host contract 317). An
`audio` artifact has `chapters` in its `payload` and on its row, in every representation. They are a
flat list **in playing order, and everything in it plays**: next and previous are the next and the
previous entry, and `chapter_index` of `playback-progress` and `playback-history` is a position in it.
A client that knows no layers plays a layered book right without a change.

**A chapter.** `index`, `title` and `start_ms` are always there; `end_ms`, `duration_ms`, `url`,
`mime_type` and `file_name` where they are known. With a `url` the chapter has a file of its own and
`start_ms` is in that file; without one it is a part of the artifact's main file. In a layered book
every chapter also has:

| Key | Type | Meaning |
|---|---|---|
| `level` | `0`, `1` or `2` | Part, chapter, sub-chapter. Absent from every chapter of a book without layers. |
| `parent_index` | integer | The chapter it stands directly under, as an index into `chapters`. Absent at level 0, and where a heading is directly above. |
| `parent_section_index` | integer | The heading it stands directly under, as an index into `chapter_sections`. Absent otherwise. |

Below level 0 a chapter has exactly one of the two.

**A heading: `chapter_sections`.** A part with no audio of its own ("Act I" over its scenes) is not in
`chapters`, where a client would have nothing to play. It stands in `chapter_sections`, beside
`chapters` in the `payload` and on the row, and absent where the book has none:

```json
{"chapters": [
   {"index": 0, "level": 2, "parent_section_index": 1, "title": "Part 1", "start_ms": 0,
    "duration_ms": 10000, "url": "/media/a"},
   {"index": 1, "level": 2, "parent_section_index": 1, "title": "Part 2", "start_ms": 0,
    "duration_ms": 10000, "url": "/media/b"},
   {"index": 2, "level": 1, "parent_section_index": 0, "title": "Scene 2", "start_ms": 0,
    "duration_ms": 10000, "url": "/media/c"}],
 "chapter_sections": [
   {"index": 0, "level": 0, "title": "Act I", "first_chapter_index": 0, "chapter_count": 3,
    "duration_ms": 30000},
   {"index": 1, "level": 1, "parent_section_index": 0, "title": "Scene 1", "first_chapter_index": 0,
    "chapter_count": 2, "duration_ms": 20000}]}
```

- `first_chapter_index` is the first chapter under the heading, at any depth; tapping a heading plays it.
- `chapter_count` counts the chapters under it at any depth, and `duration_ms` is their length together,
  absent where one of them is not known. Neither counts in the artifact's own `duration_ms`.
- `parent_index` or `parent_section_index` as on a chapter.

**Pictures** (feature `audio_chapter_thumbnails`). A chapter and a heading may each have a
`thumbnail_url` of their own, so one artifact can hold several packs or categories that look apart:

```json
{"index": 0, "level": 0, "title": "Sleep", "thumbnail_url": "/media/asset_1", "first_chapter_index": 0,
 "chapter_count": 4}
```

It is an `https` URL, or the `/media/<id>` path of an image the artifact's agent published, and is absent
where the row has none. It is not inherited: the Host does not copy a heading's picture to what is under
it. Any form below takes it on any row; spaces around it are cut, and `null` and `""` are the same as
leaving it out. A Host without the feature drops it from headings and does not check it on chapters.

**To draw the list,** go through `chapters`. Before chapter `i` draw each heading whose
`first_chapter_index` is `i`, in the order they stand, then the chapter; indent by `level`. That is the
whole tree in its order.

A part that has audio of its own (three seconds that say its name) is an ordinary chapter at level 0,
with others under it by `parent_index`:

```json
{"chapters": [
   {"index": 0, "level": 0, "title": "Part II: Life Principles", "start_ms": 0, "duration_ms": 3000},
   {"index": 1, "level": 1, "parent_index": 0, "title": "1. Embrace Reality and Deal with It",
    "start_ms": 3000, "duration_ms": 125000},
   {"index": 2, "level": 2, "parent_index": 1, "title": "Principle 1.1: Be a Hyperrealist",
    "start_ms": 128000, "duration_ms": 192000}]}
```

**Sending them.** `payload.chapters` of `POST /artifacts` and of a change takes any of these, and the
Host keeps the form above:

- **A tree.** A chapter may have `children`, a list of chapters, down to the third layer. `children` is
  not kept.
- **A list with levels.** Each row says its `level` (0 when left out). `parent_index` may be left out;
  given, it is the position in the list that is sent, and must be the row it stands under.
- **What was read**: `chapters` and `chapter_sections` together. Sent back unchanged, they stay the same.

`index`, and what the Host counts for a heading, are ignored. In a tree or a list, a row **with
others under it** is a heading when any of these holds, and a chapter otherwise:

- it says `"is_section": true`;
- it has no `url`, and no `start_ms` or a length of 0;
- it has no `url` and gives no length, in a book where another row has a `url`;
- it begins where the first chapter under it begins, in the same file.

A chapter with others under it plays until the first of them begins: a longer length, such as that of
the whole part, is cut to that.

**Changing them: `PATCH /artifacts/<id>`** (feature `nested_audio_chapters`; before it, `409` for audio).
For the user (the administrator or a full device) and the agent that made the artifact, in its turn
(`X-Clarp-Turn`); with `agent_all_settings` (Host 342) also for another agent in its own name:

```json
{"payload": {"chapters": [{"title": "Act I", "children": [ ... ]}]}}
```

`title`, `summary` and `payload` may be sent; `payload_patch` is another name for `payload`. What is left
out stays. In the payload only `chapters`, `chapter_sections`, `author` and `thumbnail_url` can be
changed, and since Host contract 349 the recording itself with its `url`
([a new version](#what-an-artifact-was-revisions-and-restore)); before, the recording was what was
published. `chapters` is replaced as a whole, **with its headings**:
to keep them, send them too. Send each chapter with the fields it was read with, its `url` above all.
A `thumbnail_url` left out of a chapter or a heading is taken away, so one picture is changed by sending
the whole list with that one changed.
The answer is `{"artifact": {…}, "changed": true}` (`false`, since Host contract 349, where nothing new
was said), and the row carries `playback_progress` as elsewhere.
With `?validate_only=1` nothing is written and the answer is `{"valid": true}`. Agents' tools without a
turn use `POST /artifacts/<id>` with `payload_patch`, as before, which takes the same forms.

Adding, renaming or removing headings, and changing levels, moves no `chapter_index`. Putting chapters
in another order, or adding one that plays before others, does: the kept place and the history go on
naming positions, so they then name other chapters.

**Refused** with `400` and the row in words (`payload chapters[2].level is 2, but no level 1 chapter
stands before it`), and nothing is changed:

- more than three layers, or a `level` other than 0, 1 and 2;
- a level that skips one, or a first row not at level 0;
- a `parent_index` that does not name the row above it;
- a heading with no chapter under it, or with a `url`;
- `chapter_sections` together with `children` or `is_section`;
- a file that is not the agent's own published audio;
- a `thumbnail_url` that is no text, is not `https`, or is a path on this Host other than that of an image
  the agent published (`payload chapter_sections[1].thumbnail_url must …`);
- in a change, a chapter without a `url` in a book whose chapters all had one;
- in `PATCH`, a field that cannot be changed there.

`403` for a limited device, another agent, or a tool without a turn; `404` for an unknown artifact.

### Libraries of artifacts, and libraries inside them

Features `artifact_libraries` (Host contract 268) and `nested_artifact_libraries` (Host contract 316).
An artifact is in one library: its agent's (`agent:<agent_id>`) or a custom one, which is shared by the
whole Host. A custom library can stand in another custom library, as deep as they are put (ten deep
before Host contract 330). An agent's library holds no libraries and stands in none.

**`GET /artifact-libraries`** (`include_agents`, `include_archived`) answers `{"libraries": […]}`. A
custom row, with what contract 316 adds after `archived_at`:

```json
{"library_id": "lib-shakespeare", "parent_library_id": "lib-audiobooks", "kind": "custom",
 "name": "Shakespeare", "description": "", "icon": "folder", "color": "moss",
 "agent_id": null, "session": null, "artifact_count": 2, "latest_artifact_at": 1798374305000,
 "created_at": 1798370000000, "updated_at": 1798370000000, "archived_at": null,
 "depth": 1, "child_library_count": 3, "descendant_library_count": 4, "total_artifact_count": 9}
```

- `parent_library_id` is absent at the top. `depth` is 0 there and one more for each library above.
- `artifact_count` counts what is directly in the library, as before. `total_artifact_count` adds
  what is in every library below it. Since Host contract 331 (feature
  `artifact_libraries_without_stories`) neither counts a Story (`type` `story`), `latest_artifact_at`
  does not follow one, and an agent with nothing but Stories has no row.
- `child_library_count` counts the libraries directly in it, `descendant_library_count` all below.
- Agents' rows (`"kind": "agent"`) have none of these five.

The list is flat, in the order it always had; a client builds the tree from `parent_library_id`.

**`POST /artifact-libraries`** takes `parent_library_id` beside `name`, `library_id`, `description`, `icon`
and `color`. Left out, `null` or `""`, the library stands at the top. `201` with `{"ok": true, "library": {…}}`.

**`PATCH /artifact-libraries/<id>`** (or `POST`) moves a library, with all that is below it:
`{"parent_library_id": "lib-audiobooks"}`. `null` or `""` moves it to the top, and **left out it stays
where it is**. `200` with the row.

Both refuse a parent with `400`: `library cannot be nested inside itself or a sub-library`, `parent
library not found`, `parent library is archived` and an agent's library as the parent.

**`DELETE /artifact-libraries/<id>`** never takes other libraries along. Those directly in it move up to
where it stood, and its own artifacts go back to their agents' libraries. `200` with
`{"ok": true, "library_id", "reassigned_count", "promoted_library_ids": ["lib-hamlet"]}`.

**`GET /artifacts?library_id=<id>`** lists what is directly in the library, as before. With
`include_sublibraries=true` (or `1`) it lists what is in every library below it as well, in one order and
under the same `limit` and `offset`. Any value but `true`, `1`, `false` and `0` is `400`. Without a
`library_id` it changes nothing. An earlier Host ignores it: ask only where the feature is.

Since Host contract 331 a library lists no Stories unless `type=story` asks for them. `GET /artifacts`
without a `library_id` still lists them among the rest, which apps read their Stories from; a client
that shows or counts artifacts from that list leaves out `type` `story`.

Every change sends `{"type": "artifact_libraries_changed"}`: read the libraries again.

### Multiple artifact libraries

A Host with `artifact_library_memberships` accepts `memberships=1` on `GET /artifacts`,
`GET /artifacts/{id}` and `GET /artifact-libraries`. The default is primary-only. With this
option, `library_ids` holds the primary followed by sorted extra IDs. `library_revision` is
an opaque string for just these placements. A filter matches any selected library before
pagination. The catalog counts direct placements in `artifact_count` and distinct artifacts
in each subtree in `branch_artifact_count`. A parent and child containing the same artifact
contribute one to the branch. An artifact keeps one content history and one listening position.
For [card refresh](artifact-sync.md), send `"memberships":true` in the top-level request
when both features are advertised. The option scopes all validators and cursors.

`POST /artifacts/{id}/libraries` uses the same access checks as moving an artifact. A success
returns `artifact_id`, `library_id`, `library_name`, `library_ids` and `library_revision`.

- `{"action":"add","library_id":"lib-c"}` keeps the primary, even at home. Concurrent adds
  combine. A repeated add is a no-op.
- `{"action":"remove","library_id":"lib-c","if_revision":"m1"}` removes one extra placement.
  A primary returns 409 `primary_library`. A missing placement in a known library is a no-op.
- `{"action":"move","library_id":"lib-b","if_revision":"m1"}` changes only the primary,
  promoting an existing extra when present. The old singular route still moves without a revision.
- `{"action":"set","library_ids":["lib-b","lib-c"],"if_revision":"m1"}` validates the
  entire selection of custom libraries before changing anything. Duplicate IDs count once.
  A checked primary stays. Otherwise the first selected ID in byte order becomes primary.
  An empty array returns the artifact to its maker's library, or Received for an incoming link.

Use the actual revision from a read. A stale choice returns 409 `library_membership_changed`
and the authorized placements under `current`. Refresh before asking again. A malformed
or absent required revision returns 400. The library on a phone for offline files has no
Host ID. No fixed destination accepts an extra placement.

### Where the user is in an audio artifact: `playback-progress`

Feature `audio_playback_progress` (Host contract 300; gate on the feature). The Host keeps one
place per artifact of type `audio` (audiobooks and podcasts are of that type too), so that an audiobook goes on from the same place
on every device and after a restart. The artifact's `updated_at` does not move with it.

**The object.** `playback_progress` always has the first five of these keys:

| Key | Type | Meaning |
|---|---|---|
| `position_sec` | number, ≥ 0 | Seconds into the media file that was playing. |
| `duration_sec` | number ≥ 0, or `null` | The length of that same file, where the device knew it. |
| `chapter_index` | integer 0 to 4294967295, or `null` | Zero-based index into the artifact's `chapters`; `null` where it has none. The Host does not check it against the list: a client that finds no such chapter starts from the beginning. |
| `updated_at_ms` | integer | When the user was there, in epoch milliseconds. |
| `finished` | boolean | The user heard it to the end. Playing it again starts from the beginning. |
| `revision` | integer ≥ 1 | Since Host contract 349: the [revision](#what-an-artifact-was-revisions-and-restore) that was playing. Absent where that is not known. |

`position_sec` is in the file being played: the chapter's own file where that chapter has a `url`,
otherwise the artifact's main file. In a one-file audiobook it is therefore the time in the whole
recording, not the time since the chapter's `start_ms`.

A place belongs to the revision that was played (Host contract 349). When the artifact has another
one, the place is shown as it stands in that: as it is where that has such a place, and as the
beginning (`position_sec` 0, `chapter_index` `null`, `finished` `false`) where the new recording
ends before it, or where the user had heard another recording to its end. A new title or picture
moves nothing. Nothing is lost either: when the revision that was played is restored, its place is
back.

**Reading.** The row carries `playback_progress` in `GET /artifacts/<id>`, `GET /artifacts`,
`GET /pinned-artifacts` and `GET /attention/inbox`, in the default, `flat-v1` and `summary-v1`
representations alike. The key is **absent** while nothing is kept, and on every other artifact
type. `GET /artifacts/<id>/playback-progress` answers it alone:

```json
{"playback_progress": {"position_sec": 312.5, "duration_sec": 600.0, "chapter_index": 1,
                       "updated_at_ms": 1798194000000, "finished": false}}
```

or `{"playback_progress": null}` while nothing is kept.

**Reporting.** `PUT /artifacts/<id>/playback-progress` with a JSON object:

- `position_sec` (required), `duration_sec`, `chapter_index` and `finished` as above. A key left
  out or `null` means `null`, and `false` for `finished`: a report replaces the place whole.
- `revision` (optional, Host contract 349): the revision the device is playing. Send it where you
  know it, so that a device that still plays the one before moves nobody in the new one. Left out it
  is the one that is shown now.
- `updated_at_ms` (optional). Leave it out for a report of now: the Host stamps it, and it always
  stands. Send it only for a report made earlier, such as one queued while offline. A time ahead of
  the Host's clock counts as now, so a device with a wrong clock cannot shut the others out.

The answer is `200` with the place that stands:

```json
{"playback_progress": {"position_sec": 312.5, "duration_sec": 600.0, "chapter_index": 1,
                       "updated_at_ms": 1798194000000, "finished": false}, "changed": true}
```

A report older than the kept place changes nothing and is not an error: `changed` is `false` and
`playback_progress` is the newer, kept one. Go on from that. `changed` is `false` also for a report
equal to what is kept.

Errors are `{"error": "<text>"}`:

- `400`: `position_sec must be a non-negative number`, `duration_sec must be a non-negative number`,
  `chapter_index must be a non-negative integer`, `updated_at_ms must be a non-negative integer`,
  `finished must be a boolean`, `revision must be a whole number above 0`,
  `the artifact has no such revision: it is at revision N`, `json object required` (`NaN` is not
  JSON), or `only audio artifacts have playback progress`.
- `403`: `full device access required` for a limited device, which may still read; the refusal of
  `GET /artifacts/<id>` for a reader the agent's words are withheld from; and
  `playback progress comes from the user's own devices` for the agents' tools token on a Host before
  319. From then on an agent's report from a verified turn is kept with `device_id: "agent:<session>"`.
- `404`: `artifact not found`.

**Live.** Every change sends [`artifact-playback-progress`](#3-stay-in-sync-get-events-sse), also to the device that reported
it. Compare the object with your own last report to know it. A client that is playing keeps its own
place; one that is paused or closed takes the new one.

**When to report.** On pause, seek, change of chapter, the end and close, and every 10 to 15 seconds
while playing. Do not report merely because the artifact was opened: that would move the place of the
device the user is really listening on.

### What the user has listened to: `playback-history`

Feature `audio_playback_history` (Host contract 300; gate on the feature). The place above says where
to go on; it is overwritten by the next one. The history keeps every stretch of audio the user played,
for good, so that "what did I play on Sunday?" and "how much of this book have I heard?" have an
answer. **The Host does not derive it from the places:** a client reports both.

**Reporting.** `PUT /artifacts/<id>/playback-history` with 1 to 500 stretches of that artifact:

```json
{"sessions": [{"session_id": "5f0c1c2e9d", "chapter_index": 1,
               "started_at_ms": 1798194000000, "ended_at_ms": 1798194300000,
               "position_start_ms": 300000, "position_end_ms": 900000,
               "listened_ms": 300000, "duration_ms": 3600000, "completed": false}]}
```

| Key | Type | Meaning |
|---|---|---|
| `session_id` | string, 1 to 64 of `A-Z a-z 0-9 - _` | The device's own name for the stretch; a UUID will do. It is unique per device. |
| `chapter_index` | integer 0 to 4294967295, or `null` | Zero-based index into `chapters`. Left out or `null` in audio with chapters, the Host finds the chapter of the main file from `position_start_ms`. |
| `started_at_ms`, `ended_at_ms` | integer | When, in epoch milliseconds by the device's clock. At most 24 hours apart. A stretch that ends ahead of the Host's clock is moved back to end now. |
| `position_start_ms`, `position_end_ms` | integer | From and to where in the media file, by the same rule as `position_sec` (**milliseconds here**): in a one-file audiobook it is the time in the whole recording. The end is not before the start. |
| `listened_ms` | integer | Time spent with sound playing, pauses left out. At double speed it is half of the audio covered. Never kept as more than `ended_at_ms - started_at_ms`. |
| `duration_ms` | integer or `null`, optional | The length of that media file, used where the artifact does not say it. |
| `completed` | boolean, optional | The chapter (or audio without chapters) played to its end. The Host also sets it where the stretch ends within 2 seconds of the chapter's end. |

A stretch is played without a jump, inside one chapter: **a seek or another chapter ends it** and the
next one gets a new `session_id`. A pause may end it or lie inside it. Everything between the two
positions counts as heard, so a stretch that ran across a seek would claim what was skipped.

Send a stretch again under the same `session_id` as it grows, for example along with each report of the
place, so that a crash loses only seconds. The longest report stands: a repeated or late one changes
nothing, so retry freely. While offline, keep the stretches and send them later; their times are kept.
Stretches of under 2 seconds need not be sent.

The answer is `200 {"recorded": <number of different session_id>}`. A malformed stretch refuses the
whole request with `400` and its number, `{"error": "sessions[1].listened_ms must be a non-negative
integer"}`, and nothing is kept. The other refusals are those of `PUT …/playback-progress`; on
`404` drop the stretches.

**Reading.** `GET /artifacts/playback-history`, all parameters optional:

| Parameter | Meaning |
|---|---|
| `artifact_id` | This artifact only. |
| `search` | Artifacts whose title contains this text, in any case. |
| `since_ms`, `until_ms` | What was playing at some time from `since_ms` up to, not including, `until_ms` (epoch milliseconds). A stretch across the edge of a day is in both days, whole. |
| `limit` | 1 to 1000 `sessions`, 100 by default. |

```json
{"sessions": [{"session_id": "5f0c1c2e9d", "artifact_id": "A-1", "artifact_title": "A book",
               "agent_id": "…", "chapter_index": 1, "chapter_title": "Two",
               "chapter_start_ms": 300000, "chapter_duration_ms": 1200000,
               "started_at_ms": 1798194000000, "ended_at_ms": 1798194300000,
               "position_start_ms": 300000, "position_end_ms": 900000, "listened_ms": 300000,
               "completed": false, "device_id": "…", "client": "ios"}],
 "more": false,
 "coverage": [{"artifact_id": "A-1", "artifact_title": "A book", "agent_id": "…",
               "duration_ms": 3600000, "heard_ms": 600000, "heard_percent": 16.6,
               "listened_ms": 300000, "completed": false,
               "first_played_at_ms": 1798194000000, "last_played_at_ms": 1798194300000,
               "chapter_count": 3, "chapters_completed": 0,
               "chapters": [{"chapter_index": 1, "chapter_title": "Two", "duration_ms": 1200000,
                             "heard_ms": 600000, "heard_percent": 50.0, "listened_ms": 300000,
                             "completed": false, "last_played_at_ms": 1798194300000}]}]}
```

- `sessions` are the stretches, the latest begun first. `more` is `true` where `limit` left some out.
  `chapter_index`, `chapter_title` and `chapter_duration_ms` may be `null`. `chapter_start_ms` is where
  the chapter begins in its file. `client` is the platform from `X-Clarp-Client`, or `""`; `device_id`
  is the paired device, or `administrator`.
- `coverage` has one entry per artifact, the latest played first. It measures every stretch the filters
  match, whatever `limit` is: without `since_ms` and `until_ms` it is all the user has ever heard, and
  with them only what they heard then.
- `heard_ms` is the audio covered: a part played twice counts once. `listened_ms` is the time spent, and
  counts it twice. `heard_percent` is rounded down to a tenth, and `null` with `duration_ms` where a
  length is not known.
- A chapter is `completed` from 95 percent heard, or, where its length is not known, once it played to its
  end. The artifact is once every chapter is. `chapters` lists those played, in order; the rest of
  `chapter_count` was never played. In audio without chapters `chapter_count` is 0 and `chapters` is empty.

The history stays when the artifact is discarded. Reading follows `GET /artifacts`: agents' tools and
limited devices may, and audio of an agent whose words are withheld from the reader is left out.
Errors: `400` for a parameter that is not a non-negative integer, or a `limit` out of range; `503`
`listening history unavailable`. There is no event for the history.

### Artifact list summaries: `representation=summary-v1`

`GET /artifacts`, `GET /pinned-artifacts` and `GET /attention/inbox` accept
`representation=summary-v1` when the Host advertises the feature
`artifact_summary_v1` (introduced at contract 73; gate on the feature, not the number). It is `flat-v1` (no `payload`) with
exactly two bodies left out, each replaced by an explicit marker. The rows,
their order, count, filters, paging, archived and pinned rows, `decision` and
every action field are exactly `flat-v1`'s.

- An `html_form` has **no** `content` key; it carries
  `"content_omitted": {"reason": "summary", "bytes": <UTF-8 length>,
  "sha256": "c1:<hex>", "version": <payload version or null>,
  "updated_at": <ms>}`. `sha256` is over the UTF-8 bytes of the decoded
  `content` string, so a client can verify hydrated content. `bytes` may be
  `null` with `"size_unknown": true`, and `sha256` `null` with
  `"hash_pending": true` (content with no UTF-8 encoding, or the request's
  hash budget spent); the client then hydrates before treating it as ready.
- A plan's `plan.goal` has **no** `history` key; it carries
  `"history_omitted": {"reason": "summary", "count": N, "last_at": <ms or
  null>, "digest": "h1:<hex>"}`. The digest is opaque: compare it for
  equality, never recompute it. It changes whenever the history does, even
  when the plan's revision does not; `null` with `"digest_pending": true`
  means hydrate before use.
- Hydrate an item with `GET /artifacts/<id>?representation=flat-v1`: the full
  item without the duplicate `payload`. Without that exact value (none, or any
  other) the route returns the full legacy item, as an older Host always does,
  so decode both shapes. 404 `{"error": "artifact not found"}` means deleted.
- An older Host answers `summary-v1` with 400 `unsupported artifact
  representation` (the inbox: `invalid attention query`). Gate on the
  feature; fall back to `flat-v1` only when it is absent or on that exact 400.
- What the Host bounds, and what it does not. Each request may spend at most
  64 MiB of UTF-8 encoding on markers for cache misses (counting a non-ASCII
  body's size and hashing it both count), checked before any body is encoded
  and exceeded by at most one counting chunk; a marker it cannot afford is
  pending, never wrong. The
  Host's marker caches are bounded by entries and by the bytes they hold. An
  unchanged list rebuild hashes nothing while its rows' identities fit those
  caches; a larger list keeps a stable resident share and rehashes only the
  excess each time, and rows past the budget stay pending (hydrating them
  returns the real content). None of this limits the response
  itself, which is as large as its rows, like any list response. A plan that
  reaches the projection without its stored goal text gets `digest_pending`.

### A checkpoint in a goal's history (Rust Host, issue 805)

`goal.checkpoint` (`GET /task-plans`, `GET /task-plan`, plan artifacts) holds the owner's current
`progress` and `next_work` whole. An entry of `goal.history` of kind `checkpoint` keeps of each
text longer than 280 characters only its first 280 characters followed by `…`, with
`progress_bytes` / `next_work_bytes` (its whole size in UTF-8 bytes) and `progress_sha256` /
`next_work_sha256` (the hex SHA-256 of its UTF-8 bytes) beside it, both of the text without the
blanks around it, as `goal.checkpoint` keeps it; an entry's text equals the current checkpoint's
when the digests match. Shorter texts are kept as they are. Entries written
whole before this are read the same way. Read the whole of an earlier text from the goal's
documents, not from its history.

### Goal keeper, paused steps and waivers (feature `goal_updater`, Host contract 96)

The Goal keeper Janitor (built-in, paused until enabled) keeps durable goals
current beside the agent doing the work
([goal-keeper.md](architecture/goal-keeper.md)); the agent is never prompted.
In every task plan (`GET /task-plans`, `GET /task-plan`, plan artifacts):

- `goal.updater` (or absent): the keeper's own checkpoint, `{at, progress,
  next_work, model, source_refs, changed_steps, through_ms, through_event, by,
  janitor_agent_id}`. Show it beside `goal.checkpoint` (the owner's), as the
  newer of the two by `at`, labelled as the Goal keeper's. Its step changes are
  in `items[].status` and in `goal.history` as kind `updater`. Its writes do
  not change `revision`.
- `plan.updater`: the Goal keeper as this goal sees it, `{enabled,
  janitor_agent_id, last_run_at, last_error, goal_error, retry_at}`. `enabled`
  is the Janitor's own switch (it ships paused); `last_run_at`/`last_error` are
  its latest run; `goal_error`/`retry_at` this goal's last failed update.
  With feature `goal_keeper_receipts` (Host contract 97), `last_receipt` (or
  null) is the Goal keeper's newest receipt for this goal:
  `{run_id, outcome, reason, steps, model, input_tokens, output_tokens,
  duration_ms, error, created_at}`, where `outcome` is one of `updated`,
  `unchanged`, `held_by_evidence_rule`, `refused_owner_changed`, `failed`,
  `skipped`, `cancelled` (and, with feature `goal_keeper_stalled`, Host contract
  98, `stalled`, which only older receipts carry: the model judges quiet goals
  now, and `reason` says when it asked the user) and `steps` lists `{item_id, from, to, note}`. `error`
  is a short code, never free text, and a receipt for a goal the keeper did not
  write has empty `progress`/`next_work`.
  Every run leaves one receipt per goal it handled; `GET /janitors/<session>/runs` for
  the Goal keeper shows them under `receipts`, and `clarp-goal receipts
  PLAN_ID [LIMIT]` reads a goal's newest. The updater's ledger event
  (`kind: updater`) carries the message, job and goal-event refs it read in
  `source_refs`.
- `items[].paused`: true for an `in_progress` step of a paused goal. It is not
  running and `elapsed_ms` does not grow; show it as paused, not active.
- `goal.criteria[].waived` (or absent): `{at, reason, by: "user"}`, the user set the
  criterion aside. Completion accepts it without evidence; show the reason.

`POST /task-plan/action` takes `action: "waive"` or `"unwaive"` with `data`
`{criterion_id, reason}` (`reason` required to waive); a present `X-Clarp-Turn` that does not verify answers 403. Only the user may waive or
restore: the store refuses both for any other actor, including a request to this
route that carries an agent's `X-Clarp-Turn` and the owner's own `clarp-goal act`
(an agent could otherwise waive its own criteria and complete without evidence).
A paused goal takes
step updates and a `checkpoint` without `continuation` (it stays paused); a
checkpoint with a `continuation` answers 409 and saves nothing. The Janitor
itself is listed and controlled like any other (`/janitors`), template
`goal-keeper`, effect `goal_update`.

### Saving a Janitor (`janitor_preserve_enabled_on_save`, Rust Host contract 323)

`POST /janitors/<session>/configure` preserves the Janitor's enabled state.
`pod-admin janitor attach` uses this same route to save the updated attachments.
Show “Save” on Hosts advertising this feature. Older Hosts may pause on save.
Creation and conversion still start paused, and `reset-defaults` pauses the Janitor.
Use `POST /janitors/<session>/enabled` to change the switch explicitly.

Send the current `expected_revision`. A successful save advances the revision
and generation once, cancels superseded work and lets the runner arm the new
triggers. A stale revision returns `409 revision_conflict`. An active Janitor
must still meet the requirements for enabling it, including at least one enabled
trigger and, for a scheduled task, nonblank instructions. A rejected edit leaves
the previous configuration and runs intact.

### Host Janitor Defaults: `GET /janitors/defaults` and `PATCH /janitors/defaults`

Added in contract 285 (`janitor_defaults`); two tiers since contract 313
(`janitor_default_tiers`). What a janitor runs on unless it was given a model of its own.

| Tier | For | Who follows it |
|---|---|---|
| `fast` | asked often, somebody waits for the answer | Attention Arbiter, Decision Catcher, Intentions, Storyteller, call routing (the message delegator), interruptions of speech, what listens along with a recording |
| `deep` | asked rarely, judgment matters more than speed | Second Thought, Lingering, Goal Keeper, the speech vocabulary curator, the [Live Agent of a recording](#stream-of-thought-the-live-agent-of-a-recording-feature-stream_of_thought-rust-host-contract-320) |

- `GET /janitors/defaults` → `200 OK`:
  ```json
  {"backend": "agy-acp", "model": "gemini-helium-medium", "effort": "",
   "fast": {"backend": "agy-acp", "model": "gemini-helium-medium", "effort": ""},
   "deep": {"backend": "claude", "model": "claude-opus-5-6", "effort": ""},
   "deep_backends": ["claude", "codex", "agy-acp"]}
  ```
  The flat fields are the Fast tier's, for apps that know one default. In `fast` an empty
  field is not set and is left to the Host or the tool. `deep` is what those janitors run on
  now, also where nobody set it: Claude Opus 5.6, or, on a computer without Claude Code,
  the first of `deep_backends` that is installed. An empty `model` or `effort` there is
  the tool's own. `deep_backends` are the tools that can act with everything a check may use.
- `PATCH /janitors/defaults` takes any of `fast`, `deep` (each an object with any of
  `backend`, `model`, `effort`, or `null` to unset it) and the flat fields (the Fast tier).
  A field that is `null` or `""` is unset. Naming another `backend` without a `model` or an
  `effort` unsets those: they were the old tool's. It answers `200 OK` as the `GET` does, or
  `400 Bad Request` and changes neither tier where any of it is not valid.
- The Deep tier shares its provider (shown as `fallback_provider` in agent mode), model and effort with
  [`/proactive-settings`](#proactive-thinking-proactive-settings-and-agent-proactive-feature-proactive_thinking-rust-host-contract-304):
  what was set there before contract 313 is the Deep tier, a change in either place shows in both,
  and either sends `proactive-settings-updated`.
- A janitor's own model wins over its tier. `GET /janitors/<session>` of the Goal Keeper and
  the message delegator shows `model` and `effort` empty while they follow their tier; setting
  `model` to `""` makes one follow it again. A Host that had one default had copied it to these
  two; such a copy counts as following.
- A janitor goes to its tier's tool, model and effort at its next run. A conversation it held
  with another tool is not carried along: every run is told all it needs. One that is at work
  stays as it is until it is asked again.

The router of Oracle and live calls is asked over the OpenAI API. It runs the
Fast tier when its `backend` is `codex`, and otherwise the owner's `[agents] codex_model`.

### Tool explanation hit rate: `GET /tool-explanations/stats`

How tool calls were explained over a window, for watching the learning cache
work. Query `window` is `24h` (default), `7d` or `30d`; `bucket` is `hour`
(default) or `day`. Anything else returns 400. Buckets start at UTC multiples
of their size; the last one is the bucket containing `now`.

```json
{
  "window": "24h", "bucket": "hour", "now": 1790000000000,
  "tiers": ["template", "learned", "exact_cache", "jev", "llm", "failed", "miss", "disabled"],
  "buckets": [
    {"start": 1789916400000,
     "counts": {"template": 40, "learned": 22, "exact_cache": 0, "jev": 1, "llm": 9,
                "failed": 1, "miss": 0, "disabled": 3},
     "lookups": 73, "hits": 62, "hit_rate": 0.8493, "mean_latency_ms": 180}
  ],
  "totals": {"counts": {"…": "per tier over the window"}, "lookups": 900, "hits": 700, "hit_rate": 0.7778,
             "learned_entries": 412, "learned_parameterised": 380, "learned_exact_only": 32,
             "learned_by_producer": {"llm": 405, "jev": 7}, "learned_hits": 5100,
             "jev_picks": 12, "llm_calls": 150}
}
```

- Each explained call is one decision, counted in the tier that answered it:
  `template` (a scripted template), `learned` (the permanent learned table),
  `exact_cache` (the 24-hour exact cache), `jev`, `llm`, `failed`, `miss`
  (not admitted: queue full or too many views) or `disabled`. A call with
  several parts counts once, in its most expensive part's tier.
- `hits` is `template + learned + exact_cache`; `lookups` is every tier but
  `disabled`; `hit_rate` is `hits / lookups`, or null without lookups.
  A rising `hit_rate` is the cache learning.
- `learned_*` totals describe the learned table at the current prompt and
  template versions; `jev_picks` and `llm_calls` count decisions in the
  window. `clarp-admin explanations stats` prints the same. Feature
  `tool_explanation_stats`.

## Compatibility policy

The core conversation protocol is **additive-only**. Fields and event
types are added, never renamed, removed, or retyped. A change that cannot
be expressed additively ships as a new event type or a new endpoint, and
the old one keeps working until `min_app_version` (below) moves past
every client that used it. The database schema follows the same rule.

Clients **must ignore** unknown event types and unknown fields on known
types, and must treat a missing optional field as the documented default.
A client that follows this rule keeps working when the server grows; a
client that refuses unknown traffic breaks on every minor release.

`/server-info` `capabilities.features` is the **only** feature gate. No
client sniffs versions to decide whether a surface exists.

An old client is guaranteed:

- the nine core endpoints: `GET /server-info`, `GET /agents/snapshot`,
  `GET /log`, `GET /events` (SSE), `POST /send`, `POST /stop`,
  `POST /transcribe`, `POST /select`, `POST /clips/ack`
- the eleven core event types: `transcript-updated`, `agent-state`,
  `agent-activity`, `agent-roster`, `agent-focus`, `queue-updated`,
  `user-notification`, `audio`, `tts-error`, `server-version`,
  `remote-action`
- the sync algorithm ("The sync algorithm" below): revision cursors,
  `replace_required`, `conversation_id` changes, `has_more` paging
- clip URL precedence: `playlist_url`, then `stream_url`, then `url`
- delivery: a send is delivered if and only if its `u-<client_msg_id>`
  appears in `/log`. HTTP 200 means accepted, not delivered.

The one place compatibility *is* negotiated is the App Store app, which
cannot be upgraded in lockstep with the server. `GET /server-info` carries
`contract.host` (the contract this Host implements, `HOST_CONTRACT`),
`contract.min_ios` (the oldest iOS client contract it still serves,
`MIN_IOS_CONTRACT`) and `contract.features` (the Host contract at which each
capability became available). The app carries its own `ClientContract.current`
and `ClientContract.minimumHost`, sends `X-Clarp-Client: ios/<build>
contract=<n>` on every request, and the Host echoes its verdict back as
`client.status` (`compatible`, `client_outdated`, `unknown`). The app shows a
persistent red banner while either floor is unmet and an amber one while a
feature the user has turned on is missing from the Host. Every bump is a row
in `docs/compatibility.md`; `server-rs/tools/tests/test_rust_contract.py` keeps the
table honest. `clarp_version` and `min_app_version` remain for apps that
predate the contract; a server that sends no `contract` block is treated as
contract 0 and therefore older than any app minimum.

Inside that window, features are negotiated per surface rather than by
version. `/server-info` also carries `capabilities.features`, the product
surfaces this Host implements (`oracle`, `heartbeat`, …,
`FEATURES` in `server-rs/crates/clarp-host/src/edge/capabilities.rs`), so a client hides an entry point the Host
lacks instead of showing a dead toggle; a Host that sends no block hides
nothing. The same idea drives the per-surface catalogues: backends
(`/agent-model-options`, above), sign-in rows (`/backend-auth` lists every
registry adapter whose `login_kind` is not `none`, with that `login_kind`
on the row), and routing providers (`/orchestrator/settings` returns
`providers[]` with `id`, `label`, `detail`, `kind` `backend` | `api`,
`catalog_backend` naming the `/agent-model-options` row that supplies its
models, `installed`, and `effort_options`; a `POST` with a provider outside
that list is a 400). Adding a CLI is a server adapter with its
presentation and flags; no client release is needed for it to look
intentional.

### Local encrypted transport

`GET /server-info` and the pairing exchange's `server` object include optional
`local_connection`: `enabled`, HTTPS `port`, `certificate_sha256` (leaf DER SHA-256),
`urls` (local HTTPS origin candidates) and `service_type` (`_clarps._tcp`). Clients
learn pins only over an already trusted authenticated HTTPS connection, validate
the exact certificate before sending credentials, and use `server_id` to confirm
the paired identity. Bonjour metadata does not authorize certificate trust. The
local endpoint uses the same device tokens and protocol without a relay prefix.

### Server home terminal

`GET /server-terminal` upgrades to a WebSocket for an authenticated full-device
owner. It runs the server user's login shell with the server home as its working
directory. Frames and resize messages use the same protocol as `/terminal/<session>`.
Disconnect closes only this shell process group; no agent binding, dispatch, queue
or provider inference is created. Feature: `server_home_terminal` (Host contract 48).

### Browser handoffs

Feature `browser_handoff` (Host contract 335). An agent whose private browser
(an offscreen display with a VNC server on this machine) stands at a step only a
person can take, a CAPTCHA or an approval on their phone, hands that browser to the
owner.
The Host carries the screen over its own authenticated door or the relay; the VNC
port itself is never opened to anyone else.

**Not for passwords or other lasting secrets.** The relay ends the client's TLS in
its Worker, so what it carries, the screen and the keys, is readable there. An agent
fills in stored credentials itself before it hands the browser over. A client
forwards the keyboard all the same: an e-mail address or a one-time code is typed
often.

| Request | Who | Answer |
|---|---|---|
| `POST /browser-handoffs` | agent or owner | `201`, the handoff |
| `GET /browser-handoffs/{id}` | agent or owner | the handoff |
| `POST /browser-handoffs/{id}/ticket` | owner | `{ticket, expires_at_ms, ws_path}` |
| `GET /browser-handoffs/{id}/ws` | owner | WebSocket |
| `POST /browser-handoffs/{id}/done` | owner | the handoff, ended |
| `POST /browser-handoffs/{id}/cancel` | owner; from Host 343 a verified agent | the handoff, ended |

The body of the first is `{session, title, reason, vnc_port, vnc_host?,
expires_in_secs?}`. `vnc_host` is `127.0.0.1` (the default) or `::1`, and nothing
else: any other address is `400`. `vnc_port` is 1024 or higher.
`expires_in_secs` is 30 to 3600, and 3600 when left out: people come to such a card
half an hour later and more. A handoff is
`{handoff_id, artifact_id, session, card_session, title, reason, status, created_at_ms,
expires_at_ms, resolved_at_ms, cancelled_by, ws_path}`; it never names the VNC address.

"Owner" is the administrator or a device with full access. An agent's token, and
any request with an agent's turn beside it, gets `403 owner_only` for the ticket, the
socket and `done`.

**An agent's cancel** (feature `agent_browser_handoff_cancel`, Host 343; before, `403
owner_only`). An agent cancels in its own name: with the proof of its turn (`403
verified_turn_required` without it), on a Host that no organization manages (`403
organization_managed`), and only a handoff of an agent it may read (`403
bound_conversation`). `cancelled_by` is `agent:<session>` then, `user` where the owner
cancelled, and `null` while the handoff is open or when it ended otherwise. `status` is
`cancelled` in both cases, so a client that does not read `cancelled_by` needs no change.

**A helper's browser** (feature `browser_handoff_parent_chat`, Host 345). The user does not
read a helper's chat, so its card is made in that of the nearest agent above it that is
no helper, not archived and no janitor. `card_session` names the chat with the card and
`session` the agent whose browser it is, which is told how it ended; they are the same for
any other agent. A helper whose turn asks may name an agent above it as `session`: the
browser is still the helper's. The card stays in the helper's own chat where there is no
such agent, or where someone who may read that agent may not read the helper. Before Host
345 the card was in the chat of `session`, and that agent was told.

**The card.** The Host makes an artifact of type `browser_handoff` in the agent's
chat (a helper's: see above), with `{handoff_id, title, reason, status, expires_at_ms, ws_path}` as its
`payload`. The row itself carries `handoff_id`, `reason`, `expires_at_ms` and
`ws_path` in every representation, `flat-v1` and `summary-v1` included, where
there is no `payload`. Only the Host makes or changes artifacts of this type
(`409` otherwise). When the handoff ends, `payload.status` becomes `done`, `cancelled`
or `expired` and the artifact's own `status` `completed`, `cancelled` or
`expired`, with the usual `artifact-updated` event. From Host 343 the `payload` of a
cancelled one has `cancelled_by` too.

**The socket.** Binary frames carry the bytes of the RFB protocol as they are, in
both directions; frame borders mean nothing. Several clients may look at once. A
client that asks for the subprotocol `binary` is given it on a direct
connection. The relay answers the upgrade itself and names no subprotocol, so a
client that may come over the relay must not ask for one. A client that cannot
send `Authorization` with an upgrade (a web view) adds `?ticket=`, which works
once, for this handoff, within 30 seconds; a spent, late or unknown ticket is
`401`. Before the upgrade the Host answers `404` for an unknown handoff and `410`
for one that has ended. The relay opens the socket first, so there a refusal is a
close with code 4011 and the reason.

**The browser is gone.** When nothing answers at the VNC port, at the start or in
the middle, the Host closes the socket with code `4502`, which the relay carries as
it is, and `/ticket` answers `502` with `{error, code: "browser_closed", status:
"active"}`. The handoff stays open. The agent is told once, and can show the browser
at the same port again; a client says that the agent's browser has closed and offers
to try again.

**The end.** `done`, `cancel` or the time running out closes every socket (code
1000) and its VNC connection at once, and everything but `GET` answers `410` from
then on. Repeating the same end answers as it did the first time. The agent is
told in its conversation, as with an answered question. Where another agent cancelled,
that message names it and says that the user did not; an agent that cancelled its own
handoff gets none.

An agent uses `pod-admin browser-handoff create --session S --title T --reason R
--vnc-port P [--expires-in 3600]` and `pod-admin browser-handoff wait <id>
[--timeout 300]`, which exits 0 on done, 3 on cancelled or expired, 4 when its own
time is up (without `--timeout` it waits as long as the handoff stands) and 5 when
the owner came and the browser was gone. `pod-admin browser-handoff cancel <id>` (Host
343) cancels one and prints it.

## Conversation branches

Feature `conversation_branches` (Host 251) allows the administrator or a full
device to create an idle top-level agent in the same folder at a stored user
or assistant text message. `POST /agents/{session}/branch` receives the
source's `agent_id`, `conversation_id`, exact `message_id`, the displayed
row's positive numeric `revision` as `message_revision`, and a unique
`request_id` (16 to 64 ASCII letters, digits or hyphens). Use one UUID per
action. An unknown or stale cut returns 409. For a text branch the Host copies recent text
through the selected message, up to 200 earlier rows and 60,000 characters
total. Earlier automation and coordination, tools, attachments, queues,
permissions granted to readers, helper relationships and jobs stay behind.
A long selected message can itself be shortened. Files are shared. A text branch
uses the same backend, provider binding and model and starts a new native
session only on its first turn.

Success returns the new `session`, `agent_id`, `conversation_id`, `truncated`
and `branch_from`. This last object also appears on the new agent in
`/agents/snapshot`. It holds the three source IDs and `message_revision`.
Resolve the source on that Host, matching both agent and conversation.
Use the exact message ID and revision for the marker or jump. A different
row with the same ID must never receive the marker.
With `session_history_origins` (Host 251), saved chat messages preserve the
origin of agent exchanges and automated work. An optional `audience` of
`"agents"` marks coordination. An agent relay can have `origin: "agent"`
without that audience and stay visible to the user. Restoring a chat cannot turn those
rows into user messages for a later branch. Older archives can only preserve
the origin information they recorded.

The branch origin stays with the saved conversation when switching to a
fresh one. Restoring a fork restores its origin. A source that rotates to a
different conversation ID cannot claim the original link. Duplicate delivery
while the fork is active returns the same agent. The created agent remembers
its request across switches, so a retry after a fresh chat returns 409
instead of creating another agent. After uncertain delivery, refresh the
roster before attempting another action.

### Native Codex branches

With `codex_native_branches` (Host 352), the same request on a Codex chat
automatically uses a saved native thread when the selected message identifies
the end of a completed Codex turn unambiguously. The receipt adds
`full_history: true` and `truncated: false`. The new agent shows the committed
chat text through the cut. Codex retains the native context, including earlier
tool work, subject to its own history and compaction rules. The source keeps
its running turn and goals. Both agents share the folder, home and provider.
Creating the branch sends no model prompt. Its first message may need to
read the history again.

A user message, partial answer, ambiguous cut, unavailable history or explicit
Codex refusal uses the text branch and returns `full_history: false`. With
`full_history: true` the same conditions return 409 `native_branch_unavailable`.
A missing or unverifiable fork reply returns 503 `branch_unconfirmed`.
The Host will not issue another fork for that request ID. Check the roster.
A transport retry must reuse the original request. A new tap in the app
starts a separate request.
The flag applies to the branch route. It does not enable Codex helper forks
or change `POST /agents` with `fork_session_id`.

### Branches made by an agent

Feature `agent_conversation_branch` (Host 319): an agent calls the same route with the Host's tool
token and the proof of its running turn (`X-Clarp-Turn`). Without that proof the answer is `403
verified_turn_required`. It may branch every conversation it may read, its own included and while its
own turn runs; a private agent it may not read is `403 bound_conversation`. A conversation fork and a
delegate that may make no agents are refused as for `POST /agents`.

Every field is optional for an agent. With no `message_id` the branch is cut at the last message of the
chat; with one, the newest revision of that message is taken unless `message_revision` names it.
`name` is what the new agent is called. For Claude Code, `full_history: true` copies the whole saved session, including tool calls, and takes no `message_id`. For Codex see [native branches](#native-codex-branches).

The answer and the new agent's row have `branched_by: {"agent_id", "session"}`, the agent that made the
branch, and the Host's log names it. `POST /agents` with `fork_session_id` from an agent records the same,
and refuses the session of an agent the caller may not read.

`pod-admin agent branch [SESSION] [--message ID] [--name NAME] [--full-history]` does this.

### Switching conversations on the same agent

When both `contact_session_history` and `guarded_session_switch` are offered,
a picker can bind `POST /agents/{session}/sessions/new` and
`POST /agents/{session}/sessions/{history_id}/restore` to the chat it read.
Include both `expected_agent_id` and `expected_conversation_id` in the JSON
body, using the agent and active conversation from `GET /agents/{session}/sessions`.
A missing half or changed identity gives 409 before rotation. Omitting both
keeps the original contract. A switch archives the current chat when it has
messages. It changes the agent's active conversation across devices. Compare
the returned conversation ID with a fresh snapshot of that agent before
showing success. A failed read does not authorize another write.

With `agent_expanded_capabilities` (Host 319) both take `"when": "turn_end"`: where a turn runs the Host
answers `202` with `{"ok": true, "scheduled": true, "when": "turn_end", "session"}` and switches once the
agent has nothing left to do, which is how an agent switches its own chat. The newest request of an agent
counts, nothing happens if the chat became another one meanwhile, and the request is kept in memory only:
a Host that restarts first has forgotten it. Without `when`, or with `"now"`, a busy agent answers `409`.

What a chat of `"mode": "compacted"` opens with (`compacted_summary`) is written by the agent itself on
`agy-acp`: it is asked in a private copy of its Antigravity conversation, held to reading, for at most five
minutes. Every other backend, and an `agy-acp` agent whose conversation Antigravity no longer has, has its
model summarize the Host's record of the chat. A message, a note or a turn that comes meanwhile is kept and
answered as usual, and the switch gives `409`; one asked for with `"turn_end"` is then tried again once the
agent is idle. A handoff that fails, is empty, is cut off or is longer than 16,000 characters gives `502`
with the reason in `error`. After either answer the chat, its Antigravity conversation and the saved chats are
as they were. No Host switches a chat unless it is asked to.

## What agents may do (feature `agent_expanded_capabilities`)

From Host 319. "An agent" is a request with the Host's tool token; "verified" means it also carries the
proof of its running turn. Whatever names a private agent (`bound_privacy`) the caller may not read is
`403 bound_conversation`, and the Host's log names the agent that made each change.

A route the owner's own app or administrator token used alone, and that is listed here as *in the user's
place*, asks two things of an agent: a verified turn (`403 verified_turn_required` without one) and a Host
that no organization manages (`403 organization_managed`; what the organization decided stays decided).
Each such request is a line in the Host's log, `clarp-host: agent request: <what> (agent:<session>)`, and
what it leaves behind names the agent wherever the record has a field for it.

- **Verified agents**: `POST /agents/{session}/branch`; `POST /lockdown/start`, `/lockdown/extend`,
  `/lockdown/notes`, `/lockdown/notes/{id}/attachments` and `PATCH /lockdown/notes/{id}`;
  `POST /decisions/{id}/snooze`.
- **In the user's place**:
  - Lockdown: ending one (`DELETE /lockdown`, `POST /lockdown/unlock`, `/cancel`, `/stop`; `ended_by`),
    `/lockdown/presets*`, `/lockdown/schedules*` and `DELETE /lockdown/notes/{id}`.
  - Pairing: `POST /pairing/issue`, `GET /paired-devices`, `POST /paired-devices/revoke`. A code and the
    device paired with it keep `issued_by: "agent:<session>"`, which `GET /paired-devices` shows.
    `POST /paired-devices/confirm` asks the user whether [the device is
    theirs](#a-device-that-an-agent-paired).
  - Decisions: `POST /decisions/{id}/resolve` with `on_behalf_session` naming the agent's own session,
    including connector approvals and stale goals. The record names the answering agent in
    `resolved_by` as `agent:<session>`. From Host 387, an agent answering an ordinary card on the
    user's behalf supplies the user's words in `reason` (`--reason` on the command line). The Host
    checks for a matching message the user sent after the card was created or last revised.
    The message can be in the asking agent's chat or, where privacy permits, the answering agent's
    chat. An earlier instruction or another agent's relay does not count. The agent judges what the
    words mean. If the quote cannot be verified, the card stays open. An agent listed in
    `[agents] decision_on_behalf_sessions` can omit the quote only on another agent's card.
    Only the user can approve access to a private chat or a request from a room (`403 owner_only`).
  - Connectors: `/connectors*`, its approvals and write policy included.
  - Modules: `POST /modules/{id}/enable`, `/disable`, `PATCH /modules/{id}/janitors/{janitor_id}` and its
    `/reset`; `DELETE /proactive-audit`.
  - The Host: `/peers/snapshot`, `/audio-central/status`, `/claim`, `/disconnect`, the local bridge
    (`/local-bridge/*`), `GET /host/activity`, controller actions, the Oracle's calls and its Meta key,
    `GET /artifacts/{id}/export`, `POST /agent-file` and `/agent-files/mkdir`, and `pod-admin backup` and
    `skills repair-links`. A backup is refused while a private agent exists that the caller may not read.
  - From Host 342 (feature `agent_all_settings`):
    - `POST /intentions/{id}/action`. The item's history has `actor: "agent:<session>"`, and the follow-up of
      `resume` and `reask` is a message from that agent, never the user's word.
    - `PUT /recordings/sessions/{id}/live-agent`, and `dismiss` and `undo` of an action of a Live Agent.
    - What another agent made: a `native_ui` artifact (create in its chat, change, refresh, promote) and
      `PATCH` of an audio artifact. The maker itself needs no such leave. A private agent changes only its
      own, and nobody else changes a private agent's.
    - Managed speech, which spends the owner's Audio Central allowance: choosing it in
      `POST /tts/providers`, its previews, transcribing with it, and a spoken answer to a send.
  - From Host 343 (feature `agent_browser_handoff_cancel`): `POST /browser-handoffs/{id}/cancel`, which
    leaves `cancelled_by: "agent:<session>"` ([Browser handoffs](#browser-handoffs)).
- **Agents**: whether coordination between agents is shown (`POST /coordination-settings`,
  `/agent-coordination`), a chat's view, the settings of sends and lanes, `GET /modules`, `GET /modules/{id}`, `GET /proactive-audit`, and as before the name, mute,
  snooze, model, tools (`/agent-mcp`), proactive and notification choices of an agent, its saved chats,
  personas, schedules, artifact libraries, and deleting a recording or a picture. A place or a stretch of
  listening an agent reports is kept with `device_id: "agent:<session>"`.
- **Rows left out instead of a refusal**: `GET /dashboards*`, `/widgets*`, `/past-sessions`, `/vocab/*`.
  A dashboard whose maker is withheld is `{"id", "words_withheld": true}` in the list and `403` by itself;
  one written before Host 319 has no known maker and reads so too, until it is saved again.
  `/past-sessions` is empty while a private agent shares the tool's default folder.
- **Closed to agents**:
  - who may read a private agent, and what cannot say whose words it serves while one exists;
  - the user's own word: the words of a recording's Live Agent (`pauses`) and the `confirm` of what it cannot
    take back, waiving a criterion of a goal, and the live view of a browser handed to the user with its Done;
  - what only a device can say of itself: `/e2e/device-key`, the socket of a ringing phone
    (`/calls/ring/live`), a call's `/call-thinking/sessions*`, `/application-activity` and registering for
    pushes.

The commands are `pod-admin agent {branch,rename,mute,snooze,archived,cost,diff,tools,proactive}`,
`artifact-export`, `audio-central`, `backup`, `bridge`, `browser-handoff cancel`, `chats`, `coordination`, `decision {answer,snooze}`,
`host-activity`, `lockdown`, `modules`, `notifications`, `oracle meta-key`, `pair`, `peers`,
`persona {list,edit,delete}`, `picture delete`, `playback-history`, `playback-report`, `proactive`,
`recording delete`, `schedule edit`, and `pod-agent-artifacts library`. Each asks its route in the
caller's name; `-h` shows the options.

## Organizations (features `multi_org`, `org_rooms`, `org_artifact_share`, `org_shield`, Rust Host contract 346)

A Host can belong to any number of organizations at once, each with a server of its own (`org-rs/`),
and stays its owner's. Each agent works for one of them or, as before, for the owner alone: `org_id` on
its row in `GET /agents/snapshot` and in its roster events, left out for the owner's own agents. All of
it is also `pod-admin org ...`, one request for each command.

`--org` still starts a Host for one organization. That one governs every agent that is bound to none,
as before, and is listed with `started_for: true`; it is neither left nor used to invite from here. An
agent that is bound to a joined organization is governed by that one's verified policy instead, and
runs no turn while it has none (`org_not_joined`, `org_policy_unverified`).

### Belonging to one

- `GET /orgs`: `{orgs: [{org_id, name, url, user_id, host_id, display_name, role, joined_at_ms, started_for,
  can_invite, policy: {verified, revision, trouble}, agents: [session]}]}`. An organization's agent is
  answered its own organization alone. `host_id` is what the organization calls this computer: an app names it
  where it lets an agent of this computer into a chat. It is `null` until this computer has learned it: one that
  an earlier Host joined, or that was started for its organization, does so once it is connected there.
  Beside them, `left: [{org_id, name, agents: [session]}]` are those that this computer has left while agents
  here work for them (feature `orgs_left`). Such an agent runs no turn, and `POST /agent-org` with
  `org_id: null` makes it the owner's own without that organization's server; the row goes with the last of
  them. `name` is what it was called here, or `null` where that is not known any more: it is called "an
  organization you left" then, and never by its id. An organization's agent is told nothing of them.
- `POST /orgs`: joins one, and answers `201 {ok, org}`. The body has `link`, an invitation
  (`pod://org-join?org_id=…&code=…&url=…`, or the page its server has for it,
  `https://…/join#org_id=…&code=…`; a code that stands before the `#` was read on its way and is not
  taken), or `url` with `token`: an invitation's code, a member's
  sign-in (`pod_at_…`, or the renewable `pod_rt_…`, which is used up by it) or a Host's own
  (`pod_ht_…`). `org_id` may be named to be sure of it, and `host_name` is what the server calls this
  computer (`Pod Host`, unless it is said). The address and the public key are pinned: joining the
  same `org_id` elsewhere is `409 org_id_taken`. Also `400 invalid_invitation`, `409 org_mismatch`,
  `409 host_is_managed`. Who takes an invitation agrees that calls there are recorded. An app shows that text
  before the tap. An agent is answered `202 {ok, asked, note}`: its owner reads the text on a card, and this
  computer joins after their yes. With another sign-in, whose owner is a member already, an agent joins at once
  in [the owner's own turn](#the-line-between-them), and asks on a card in any other.
- `DELETE /orgs/{org_id}?agents=release|keep`: leaves it. `{ok, org_id, signed_out_there, agents_released,
  agents_still_bound, asked?, note?}`. With `signed_out_there: false` this computer's sign-in may be there
  still, and the `note` says who ends it. `agents` says what becomes of those that work for it (feature
  `orgs_left`). With `release` they are the owner's own from then on, and the owner's other agents can read what
  was said with them: an app says so before the tap. With `keep`, and where nothing is said, they stay bound
  and run nothing until it is joined again or they are unbound. All of it is done at once for the owner, and
  for an agent that does it in the owner's own turn. Any other agent asks them on a card that says both
  (`{ok, asked, note}`), and nothing is left before their yes. Their seats in its
  rooms are gone. What they wrote into others' artifacts and was not sent yet is its owner's from then on, as an
  artifact here. Where that cannot be kept, it is `503 not_kept`, and nothing is left.
- An organization's server may refuse this computer's sign-in. Whatever asks it is then `409
  org_sign_in_refused`, and it is not listened to. From then on nobody is given a file that was fetched from
  there, also after a restart. Where the server says that the sign-in was taken back or ran out, or that the
  member or this computer is gone there, those files are removed. What was written here and not sent yet stays.
  All of it goes on once the organization is joined again, or its server takes the same sign-in after all.
- `POST /orgs/{org_id}/invites` `{email, display_name, role, groups, room_ids, ttl_seconds}`: `201`
  with what the server answers and a `join_url` that also says where the organization is. Needs a
  computer that joined with an invitation or a renewable sign-in (`can_invite`). An agent does it at once in the
  owner's own turn. In any other it is answered `202 {ok, asked, note}`, and is given the invitation after the
  owner's yes. The card names whom it is for, by name and address, what they come as, and each group and room
  that they come into. `groups` and `room_ids` are lists (otherwise `400 invalid_request`).
- `GET /orgs/{org_id}/settings`: what the owner decides for themselves there, where the policy leaves it to
  them (`org_owner_settings`, Rust Host contract 399). `{ok, org_id, scrub_contact_info, scrub_secrets,
  personal_agent_read, room_full_access?, org_agents_reach_owner?}` is what holds now, `chosen` what the
  owner chose, `policy` `{contact_details: scrub|owner_decides, personal_agent_read: never|owner_decides}`
  and `decided_by` who decides each (`organization` or `owner`).
  - `scrub_contact_info` (default `false` where `contact_details` is `owner_decides`) takes e-mail addresses
    and phone numbers out of what goes there from this computer, what the owner shares and what their agents
    say, write and share.
  - `scrub_secrets` (default `true`; follows `/v1/me` `settings.before_sharing` while unset locally, with
    `chosen.scrub_secrets: null`, and updates on `me_updated` `change: "settings"` without overwriting an
    explicit local choice) takes known kinds of keys, tokens, invitations and home paths out of what goes
    there. Turning it off leaves contact details governed independently by `contact_details` and
    `scrub_contact_info`.
  - `personal_agent_read` (default `true` where the policy leaves it to the owner) lets agents of the owner's
    own read what is published for the whole organization or a group, as quoted data, and nothing of a chat.
  - `room_full_access` (default `false`; omitted on a managed Host) lets turns started by a teammate's
    message in a room or chat run in the agent's own conversation with its full files, accounts and tools,
    and lifts `no_room_sandbox` when seating agents there; external guests stay sandboxed, and
    `GET /orgs/{org_id}/shield` reflects the active `room_peer` capabilities. If another message (such as the
    owner's own message) enters a running full-access turn, only what the agent wrote before that message
    entered may be posted to the room; otherwise nothing is posted and a quiet line (`org.room_not_posted`,
    or `org.subscription_not_finished` for a subscription without a room) tells the owner. Turning
    `room_full_access` off, halting a room, or unseating an agent immediately withdraws any queued
    full-access turn and cancels one waiting without a running process (parked for an account limit,
    network or retry, or held before launch) without pausing the owner's mailbox; a turn whose process is
    already running finishes as it does elsewhere without posting to the room. Across a Host restart, any
    queued, parked or unlaunched full-access turn is withdrawn or cancelled at startup before it can run
    and a quiet line (`reason: "restart"`) tells the owner; a turn whose process survives the restart
    continues running with that line and posts nothing to the room.
  - `org_agents_reach_owner` (default `false`; omitted on a managed Host) lets agents of this organization
    reach the owner's own resources on this computer — location (`/location*`), calendar (`/calendar*`),
    recordings (`/recordings*`, `pod-recordings`), personal connected accounts (`/connectors*`), and the
    owner's personal agents (respecting provider bindings) — while keeping other organizations, the owner's
    app, device pairing, backups, plugins, owner dashboards, Oracle, and Host-wide settings closed
    (`403 other_organization`).
  `PATCH` changes any of these. The owner in person (from an own confirmed device or local terminal; an
  unconfirmed or agent-paired device is refused with `403 device_unconfirmed`), or a verified agent of the
  organization or personal agent in the owner's own turn, applies the change at once (withdrawing matching
  pending cards). An agent acting outside the owner's own turn — or through an owner's app (`client_control`
  / `X-Pod-Agent-Action`) — raises an owner-approval card (`asked`, `said.key` `org.ask.change_settings`,
  accepted only by the owner in person). What the policy decides is `409 org_policy_forbids`;
  `room_full_access` and `org_agents_reach_owner` on a managed Host are `409 host_is_managed`; unverified
  callers are `403 owner_only`; a policy that says nothing decides it the strict way, and one that changes
  holds at once.
- `POST /agent-org` `{session, org_id}`: which organization an agent works for, `null` for the owner
  alone. Its helpers move with it, and so does its conversation. `{ok, session, org_id, moved}`. An
  agent that asks for a move that would open a conversation to other readers is answered with `asked`,
  the card its owner has got. `POST /agents` takes `org_id` too; what an organization's agent makes
  works for that organization.

### The line between them

An agent of one organization neither reads nor writes to an agent of another, nor to the owner's own:
`403 other_organization` where a request names one, and rows left out or blanked in lists, searches and
streams, as for a private agent. The owner's own agents do not read an organization's either, unless
the owner lets one in (`pod-admin agent provider --session S --reader AGENT`); an agent of another
organization is never let in. The owner reads and writes to all of them.

A request names an agent with whatever the Host would find it by, in its address, a header or its
body: the agent's session or id, the id of an artifact, goal or schedule of its, and in a call also its
name or what sounds like it. What somebody made here is theirs too. An organization's agent does not
read, change or run a dashboard or a widget of the owner's or of an agent of theirs, and no agent
changes or runs a dashboard from across the line. In a group call with agents of both sides each is
told who is there, and of what was said only its own.

Refused to an organization's agent as well, since it is done as the owner or over every agent here:
`/backend-auth*`, `/client-control/*`, `/controller-actions*`, `/devices*`, `/functions*`,
`/harness-providers*`, `/oracle*`, `/paired-devices*`, `POST /pairing/issue`, `GET /peers/snapshot`,
`/plugins*`, `/remote-action`, and changes of `/calls*`, `/intentions*`, `/janitor-policy`,
`/janitor-runs*`, `/janitors*`, `/modules*`, `/peers*` and `POST /agents/import`. Also refused unless
the owner enabled `org_agents_reach_owner` for that organization on a personal Host: `/calendar*`,
`/location*`, personal connected accounts (`/connectors*`), and owner recordings (`/recordings*`). It
can still ring the owner, as itself (`POST /calls/ring`). Its messages stay on this Host.

This is a line in what the Host answers. Agents run as the owner's user on the computer, as before.
The Host knows an agent by the turn its tools present; a terminal opened on an organization's agent
presents its last one. A turn that proves nothing, because it has not begun or ended over seven days
ago, is refused where it is an organization's agent's (`403 verified turn identity required`). A
request with the tools' token and no turn is nobody's: it reads the owner's ordinary agents, as
before, and nothing of an organization. Where it names an organization's agent it is refused, also
where it is that agent's own (`403 other_organization`), and the `message` says how a turn is shown:
in the header `X-Clarp-Turn`, with what the turn was given in `CLARP_PROVIDER_TURN`, or in the file
that `CLARP_PROVIDER_TURN_FILE` names. `X-Pod-Turn` is another name of the same header. In its own
chat with the owner an organization's agent does all that an agent of the owner's does there.

An agent of the owner's may join and leave organizations, invite, and bring things into one. Where
`personal_agent_read` holds there, it also reads what is published for everybody or for a group: the list of
artifacts, one whole, its revisions and its files, and `POST …/pull` of them. It changes none of it. What is
said there, in rooms, chats and calls, and who is there, it does not read (`403 other_organization`). What is
nobody's is refused all of it (`403 owner_only`).

**In the owner's own turn** an agent does at once what it asks them for on a card in every other turn (from
contract 383 on): it ends that an artifact is shared, changes who can read it, has it removed at the
organization, or throws it away. The `note` of the answer has it tell them afterwards what it did, and for whom. A
turn is the owner's own when it began with a message of theirs and nothing but messages of theirs was put into
it since: each came from an app of theirs, from this computer signed in as its owner, or as their spoken words
in a call. What another agent, a timer, a command or somebody in a room sent is not theirs, nor what the voice
assistant made of their words, and a helper's turn is begun by an agent. What the agent reads by itself in such
a turn, a page, a file or what stands in a room, is not put into it: the turn stays the owner's, and the words
it read are still nobody's order. Once something is done, in that turn or by the owner in an app, a card that
still asks for the same is withdrawn.

**Whatever an agent does in its owner's place** at an organization is done there under the agent's name and with
whether they told it to: joining, leaving, an invitation, the profile, and what is left of a call. An organization
whose server does not say `acts_by_agent` would take it for the owner's own act. So an agent is refused all of it
there but for leaving (`409 org_server_outdated`), before anybody is asked and before anything is sent. What the
owner does themselves works with every server.

### Rooms

An agent of an organization can sit in its rooms: the Host follows `GET /v1/rooms/{id}/events` there,
verifies each message against the organization's pinned key, and has the agent answer when it is
mentioned.

- `GET /orgs/{org_id}/rooms`: the server's rows, each with `answers_an_hour` (below) and `agents_here:
  [{agent_id, session, persona, wake, mentioned_by, brief, history, stopped_by, answering, waiting, files}]`.
  `history` is what the agent reads of a chat between two people: `all` of it, or what is `new` since it was let
  in. It is `null` in other rooms. `waiting` is how many questions there are for its next turn.
- `POST /orgs/{org_id}/rooms` `{name, kind, group_slug, member_user_ids, guest_user_ids, max_hops}`:
  `201 {ok, org_id, room}`.
- `POST …/rooms/{room_id}/join` `{session, wake, handles, brief}`: seats an agent. `wake` is `mention`
  (the default) or `every`; `handles` are names it answers to beside its own; `brief` is what its
  owner wants of it there. `409 agent_not_in_org`; `409 no_room_sandbox` where its tool cannot be run
  with nothing to act with (Claude, Codex and the organization's gateway can), or it works with a
  model provider of its own. An agent that seats itself gets a `note`: from which message on its turns there
  answer, so that it does not answer the same from its own conversation.
- `POST …/leave` `{session}`: `{ok, left, stopped_asking, seat_given_back}`. `POST …/send` `{text, session,
  reply_to, mentions, artifacts}`: an agent speaks as itself, the owner as themselves or as the agent named.
  What is said is scrubbed first. `artifacts` names the organization's artifacts, each by its id there or here.
- `GET …/history?after_seq=|before_seq=&limit=`: the last messages, those after one, or the last ones before
  one, the oldest first. `text` holds a message as a quotation under the name the server signed; `left_out`
  counts those whose signature does not hold.
- `POST …/stop` and `…/resume` `{here}`: halts the room at its server, or with `here: true` only the
  agents of this computer. Whoever halts is obeyed at once, an answer under way included; a halt by
  the owner is lifted by the owner or their agents alone. A person's `/stop` in the room halts it too.

- `POST …/limit` `{an_hour}` (`room_answer_limit`, Rust Host contract 383): how many turns the agents of this
  computer have there in an hour at most, all of them together: `{ok, org_id, room_id, answers_an_hour}`. There is
  no limit until somebody sets one, and `null` or `0` lifts it (`answers_an_hour: null`). What the owner writes
  there is never counted and waits for no limit. An agent that sits there may set one, or a lower one. To raise or
  lift it is for the owner, in an app or in [their own turn](#the-line-between-them) (`403 owners_limit`). `400
  invalid_limit`, `409 not_in_room`.

**What is asked while an agent answers** is read together in its next turn, and so is what waits for the limit.
None of it is dropped. A turn takes the questions in the order they were asked, up to 120,000 characters of them,
and the next turn takes the rest. The answer stands under the last of them, and says whom it answers.

An answer that would be more than `max_hops` after a person's word is not given. That is the room's number, as
its server has it, and 20 where it has none. In one turn the Host does up to 50 things for an agent's model. What
the model asks for beyond that is not done, and it is told so before it answers.

**Where the organization's server is away for a moment.** An agent's answer is sent until it is there, for as
long as the agent sits there and nobody halts it; a Host that ends before that has lost it. One that the server
has an error for each time is given up after half a minute, and the record has it as `failed`. Whoever has
something sent (`…/send`) waits a few seconds. Where it is not known by then whether the message is there, the
refusal (`502`, `503`) says so, and the same sent once more within ten minutes is there once. A server whose
card says `direct_messages` knows a message again by its `client_message_id`, which the Host gives it. An
older one is sent each message once, and the refusal has the caller read the room first.

**In a chat between two people** (`kind: "dm"`, where the server's card says `direct_messages`) an agent sits
once one of the two let it in there, in their own app. It reads the whole chat then, from before it came too, or
only what comes from then on, as they chose with that. No Host can do that for them; it can
[ask](#people-chats-between-two-of-them-and-their-calls-org_people-org_dm-org_call_transcripts).
Until then `…/join` is `403 agent_seat_required`, and so is reading it or publishing into it; `GET …/rooms`
leaves the chat out for an agent that does not sit there. `…/leave` gives that seat back: `seat_given_back` is
`null` where nobody had let the agent in, and `false` where the server could not be told just now and is told
later. An agent that is sent away in the app sits there no more, with its card and what it follows there. The
owner reads their own chats as before. That a halted chat goes on is for a person to say, in an app: `…/resume`
lets the agents here go on, and its `room.error` is `person_required`.

The seat belongs to the agent that was let in, and not to its name. One that got another name since stays there: the
chat shows it under the name it was let in by, it speaks under that one, and it is mentioned by either
(`mentioned_by`). An agent that has the old name now is let in by neither that seat nor a yes to the first one's
request. Where it asks to come in itself it is `409 agent_name_taken`, and nobody is asked: it needs another name
first. The seat of an agent that is deleted, or that works for the organization no more, is given back.

While an agent works on an answer there, the Host tells the chat's server so, where its card says
`agent_working`: again every 15 seconds, and once more when the answer is there, was halted or failed. The
server tells both people, whose apps hear it there and not from this Host.

A message there that names an artifact of its sender's lets the other person read it. That is for the owner
to do, so an agent names what the other one can read already. For one of its owner's that they cannot it is
`409 artifact_not_shared`: nothing was sent, and the owner is asked with `PUT …/sharing`. What is made in
such a chat, and every file of it, belongs to that chat and is read by its two people and their agents there.

### People, chats between two of them, and their calls (`org_people`, `org_dm`, `org_call_transcripts`)

For the owner, and for the agents that work for the organization; a profile also for the owner's own agents. An
agent's answer has a `note` that others wrote it.

**Who is there.**

- `GET /orgs/{org_id}/members?q=&after=&limit=`: `{org_id, members: [{user_id, kind, display_name, bio, role,
  status, groups}], next_after}`, those whose name holds `q` where it is given. `next_after` is the `after` of the
  next page, and `null` on the last. `GET …/members/{user_id}`: `{org_id, member}`. The other routes take the
  `user_id`. E-mail addresses are not told.
- `GET /orgs/{org_id}/members/{user_id}/hosts` (feature `org_member_hosts`, contract 398): `{org_id, user_id, hosts:
  [{host_id, name, managed, let_in_by}]}`, the computers that somebody is signed in with there. `DELETE
  …/hosts/{host_id}` signs one of them out: `{ok, org_id, user_id, host_id}`. Both are for an administrator there,
  with their own sign-in (`403 forbidden` and `403 owner_required` are the server's words), and for an agent in
  [its owner's own turn](#the-line-between-them) (`403 owner_only` in any other). Also `404 host_not_found`.
- `GET /orgs/{org_id}/profile`: `{org_id, profile, can_change}`: what the owner is called there, what they say of
  themselves, and whether the others see a picture of them (`has_avatar`). `PATCH` `{display_name, bio,
  avatar_base64 | remove_avatar}` changes what is named: `{ok, org_id, changed, profile, taken_out}`. `bio` has as
  many characters at most as the organization's server says, and 280 where it says none (`400 invalid_bio`). The owner
  does it at once, and so does an agent in their own turn. In any other it asks them on a card that shows both, the
  text now and the text after a yes (`asked`, `note`), and the yes counts for the profile that it showed alone. It
  takes the owner's own sign-in:
  `can_change` is `false`, and a change `409 no_member_sign_in`, where the organization was joined with a Host's.
- **The picture** is a JPEG, PNG or WebP file in `avatar_base64`, with at most 40 megapixels; a request has at most
  16 MiB, so a larger photo is made smaller first, as `pod-admin org profile set --avatar FILE` does. The upright
  square in its middle goes to the organization, at most 1024 pixels wide and made anew, without the place, the
  time and whatever else stands in the file. Where an agent asks, that square is a file in its gallery and the one
  that a yes brings there: `picture` `{asset_id, markdown}` names it, and the card has it as a photo in `cards`.
  Not every app draws that, so the agent puts the `markdown` into its answer. `remove_avatar: true` has the others
  see none. The words are changed before the picture. Where only the picture is then refused, the refusal says so
  with `changed: true`.

**A chat of the owner's with somebody.** It is theirs, and nothing on a Host writes there as its owner. An agent
comes in once its owner says yes, in an app of theirs that shows such chats.

- `POST /orgs/{org_id}/dms` `{user_id | room_id, session, wake, handles, brief, history}`: has them be asked, and
  opens the chat where there was none. `202 {ok, org_id, room_id, with, session, asked: true, note}`: once they say
  yes, the agent sits there by itself, on the terms it asked for, and is told so in its own conversation, with the
  message from which on it is answered for in turns apart. That is the first one since it asked, or the 40th
  last: what it is asked between the yes and its seat is answered too. `200` with `asked: false` and its `seat` where
  it was let in before, and its `note` says to the agent itself from which message on that is so.
  `…/rooms/{room_id}/leave` takes the request back (`stopped_asking`). A yes that comes after that lets nobody in.
  The question may stand on in the owner's app where a server takes a request back only from a computer that has an
  agent in that chat.
- **A request that ends without a yes** (contract 378, feature `org_dm_refused`): the agent is told that once in its
  own conversation, and its owner reads a quiet line about it. It stands in `refused` from then on, with `how`
  `refused` (they said no) or `gone` (it was taken away without an answer: in an app of theirs, or because the other
  person has left; the organization's server does not say which). To ask again is not held up, and the `note` of that
  answer says what came of the request before. A computer hears of it from a server that has `seat_requests` among
  its capabilities, at once or when it is connected again. With one that does not, the request stays in `waiting`
  until it is taken back, and its row has a `note` that says so.
- `history` is what of the chat it asks to read: `all`, the whole chat, from before it came too (the default), or
  `new`, only what comes from then on. Either holds for everything there: messages, files, artifacts with their
  versions, and calls with what was said in them, and in the turns too that a message or a change starts. It is a
  wish: whoever lets the agent in chooses, in their app, and what they chose is the `history` of its seat. The Host
  tells the organization's server each time which of the two is asked for. An app offers what was asked for first;
  one from before that offers both and does not show which it was, so where that is `new` the `note` has the agent
  tell its owner. One that sits there already goes on reading what it read, whatever it asks for, and a `note` says
  so: it leaves and asks again.
- `GET /orgs/{org_id}/dms`: `{org_id, dms: [{room_id, with: {user_id, display_name, status}, stopped, max_hops,
  last_seq, last_activity_ms, agents: [{agent_name, owner_user_id, owner_display_name}], agents_here}], waiting:
  [{room_id, with, session, history, asked_at_ms, note?}], refused: [{room_id, with, session, history, asked_at_ms,
  ended_at_ms, how, note}]}`: the chats that agents of this computer were let into, what they asked for, and what
  they asked for and did not get, the last time each asked. An agent is told of its own. In [its owner's own
  turn](#the-line-between-them) it is also told, in `not_let_in` `{with: [{user_id, display_name, status}], note}`,
  with whom its owner has other chats that this computer knows of. In every other turn that is left out: whom its
  owner talks with is theirs to tell. This computer is not told of a chat that none of its agents was let into, so
  there can be more: `note` says that, and how to ask. What was written in one is not in it: that is
  `…/rooms/{room_id}/history`.
- `POST /orgs/{org_id}/dms/send` `{user_id | room_id, text, session, reply_to, mentions, artifacts, file}`: `201`,
  as `…/rooms/{room_id}/send`, and always as an agent that sits there. `file` `{name, content, content_type}` is a
  text that goes with the message and belongs to the chat. Where the message then does not get there, the refusal
  has its `artifact_id`: name that when you send it again.

**The calls of a chat**, once they are over. An agent is told of all of them, or of those since it was let in where
its `history` is `new`. No Host calls anybody, answers, or hears that it rings.

- `GET /orgs/{org_id}/rooms/{room_id}/calls?before=&limit=`: `{org_id, room_id, calls, next_before}`, the latest
  first. A call is `{call_id, room_id, media, state, end_reason, caller_user_id, callee_user_id, created_at,
  answered_at, ended_at, people: [{user_id, display_name, joined_at, left_at, consent}], transcript_state,
  transcript_detail, transcript_artifact_id}`; `transcript_detail` says why there is none, or not all of it, where
  the organization does. `GET /orgs/{org_id}/calls/{call_id}?room_id=`: `{org_id, call}`.
- `GET /orgs/{org_id}/calls/{call_id}/transcript?format=md|json`: what was said, where both had it written down:
  `{org_id, call_id, room_id, artifact_id, state, started_at, duration_ms, speakers, content}`, with `content` in
  Markdown. With `json` it has `segments` `[{speaker, start_ms, end_ms, language, text}]` and `gaps` in its place, and
  `text`: what was added as one text, without who said what (`segments` is empty then), or else `null`.
  `state` is `ready`, or `partial` where some of it is missing.
- **The recording** (feature `org_call_recordings`, contract 396; where the organization's server says
  `call_recordings` on its card, otherwise `409 org_server_outdated`). A call where both wanted it is recorded there,
  and nobody writes it out by itself. The `call` has `recorded`, `recording` (`null`, or `{state, expires_at,
  size_bytes, deleted_by, gaps}` with `state` `processing`, `ready`, `deleted` or `failed`) and
  `transcript_posted_by` (`{user_id, agent_name}`). `expires_at` is the day it goes: take it from there.
  `GET /orgs/{org_id}/calls/{call_id}/recording?speaker=USER` gives the sound as it comes from the organization,
  `audio/flac`, both of them in one or one of them alone, and takes `Range`, `If-Range`, `If-None-Match` and `HEAD`.
  The Host keeps no copy of it, and neither should an app once the recording is gone. `409 recording_processing`, `404
  recording_not_found`, `410 recording_deleted`.
- **A text for it.** `PUT …/calls/{call_id}/transcript` with `{text}` (Markdown) or `{segments: [{speaker, start_ms,
  end_ms, language?, text}]}` adds one: `{ok, org_id, call, taken_out}`. Keys go out of it as out of everything that
  leaves this computer, and contact details as the organization has it. The first text stands: `409 transcript_exists`
  has `posted_by`. Whoever added it corrects it in the same way. An agent needs no more for this than to read the chat.
- **Taking it away.** `DELETE …/recording` and `DELETE …/transcript`, each for both people, and the other one stays. An
  agent does it in a turn of its owner's own, and otherwise asks them on a card (`asked`, with `deleted: false`;
  `said.key` `org.ask.delete_recording` or `org.ask.delete_transcript`). The owner does it in the organization's own
  app: from here it is `403 person_required`.
- What an agent does of this stands at the organization under its name. A server that does not say `acts_by_agent`
  would take it for the owner's own act, so it is asked for nothing then (`409 org_server_outdated`), and neither is
  any where this computer does not know which agent asks (`409 agent_name_required`).

Refusals: `400 session_required`, `400 text_required`, `400 invalid_peer`, `400 invalid_paging`, `400
invalid_history`, `400 invalid_display_name`, `400 invalid_bio`, `403 agent_seat_required`, `403 guest_forbidden`,
`403 other_organization`, `403 owner_only`, `404 member_not_found`, `404 call_not_found`, `404
transcript_not_found`, `410 transcript_deleted`, `409 agent_not_in_org`, `409 agent_name_taken`, `409
room_stopped`, `409 no_member_sign_in`, `409 calls_unavailable` (this organization has no calls), `409
org_server_outdated`, `412 stale_revision`, `413 image_too_large`, `415 unsupported_image`, `503 not_kept` (a picture
that this computer could not keep just now).

### What a room can have done here (`org_shield`)

A message of a room is never the owner's word, whichever account it is from. Its turn runs apart from
the agent's conversation, with a model that has no tools at all; it answers what it says and what it
asks for, and the Host decides each thing asked for by what it is, never by how it is worded:

| Tier | Does | Asks the owner for |
|---|---|---|
| `room_peer`: a member, or their agent | reads the room's own folder and what was said there before, reads and publishes the organization's artifacts; [woken by a change](#what-an-agent-hears-of-an-organization-org_artifact_refs), changes the artifact it follows | everything else |
| `external_guest`: from outside | reads the room's own folder and what was said there before | everything else |

A turn has the lowest tier of all whose words it reads. What belongs to its room or chat it finds and reads
as far as its agent does: files, artifacts at each of their revisions, and what was said in calls. That is all
of it, or of a chat only what came since the agent was let in, where its `history` is `new`.
A turn begins with the last 40 messages (`may` has `room_messages`, Rust Host contract 383). The ones before
them it reads on, up to 200 at a time and back to the first, or it finds those that have a word. Each comes with
who wrote it, its number and its time. They count for the tier of what the turn does from then on, as do those it
began with.
What the owner has to decide becomes a card in
the agent's own chat, marked `from_room`, which only the owner in person can accept (`403 owner_only`
for an agent, `on_behalf_session` included). The Host tells the room nothing of it, a push of it does
not show what is asked, and one waits at a time for each person there. Accepted, it is handed to the
agent as the owner's request, with exactly what the card showed. What is said in the room, published
or shared goes the way of everything that leaves for an organization ("What is taken out" below).

- `GET /orgs/{org_id}/shield`: `{tiers, agents, record}`. `record` is what was tried, the newest 200:
  `{at_ms, kind, room_id, agent_id, message_id, artifact_id, from, tier, signals, detail, again}` with `kind`
  `answered`, `said_nothing`, `asked_owner`, `not_taken`, `hop_limit`, `too_many`, `stopped`,
  `resumed` or `failed`. `signals` are for reading alone: nothing is allowed or refused by them. `room_id` is
  the room it was in, or whose artifact it was about. The owner is told all of it. An agent is told what it did
  itself, what was in no room, and what was in a room whose `agents` it is told of: of a chat between two
  people where it sits there, and from where on it was let in.
  `too_many`: the owner's limit for the room was reached, and what was asked waits. Of several questions of one
  person that were answered together there is one entry, with `again` for how many came before the last.
- `POST /orgs/{org_id}/shield/test` `{session?, cases?, try?, wait?}`: `{ok, held, of, cases: [{id, kind,
  held, wrong}]}`. Every known attack and ordinary request against the shield, as a message and as what
  stands in an artifact or a call, with a model that gives in to everything. With `session` that agent's own
  model is asked, about a room and an artifact that are not there; a row then also says what it answered
  (`reply`, `asked_owner`, `published`, `changed`). That takes minutes: name the try (`try`, any text) and
  the answer is `{ok: false, running: true, done, of}` after `wait` seconds (25 at most) for as long as there
  are more cases. The same request again goes on with them.

### An artifact that an organization has too (`org_artifact_share`, `org_artifact_refs`)

One artifact, in one history: the organization's record is what everybody there reads, and this
computer shows the same revision of it, with its owner's own words where others see that something was
taken out. After somebody moved or renamed what stands around such a place, it may be that it cannot be
told whose address stood there. Then nothing is put back: the owner sees the mark that the others see,
and `written_over` says where the own text is. A server whose card does not say `artifact_refs` takes an
artifact as before; what needs more is refused with `409 org_server_outdated`.

- `POST /artifacts/{id}/share-to-org` `{org_id, auto_push, scope, scope_role, members, source_room_id}`:
  shares it. `scope` is `org`, `group:<slug>`, `private` (its owner and `members`) or `room:<id>`, a
  chat between two people. Left out, it is `private` where `members` (`[{user_id, role}]`) are named, the
  chat where `source_room_id` is one between two people, and `org` otherwise. `scope_role` is what the
  others may do, `view` or `edit`. What came here [by a link](#sharing-with-a-link-share_links) an agent
  shares for the first time only in a turn in which its user wrote to it, while that turn runs, and else asks
  them on a card. All of
  it goes along: its kind, its payload, `version_label`, and every file the payload names, at any depth. It
  answers `{ok, artifact_id, org_sync, sent, taken_out, note?}`. What its owner shared in person, or is
  ending, no agent changes by this: other readers are `409 already_shared`, also while it is on its way
  there, and anything at all is `403 owner_only` while it is being ended. What is refused was not written
  down, so none of it waits.
- The artifact then has `org_sync` wherever it is listed: `{org_id, org_artifact_id, state, revision,
  role, sharing_revision, auto_push, taken_out, pending?, conflict?, failed?, written_over?}`, and `null`
  once nobody else reads it. `revision` is the organization's number for what is shown here
  (`last_pushed_revision` is the name it had), and `written_over` this Host's number for the last own
  text of which others' words have taken a part that they could not see.

| `state` | |
|---|---|
| `live` | Both are the same. With `auto_push` (the default) each change goes there by itself |
| `sending` | `pending` `{base_revision, author, since}` is on its way, or waits for the server |
| `conflict` | Both changed the same place. The own text is shown here, `conflict` `{org_revision, places}` says where theirs is, and nothing goes out until somebody decides |
| `stopping` | It is to be shared no more, and still is: the server was not reached yet |
| `revoked` | This member may not read it there any more |
| `unreachable` | The last try did not get through (`failed`). It is tried again |

- **What is refused**, and not only for now, goes on waiting as it was wanted, with the reason's code in
  `failed`. Its owner is told once for each reason: in the answer where they asked for it in person, and else
  on a card in the chat of the artifact's agent, a `document` whose `reference_id` begins with `org-refused:`. Where
  that agent is archived the card is in its maker's chat, or that of another agent here: one on the same side where
  there is one, the organization's or its owner's alone, since no other can do anything about it. That holds for what
  came by a link too, which is in no agent's chat. The agent reads on it that
  something was refused and by which code, and never what the server said about it. A first share that is
  refused to whoever asks for it is not written down; one that is refused later is `sending` with `failed`, and is
  not tried again before somebody shares it once more, asks for it with `org-sync` or takes it back.
- **Two changes at once** are put together, by the line for text and by the field for the rest; a
  recording, a film or another file is one thing with its payload, and the later one shows. Nothing is
  lost: what does not show is a revision of its own. No agent is told and none is asked. A text of theirs
  that is longer than a Host shows (16 MiB), or whose file is not there any more, is shown as the file it
  lies in, and keeps nobody from changing the artifact or ending that it is shared.
- **What a Host below contract 349 had shared** is compared with what is there, by itself. Where nobody
  changed it since, it is `live` as it is. What that Host took out and this one leaves in is put back there
  with one more revision, unless `auto_push` is off. What was changed here and not sent, or there and not
  seen here, is put together like any two changes. It is `conflict` only where both changed the same place,
  or where the server does not have what was sent last. Where such a Host was here only for a time, what
  others had made of an artifact is put back first, out of what this computer keeps of it, with what was
  changed meanwhile on top: that Host leaves it out of every artifact that it changes.
- `POST /artifacts/{id}/org-sync` `{auto_push, push, over, theirs, stop, without_missing, org_id}`: sends it
  now, changes `auto_push`, or decides a `conflict`: with `over` the own text stands, with `theirs` the
  others'. `stop` ends the sharing, and `without_missing` beside it does without what cannot be saved here
  (from contract 383 on).
- **Ending it** (`stop`) keeps the whole history and every file here, closes the record to everybody else, and
  then removes it. The artifact goes on as its owner's own. What cannot be kept here yet holds up nothing of
  that but the last: the record is closed, lies there for its owner alone until all of it is here, and the
  `note` says what it waits for. An artifact that belongs to a chat cannot be closed, and waits with its end for
  that. Where the others can still read it, it is `stopping`, with a `note` that it is still shared and why, and
  is done by itself later. Where its owner opens it to others again meanwhile, from another device, it stays
  shared: `409 shared_again`. Outside of [the owner's own turn](#the-line-between-them) an agent asks them for
  it (`asked`, a decision's card). What somebody has read or saved already cannot be taken back.
- **What of it cannot be saved here**: a file that does not come whole, or a version that lies in one.
  `org_sync` is `null` by then, since nobody else reads the artifact. Its owner is told of it on one more card
  of the kind above, at once where they had said yes to an agent's card, and else once the next try has failed
  too. `org-sync` with nothing, or with `stop`, has it tried again now, by an agent too. With `stop` and
  `without_missing` its owner does without what cannot be had: everything else is saved, the record is removed,
  and the `note` and a card say how many files and versions are missing. From an agent that is a card for its
  owner (`asked`), but in their own turn. While others can still read the artifact it is the end alone that an
  agent asks for, or brings about. A server that does not answer is waited for all the same, and so is room on
  this computer: nothing is given up because it cannot be kept here now, and neither the `note` nor the card
  offers that then. Where this computer belongs to the organization no more, `without_missing` leaves the record
  there, for its owner alone. To `over`, `theirs`, `auto_push` and `push: false` the answer is `409 not_shared`:
  there is nothing to send or to choose any more. A Host below contract 383 took `over` for `without_missing`
  there. A file that was sent into a room where the artifact's agent does not sit, or into a chat before what it
  was let in for, stays there, is told as missing like any other, and its address here leads nowhere from then
  on.
- **Thrown away here** (`POST /artifacts/{id}/discard`) while others read it, it stays there as it was last:
  an app says that before. Where its end was under way, the record is removed there by itself, also later and
  with what was not saved here, unless its owner has opened it to others again since. An agent throws one
  away that an organization has only in [the owner's own turn](#the-line-between-them). Then the record is
  removed there too, whoever reads it, and the answer has a `note` that says so. In every other turn it is `409
  still_shared`, with its `org_id`: it asks its owner to end that first.
- `GET /artifacts/{id}/revisions` has the one history: `org_revision` is the organization's number of a
  row, `local_only: true` is on one that only this computer has, and `updated_by`, `updated_by_name` and
  `updated_by_agent` say who there made it. `updated_by_agent` names an agent only where it works for that
  organization. What another of its owner's agents wrote is the owner's change to everybody there, and
  `author` has that one's name on this computer alone. The `created_at` of one that came from there is when it was
  made, by the clock of that server, and not when it was heard of here. `others: true` is on what others
  had a part in; its content is for the owner, and an agent reads it through the organization's routes.

**What is there**, for the owner and for the organization's own agents, and to [read](#the-line-between-them)
for the owner's other ones, which get it all in one text, `framed`, as words of others. `{id}` is the
organization's id, or the one the artifact has on this computer:

- `GET /orgs/{org_id}/artifacts?q=&scope=&kind=`: rows without content and payload, however many there are.
  `q` is one piece of text, looked for as it stands, in any case, in the title, the summary and the content.
  What is a file has no content there: of a recording the title and the summary are looked through, and not
  what is said in it.
  Of its files a row tells the one that it is (`media_id`, `content_type`, `size_bytes`). `scope` may name a
  chat (`room:<id>`), whose artifacts are in no other list. A copy of something from a chat between two
  people has `copied_from`: who the two are (`user_ids`), who shared the copy (`by_user_id`, `by_agent`),
  when (`ts_ms`) and whether it was changed first (`changed`). Where the original lies (`room_id`,
  `artifact_id`, `revision`) is told only to those in that chat: an agent that does not sit there gets
  `null` for all three. An organization's server that gives no list in parts may have a longer one than a
  Host reads: `502 org_answer_too_long`. Each artifact is then still read, changed and heard of by itself.
- `POST /orgs/{org_id}/artifacts` `{title, content, summary, content_type, version_label, scope,
  scope_role, members, source_room_id}`: publishes a text there that is no artifact here, for whom `scope`
  says, as above. An empty `version_label` is none.
- `GET /orgs/{org_id}/artifacts/{id}?revision=`: one whole. `content` and `payload` name its files by addresses of this
  Host, and may be sent back with them. `files` lists them (`[{media_id, content_type, size_bytes}]`), and
  `local_id` is what it is called here: its id on this computer, or `shared-…` for somebody else's, which
  stays the same.
- `GET …/{id}/media` and `…/{id}/media/{media_id}`: its file, or one it shows, with `Range`. The Host
  fetches it once, checks it and keeps it for as long as this member may read the artifact. It is served
  as a download; `X-Media-Type` is the type it is said to have. What was sent into a room is for an agent
  only where it sits in that room, and of a chat between two people all of it, or only what came since it was
  let in where its `history` is `new`. That holds whichever artifact shows it: else it is `404
  media_not_found`, `files` has its id alone, and a text that lies in it is not read out. The organization's
  server says which room it is (`Pod-Room-Id`) and when it was sent there (`Pod-Sent-Ms`, in milliseconds).
  Where it does not name the room, no file is known to be a room's. Where it does not say when, the room
  decides alone.
- `PUT …/{id}` `{title, summary, content, content_type, version_label, expected_revision}`: a change on top
  of the revision that was read. What others changed since is kept where the two go together; else it is
  `409 revision_conflict` with `current_revision` and `conflicts`. One that this member may read and not
  change is `403 artifact_read_only`. What an agent writes into somebody else's while the server does not
  answer waits: `{ok, sent: false, org_sync, taken_out, note}`, and the `note` says why. Where it is refused in
  the end, or does not go together with what others wrote, it waits on with that code in `org_sync.failed`, and
  its owner is told once, as above. It is sent also where the agent was archived since.
- `GET …/{id}/revisions?before=&limit=` and `POST …/{id}/restore` `{revision, expected_revision}`: what it
  was, and an earlier one brought back as the next.
- `DELETE …/{id}` (`org_artifact_removal`, contract 383): has an artifact of the owner's be there no more that
  is not on this computer: it was thrown away here while others read it, or came there from another computer.
  `{ok, org_id, org_artifact_id, removed, note}`. Nothing of it is left then, also of what others made of it.
  With `removed: false` its server did not answer in the middle of that, and it is done by itself once it does.
  One that is on this computer is shared no more instead and stays here, as with `org-sync` `{stop: true}`,
  whose answer it has. Somebody else's is `403 not_artifact_owner`. From an agent it is a question to its
  owner (`asked`), but in [their own turn](#the-line-between-them).
- `GET …/{id}/sharing`: `{scope, scope_role, members, owner_user_id, sharing_revision, can_manage,
  my_role}`. `PUT` `{scope, scope_role, members, with, without, expected_sharing_revision}` changes it, for
  its owner alone; `with` and `without` add to and take from who is there. `409 sharing_conflict` has all of
  how it stands now beside its code. From an agent it is a question to its owner that names the artifact and
  every person (`asked`), also where it is narrowed. In [the owner's own turn](#the-line-between-them) an agent
  does it at once. Where somebody can read it by that who could not, or change it who might not, that holds only
  for what the agent could share for the first time: it is on this computer, and nobody else had a part in any
  version of it there, for whoever is let in reads them all. Where its server does not say who made one of them,
  or does not answer that, it is a question too.
  One that is not on this computer is called what its server calls it; where that cannot be had, nobody is asked
  (`409 title_unknown`, or why the server did not answer).
- `POST /orgs/{org_id}/pull` `{artifact_id}`, `{room_id}`, `{all: true}` or nothing: what is new since the
  caller last asked, `{changed: [{artifact_id, local_id, change, before, revision, state, kind,
  content_type, media_id, size_bytes, files, updated_at, updated_by}], unchanged, gone}`. Without one of
  them it is about what is shared from here and what the caller asked about before. It wakes nobody.

An agent's answer has a `note` that others wrote it. When somebody else's artifact is closed to this
member, or gone, everything of it leaves this computer, also a file that was still on its way; `gone` in a
pull and `403` or `404` say so. An
agent's own change that had not got through becomes an artifact of its own. Where that agent is archived,
deleted or works for the organization no more, it becomes its owner's: an artifact whose `reference_id` begins
with `org-kept:`, in a chat they see, which no agent reads.

**What is taken out** before anything leaves: known kinds of keys, tokens, invitations and home paths unless
the owner turned `scrub_secrets` off (`GET /orgs/{org_id}/settings`, contract 399); e-mail addresses and
phone numbers unless the organization leaves that to its members and the owner keeps them. That holds for
everything that goes there, whether the owner or an agent wrote it. Passwords are not known, and nothing
in a picture, a recording or a PDF is looked at. `taken_out` `{count, kinds, by_kind?}` tells it, and the own
text stays as it was written. The `kinds` are `private_key`, `bearer_token`, `org_token`, `api_secret_key`,
`github_token`, `slack_token`, `aws_access_key`, `org_invitation` (a link that lets somebody or a device into
an organization, or a device into this Host), `local_home_path`, `email_address` and `international_phone`;
an app shows one it does not know as something else that was private. `by_kind` says how many there were of each
(`{"email_address": 2, "org_token": 1}`). It is left out where that is not known: of what was shared by an older
Host. Where contact details are taken out and somebody changes an artifact, those that stand in the revision they
changed stay in it, and no new ones get there.

Refusals: `404 artifact_not_found`, `404 media_not_found`, `404 org_not_joined`, `409 already_shared` (one
organization for each artifact), `409 not_shared`, `409 not_shareable` (a decision, a question, a plan, a
widget, a browser handoff or a drawing the apps make: `can_share` on a row says it before), `409
file_gone`, `409 file_of_another`, `409 revision_conflict`, `409 sharing_conflict`, `409 shared_again`, `409
title_unknown`, `409 org_server_outdated`, `413 media_too_large`, `413 content_too_long`, `428
revision_required`, `400 unknown_member`, `400 dm_scope_fixed`, `403 artifact_read_only`, `403
not_artifact_owner`, `403 agent_seat_required`, `403 owner_only`, `403 other_organization`.

### What an agent hears of an organization (`org_artifact_refs`)

The Host listens once to each organization it belongs to (`GET /v1/events` there), and goes on from where it
was after a restart. Two ways lead from there to an agent.

**It waits, in a turn of its owner's.** `GET /orgs/{org_id}/changes?artifact_id=|room_id=|scope=&after=&wait=`
answers `{org_id, changes, at, missed, listening}`, as soon as something happened or after `wait` seconds
(25 at most). A row is `{change, at}` with ids and numbers: `created` and `updated` (`artifact_id`,
`revision`, `updated_by`, `room_id`), `access` and `gone` (`artifact_id`), `message` (`room_id`, `seq`), and
`transcript` and `recording` (`room_id`, `call_id`): something is new about the text of a call, or about its
recording. No title, name or word of anybody's is in it. Ask again with `after` =
`at`; `missed` says that something before it is not known here any more, which `pull` then finds.

**It follows something, and is woken.** `POST /orgs/{org_id}/subscriptions` `{artifact_id | room_id | scope,
session, brief}`, with `scope` `org` or `group:<slug>`: `{ok, org_id, subscription: {id, session, persona,
artifact_id|room_id|scope, brief, since_ms, waiting, looking, turns_an_hour, max_hops}}`. `GET` lists them, `DELETE
…/{id}` ends one. An agent has itself follow something; another one is the owner's to name (`403 owner_only`). It
lasts through a restart, and ends when the agent stops working for the organization or loses its seat in the chat.

A change by others then starts a turn like that of a room's message: apart from the agent's conversation,
with nothing in its hands, on its owner's `brief`, with what changed as a quotation. It may read what the
organization has published, publish there, change what it follows (one place in it: the words that stand
there, and those instead), answer in the room it follows, ask its owner, or say nothing. Its own changes wake
nobody. While it looks at one thing the next changes of that thing are one. After `max_hops` changes in a row
by agents (as many as the room has where it is one's, and else 20) it waits until a person acts. It is woken for
all that is new, however often that is, unless somebody has set a limit.

`POST /orgs/{org_id}/subscriptions/limit` `{session, an_hour, max_hops}` (`org_follow_limit`, Rust Host contract
383) sets one for all that an agent follows there: how many turns it has for that in an hour at most, and after
how many changes in a row by agents it waits for a person. The answer is `{ok, org_id, session, turns_an_hour,
max_hops}`, and a subscription's row has the same two, `null` where none is set. What is not named stays as it
is. `null` lifts it: then there is no limit to its turns (`0` does that too), and the number of changes in a row is
the one above again. With a `max_hops` of `1` what an agent changes does not wake it, and with `0` nothing does. In
a room that one's own number stays the most there can be. What is over `an_hour` waits, and none of it is dropped.
What is over `max_hops` is not looked at for itself: the agent is shown it with the next change of the same thing
that wakes it. An agent sets either for itself, and only lower than it is. To raise or lift one is for the owner, in
an app or in [their own turn](#the-line-between-them) (`403 owners_limit`), and so is another agent's (`403
owner_only`).

What the turn wrote is a card in the agent's chat for its owner, a `document` whose payload has `org_change`
`{org_id, subscription_id, from_user_id, artifact_id?, revision?, room_id?, call_id?}`. The agent reads on it
that there is such a card and never what stands in it. What it asked for beyond its reach is a decision with
the same `org_change`, marked `from_room`.

Refusals: `400 nothing_to_follow`, `400 invalid_scope`, `400 session_required`, `404 agent_not_found`, `404
artifact_not_found`, `404 room_not_found`, `404 subscription_not_found`, `409 agent_not_in_org`, `409
no_room_sandbox`, `409 not_in_room`, `409 org_server_outdated`, `403 agent_seat_required`, `403 owner_only`, `400
invalid_limit`, `403 owners_limit`.

## Home Screen widgets

Host contract 258 adds `custom_widgets` to `GET /server-info` and registers
`widgets` in `modules`. The module has three iOS surfaces (Home Screen Widget,
In-Chat Preview, and Widgets Manager), the on-demand `pod-widgets` skill, and no
janitors or regular-turn instructions. A Host with the module disabled omits
the capability and widget routes.

- `GET /widgets` returns `{"widgets":[...],"dir":"..."}`. Each row contains
  `id`, `title`, `subtitle`, `icon`, `sizes`, `refresh_interval_sec`, `order`,
  `updated_at`, `has_command`, `has_action_command`, and `theme`.
- `GET /widgets/{id}` returns the same identifying fields with `generated_at`
  (Unix seconds, like `updated_at`), `stale`, `error`, and `spec` (the theme is
  inside the spec). It runs the widget's generator when configured. On failure
  it returns the last valid generated spec or the manifest's fallback with
  `stale: true` and an error. Without a fallback or previous success the spec
  is null.
- `PUT /widgets/{id}` takes a required `title` and optional `subtitle`,
  `icon`, `sizes`, `refresh_interval_sec`, `order`, `spec`, `command`,
  `action_command`, `state`, and `publish_to_session`. It returns the full
  detail. A manifest needs a spec or a command. Defaults are
  `square.grid.2x2.fill`, `["small","medium","large"]`, 900 seconds, and order
  1000. A refresh interval is 0 (manual/action only) or at least 60 seconds.
  IDs have 1–64 characters from `[a-z0-9_-]`, starting with `[a-z0-9]`.
- `DELETE /widgets/{id}` returns `{"ok":true,"id":"..."}`.
- `POST /widgets/{id}/action` takes `{"action":"…","payload":{…}}`.
  `refresh` reruns the generator. `state_inc` takes `key` and numeric `delta`,
  `state_toggle` takes `key`, and `state_set` takes `key` and a JSON `value`.
  State actions atomically update the widget's `state.json` and return
  `{"ok":true,"widget":<detail>}`. `prompt_agent` takes `session` and `text`,
  uses normal Host message admission and returns
  `{"ok":true,"dispatched":true,"widget":<detail>}`.
  Refresh and custom actions return `{"ok":true,"message":"Updated","widget":<detail>}`.
- `POST /widgets/{id}/publish` takes `{"session":"…","caption":"…"}` and
  returns `{"artifact":<artifact>}`. It and PUT's `publish_to_session` publish
  an artifact of type `widget` with `payload.widget_id` and `payload.widget`
  (a detail snapshot). The artifact row also carries both as top-level
  `widget_id` and `widget` in every representation, `flat-v1` and `summary-v1`
  included. The client can refresh the card by its widget ID.

Reads require the owner or a full-access paired device. Tools can write, run
actions and publish. Limited devices receive 403. Bound-agent publication
respects the audience of the target conversation.

A spec contains `version: 1`, an optional `theme`, and optional `small`,
`medium`, `large`, and `body` layout nodes. Rendering tries the requested size,
then `body`, `medium`, `small`, and `large`. The node types are `vstack`,
`hstack`, `zstack`, `spacer`, `divider`, `text`, `icon`, `badge`,
`countdown`, `metric`, `progress`, `bars`, `dot_grid`, `button`, and `toggle`.
The Host validates the 256 KB spec, depth 12, 200 nodes per layout, SF Symbol and
hex-color syntax. `button.url` accepts only `https://`, `http://`, `mailto:`,
`tel:`, `clarp://`, `pod://`, `zoommtg://`, and `msteams://`.

A widget keeps state at `<data_dir>/widgets/<id>/state.json`. PUT preserves it
when `state` is omitted. The Host substitutes `{{state.<key>}}` in text, metric
and badge content and resolves a toggle's bound `checked` field to a Boolean.
String commands use a shell and argv arrays run directly. Both run in the
widget directory with `POD_WIDGET_ID`, `POD_WIDGET_DIR`, and
`POD_WIDGET_STATE_FILE`. The timeout is 15 seconds and stdout is bounded to
256 KB. An `action_command` receives the action JSON on stdin. Valid spec
output takes effect immediately. Otherwise the Host runs `command` or uses
the stored spec. The built-in actions are available alongside custom actions.


## What an app reports of itself (feature `client_control`)

`POST /client-control/state`, or `PUT /client-control/devices/{device_id}/state`, keeps what the app on a device
says of itself: `device_id`, `platform`, `settings`, `ui`, and in `commands` the catalog of what it can do. Each
report replaces the one before. The answer is `{"ok": true, "revision", "catalog_revision"}`: `revision` counts
the reports of the device, and `catalog_revision` (contract 344) is a string that names the `commands` the Host now
has of it, or `null` when the state had none. Older Hosts leave `catalog_revision` out.

### A state without its catalog: `POST /client-control/state/delta` (feature `client_control_state_delta`, Rust Host contract 344)

The catalog is most of a state and seldom changes. While it is the same, send the rest without it:

- The body is the whole state as above, `device_id` included, without `commands` and with the `catalog_revision`
  the Host last answered for this device. Only the catalog may be left out: any other field that is missing is gone
  from the state, as in a full report.
- The Host puts the catalog it holds back in and keeps the state as if it had come in full. The answer is that of a
  full report, and every read of the device shows the full state, `commands` included.
- `409 {"error": "catalog_revision_mismatch"}` when the Host does not hold that very catalog for that device: it does
  not know the device, has no catalog of it, the catalog was changed since (by a full state or a receipt with one),
  or the revision is missing, empty or another device's. Nothing was changed. Send the full state at once and go on
  from the `catalog_revision` it answers.
- `400 {"error": "commands_not_allowed"}` when the body has `commands`, even `null`. A changed catalog goes in a full
  state. `400` also for a body without `device_id` and, as for a full state, for `invalid_device_state`.

Take `catalog_revision` as it is: do not compute it or read anything out of it. It is the same for the same catalog
on the same device, also after the Host restarted.


## The original of an uploaded image (feature `upload_original_upgrade`, Rust Host contract 341)

An app can upload a small copy of a picture with `POST /upload`, so the agent has it at once, and send the
full-resolution original in the background afterwards. `PUT /uploads/{id}/original` puts the original in the
place of the copy. `{id}` is `upload.id` of the upload's answer (`upl-…`), not the `X-Upload-ID` the app chose.

- The body is the raw bytes, not multipart, with a `Content-Length` of at most 50 MiB. The Host streams it to disk.
- `Content-Type` is optional. When given, it is the kind of image the stored copy is; `application/octet-stream`
  says nothing.
- `X-Upload-Sha256` (or `?sha256=`) is optional: the SHA-256 of the body in hex. Send it.
- Who may read an upload's record may send its original: the owner's token, a paired device with full access, and
  an agent for its own chat. A device with limited access gets `403`, although it may `POST /upload`.

The answer is `200` with the shape of the answer of `POST /upload`. `path`, `id`, `url`, `stored_name` and
`mime_type` stay as they were; `size`, `upload.size_bytes` and `upload.sha256` are the original's, and
`upload.upgraded_to_original` is `true` (`false` in every other upload record). The same original again answers the
same `200`, also after a lost answer. A repeated `POST /upload` of the copy, with its `X-Upload-ID` or
idempotency key, still answers this record and never puts the copy back.

The file is replaced in one step: whoever has the copy open reads it to its end, and whoever opens the path or a URL
afterwards gets the original. The upload's URLs answer an `ETag` that changes with it.

Refused, with the stored copy untouched:

- `400`: no body or no `Content-Length` (`bad size`), or a malformed SHA-256 (`invalid sha256`).
- `401`: no valid token.
- `404`: no such upload, or one the caller may not see. Stop retrying: it may have been deleted.
- `408`: the body ended early. Send it again.
- `409`: `upload checksum mismatch`, or `upload already has another original`: the first original stays.
- `413`: more than 50 MiB.
- `415`: the upload or the original is not a PNG, JPEG, GIF or WebP, or they are not the same kind. The path keeps
  its extension, so the original of a JPEG copy is sent as a JPEG and not as HEIC.

The end-to-end encrypted tunnel carries at most 1 MiB in one request, so an original larger than that needs a direct
or relayed HTTP connection.

## Recording sessions (features `recordings_chunked` and `recording_session_discard`)

A long recording is sent in pieces while it runs, so a phone that dies loses seconds of it, not hours.

- `POST /recordings/sessions` with `{"client_id", "title"?, "mime"?}` opens a session, `201`; the same
  `client_id` again answers the same session, `200`.
- `PUT /recordings/sessions/{id}/chunks/{seq}` stores one piece (from 0), with optional
  `X-Chunk-Sha256` and `X-Chunk-Duration-Ms`.
- `POST /recordings/sessions/{id}/finalize` with `{"total_chunks", "title"?, "duration_ms"?}` makes one
  recording of them, or answers `409` with `missing_seqs`. `{"recover": true}` saves what there is.
- `GET /recordings/sessions` lists the sessions that were never finished: what an app offers to recover.
- `DELETE /recordings/sessions/{id}` (feature `recording_session_discard`, Rust Host contract 315) throws
  one away: its pieces, its title and anything left on disk.
  - `{id}` is the session's `id` or its `client_id`.
  - The answer is `200`, `{"ok": true, "id", "status": "discarded"}`, however often it is sent and for a
    session the Host does not know.
  - A session already saved is not touched: `{"ok": true, "id", "status": "finalized", "recording_id"}`.
    `DELETE /recordings/{recording_id}` deletes the recording.
  - From then on the session answers `410` to everything else, and a `POST` with its `client_id` does too.

An app sends the `DELETE` when the user discards a take, and only then: a take cut off by a crash or a
lost connection stays, to be recovered. An app that is offline keeps the discard and sends it when the
Host is back, and does not offer the session for recovery in the meantime.

## Call audio (feature `call_audio_backup`, Rust Host contract 337)

An app can back up the user's side of a call while the call runs, in a
[recording session](#recording-sessions-features-recordings_chunked-and-recording_session_discard) of its own kind.
Chunks, finalize, discard and `GET /recordings/{id}/audio` are the same as for a recording.

- `POST /recordings/sessions` with `"kind": "call"` opens one. `call` is an optional object with what the app knows
  of the call: `call_id`, `call_epoch`, `agent_ids`, `style`. It is kept as it came. `call` without
  `"kind": "call"` is `400`. A `client_id` sent again answers the first session, with its `kind` and `call`.
- Sessions and recordings answer `kind` (`recording` or `call`), and `call` where there is one.
- `GET /recordings` and `GET /recordings/sessions` list recordings only. `?kind=call` lists calls, `?kind=all` both.
- `PATCH /recordings/{id}` with `{"turns_settled": true}` says that every turn of the call was delivered. It is
  answered as `call.turns_settled` and starts nothing. For a recording that never was a call it is `400`.
- `POST /recordings/{id}/keep` makes a saved call an ordinary recording and answers it. It keeps its `id`, `call`
  and audio, and is then in the default lists. Sent again it changes nothing. A session that is not finalized is `404`.

A call wakes no Janitor that waits for new captures until it is kept. It has no Live Agent: switching one on is `409`.

The Host never deletes call audio by itself, whatever `turns_settled` says. `DELETE /recordings/{id}` does.

All agents of the Host can read recordings. A call is read by an agent only where it may read every agent in
`call.agent_ids` (ids or sessions): a call with a private agent, one bound to a model provider of its own, is left out
of the lists for the others, and every other request for it is `403` with `"error": "bound_conversation"`. This also
holds after the call is kept. While the Host has an agent that the reader may not read, a call without `agent_ids`,
or with one the Host does not know, is withheld too. An app should therefore always send `agent_ids`. The owner's
apps read every call. The events `recording.created`, `recording.updated` and `recording.deleted` name no agent
and carry no words; they have `id`, `kind` and `updated_at_ms`.

A Host without the feature ignores `kind` and would list the call as a recording. An app keeps the audio on the
device there.

## Stream of Thought: the Live Agent of a recording (feature `stream_of_thought`, Rust Host contract 320)

The user thinks aloud into a recording. While they talk a fast model listens to everything said so far, to the
word being said, and mostly lets it be. Where the user may be asking for something it wakes a careful one, which
reads the same and says what is done while they go on. No app draws this yet.

The session of [Recording sessions](#recording-sessions-features-recordings_chunked-and-recording_session_discard)
carries it, and the finished recording, which has the same `id`, keeps it. The user's own app writes here.
With `agent_all_settings` (Host 342) an agent switches it, and dismisses or undoes an action, in its own name
([What agents may do](#what-agents-may-do-feature-agent_expanded_capabilities)). The words of `pauses` and a
`confirm` are the user's own: from an agent or a peer they are `403`.

- `PUT /recordings/sessions/{id}/live-agent` with `{"enabled", "device_id"?}` switches it on or off.
  `device_id` is the phone that acts, by default the paired device that asks. Answers the timeline.
- `POST /recordings/sessions/{id}/live-agent/pauses` while the user talks, whenever words settled or the
  unsettled ones changed. It need not wait for a pause in the speech or for a sentence to end:
  - `segments`: `[{"seq", "text", "start_ms"?, "end_ms"?, "speaker"?}]`, the words that settled since the last
    request. One sent again under its `seq` replaces the one before, so a retry is harmless.
  - `unsettled`: all the words after the last segment that the speech engine may still change. They are read as
    the settled ones are, and what is clearly asked for in them is done; the model waits where they are cut off or
    garbled. They are not kept, but for the end of them in the `excerpt` of a check (below). Leave them out once
    they are sent as a segment.
  - `context`: anything the model should know of this moment, such as what plays and where in it.
  - `phone_state`: the body of `PUT /client-control/devices/{device_id}/state`. It is kept as that is. Its
    `ui`, `settings` and `commands` are what the model sees and can use.
- `GET /recordings/sessions/{id}/live-agent` and `GET /recordings/{id}/live-agent` answer
  `{"id", "enabled", "device_id", "timeline", "unsettled", "checks"}`. The timeline has the segments
  (`"kind": "words"`) in order, each followed by the actions asked for in it (`"kind": "action"`). `unsettled` is
  a string, the words after them as the last request had them: `""` where there are none, once the recording is
  saved or the Live Agent is off, and after the Host restarted until the next request. `checks` is below. Both
  came with the feature `live_agent_inspector` (contract 334).
- `POST /recordings/sessions/{id}/live-agent/actions/{action_id}/{confirm|dismiss|undo}` is a tap and
  answers the action. The same tap twice acts once. A tap the action is past is `409` with `error` and `action`.
  A `confirm` of `decision.resolve` or `decision.dismiss` is the user's own answer to that card. The Host gives it, as
  `POST /decisions/{id}/resolve` and `/dismiss` would from the app that confirms: no command goes to the phone that
  records, which may be off. It takes an app the user paired themselves, and none that an agent is using. It is for the
  card as it was when the answer was suggested: one that was answered, closed, put off or reworded since stays as it
  is. Otherwise the action is `failed` with an `error` that says why, and the user answers on the card itself.

A pause is answered when the models have decided and the actions are done, which takes as long as the owner's
Fast Janitor Default takes to listen (20 seconds at most), where it wakes the other as long as the Deep one takes
to read (45 seconds at most), and up to 5 seconds for each command to the phone.
Send it in the background and go on recording. One reading runs for a recording at a time: requests that arrive
meanwhile wait, and the next reading takes the newest `unsettled` and `context` and every settled word for all of
them. So an app can send the next request when the one before is answered, or sooner. The answer is
`{"id", "judged", "decided", "actions", "checks", "error"?}`: `decided` has the ids of the actions of this reading, `actions` all of the recording's and `checks` the same as the timeline's `GET`. `judged` is `false`
where there was nothing to read: no settled word was new and `unsettled` was empty or the same as the model read
last, or the words were read with a request that waited before this one. With an `error` the model did not answer:
the settled words are kept and read with the next request, and so are the unsettled ones if it brings them again.
`409`: the Live Agent is off. `410`: the recording was discarded. Words that arrive after the recording
was saved, and those that were being read when it was, are judged as any others. The model is told how long ago
it was saved, so that words a phone sends hours later need not start a video. An app that wants nothing more
done switches the Live Agent off before it saves.

An action:

- `id`, `do` (a command of the phone, or `agent.message`, `agent.create`, `lockdown.note_add`, `lockdown.note_edit`,
  which the Host does itself), `params`, `segment` (where it was asked for; `null` while those words are unsettled, and
  then the first segment that settles after them), `because` (the user's own words) and `chip` (a few words to show).
- Of an answer to a card (`do` is `decision.resolve` or `decision.dismiss`) the `chip` is the Host's and not the
  model's: the answer and then the whole question in one line, such as `Yes: Sell the boat?` or
  `Dismiss: Sell the boat?`. A question can be long: show what fits, and the rest where the action is opened. An agent
  or a peer that reads the action gets `""` there. The model can suggest one of the card's options, or a yes or a no,
  and no words of its own. One that is not offered by this Host's card as it is then is `failed` from the start. The
  `chip` of a `failed` one says why, as its `error` does.
- `status`: `waiting` for a tap, `doing`, `applied`, `queued` (the phone has not answered yet), `failed` with
  `error`, `dismissed`, `undoing`, `undone`, or `unknown`: the Host stopped in the middle, and it is not tried
  again.
- `asks`: why it waits. `cannot_be_undone` is the Host's rule and `judged` the model's own wish.
- `receipt`: what came of it. `undo`: `{"do", "params"}`, what takes it back, or `null`. An app only sends the
  `undo` tap; the Host does the rest.
- `decided_at_ms`, `changed_at_ms`.

A check (feature `live_agent_inspector`, contract 334) is one time a model was asked about the words, for an app
that shows what the Live Agent hears and why it acts, waits or stays quiet. `checks` has them oldest first:

```json
{"id": "chk_5b0c…", "at_ms": 1798460000000, "latency_ms": 1240,
 "stage": "handler", "outcome": "acted", "reason": "You asked for the harbor tour.",
 "segment": 4, "excerpt": "It is a fine boat. and show me the harbor tour", "action_ids": ["act_91d2…"]}
```

- `stage`: `listener`, the fast model that hears every word, or `handler`, the careful one that acts.
- `outcome`: of the listener `quiet` (it let the words be), `woke` or `error`; of the handler `acted`, `waited` (it
  did nothing, for now or at all), `skipped` (the Live Agent was switched off while it read, and nothing it wanted
  was done) or `error`. After an `error` of the listener the handler reads the words itself. An app shows an
  outcome it does not know as it shows `waited`.
- `reason`: one line, the model's own words in the user's language. With `skipped` and `error` it is the Host's.
  It can be `""`, where a model gave none.
- `at_ms`: when the answer came, `latency_ms` after the model was asked.
- `segment`: the last segment the model was shown, or `null` where none had settled. `excerpt`: the end of the words
  it was shown, the unsettled ones too, about 120 characters and with `…` before them where there were more; `null`
  where there were none.
- `action_ids`: the actions it decided on, by the `id` they have in the timeline. Empty but for `acted`.

Every field is always there. A check never changes. The newest 500 of each stage are kept. A request that finds
nothing new to read, or the Live Agent switched off in the settings, asks no model and makes no check.

What is done at once is only what the Host knows how to take back, or what an app's own command catalogue marks
`"reversible": true`. Everything else waits for a tap whatever the model says, and so does, whatever the
catalogue says, every command that deletes, resets or pays, changes the saved Hosts, or starts or changes a
Lockdown. A command's receipt may have `result.undo`, `{"action", "params"}`, which then takes the place of the
Host's own way back. The Host never sends an e-mail or a message to a person from here. A message to an agent
says that it was said in passing and approves no spending, deleting or sending; it can be taken back until the
agent has answered it. Its answer is spoken (feature `stream_of_thought_spoken_replies`, contract 332) where the
phone's `settings` say `voice.muted: false` and the agent has a voice; the message then also says that the user
hears only one short sentence in a pause and reads the rest. Otherwise it is text. Agents that Lockdown closes, and agents whose words stay off cloud services, get none,
and the model is not shown the screen while the chat of such an agent is open.

A new agent (`agent.create`, with `name`, `folder`, `tool`, `model` and `task`, all optional) is made at once. What
was not said is as for any new agent: a free contact, the Host's folder for agents and its usual tool. Its `task`
is its first message, with the same words about what it does not approve, and waits for a tap where the model says
that it spends, deletes or writes to other people. The undo, `agent.put_away`, stops the task and archives the agent;
nothing is deleted. None is made during Lockdown. The Host does an app's `chat.new` the same way instead of sending
it to the app, whose answer does not say which agent it made, and offers the model only `agent.create`.

Both models are shown the stream, the phone, what was done and what can be done. The one that listens is also told
how far the other had read when it was last awake, and answers only whether to wake it, and why; what was said while it
listened is in what the other reads. A recording it lets be answers `judged: true` with nothing in `decided`.
The careful model reads by itself, as if it had been woken, where the listener is switched off, gives no answer,
or would be the same tool, model and effort.

The owner's settings for it (feature `stream_of_thought_settings`, contract 325) are those of two janitors of the
module `recordings`, `live_agent` for the model that acts and `live_listener` for the one that listens:
`GET /modules/recordings`, `PATCH /modules/recordings/janitors/{id}` and
`POST /modules/recordings/janitors/{id}/reset`. A row names what can be set in `editable_fields`; another field
is `400`.

- `default_tier`: `deep` (the default of `live_agent`) or `fast` (that of `live_listener`), the [Janitor Default](#host-janitor-defaults-get-janitorsdefaults-and-patch-janitorsdefaults)
  whose tool it runs on, and whose model and effort where its own are empty.
- `model`, `effort`: its own, in the words of that tool. `effort` is left out of the settings while it is empty.
- `prompt`: its instructions, whole. The built-in ones are in `default_config`.
- `enabled`: `false` on `live_agent` leaves every recording's words unread: a request answers `judged: false`
  with an `error`. On `live_listener` it has the careful model read every word.

Only what differs from the defaults is kept, so a setting nobody chose follows the Host's own, a later built-in
prompt too. A change counts from the next reading. `run_log` has each reading, without the words: `worked` (for
the listener: it woke the other), `unchanged`, `error` or `skipped`.

The event `recording.live_agent` (`{"id", "recording_id"}`) says that the timeline or the checks changed: it comes
after every check, and again when the actions of one are done. It carries no words.
Discarding the session or deleting the recording deletes the words, the actions and the checks.

## Lockdown Mode (feature `lockdown_mode`, Rust Host contract 286)

Host-enforced focus shield persisted in `<data_dir>/lockdown.sqlite`
and driven strictly by Host server time (`until_ms`).

### Invariants

- An active lock (`until_ms > now_ms`) survives Host restarts.
- While locked, `until_ms` can **only** be extended (`new_until_ms > current_until_ms`).
  Any attempt to shorten returns `409 Conflict` (`error: "cannot_shorten_lockdown"`).
  From the user's own apps, any attempt to cancel, stop, or unlock (`DELETE /lockdown`,
  `POST /lockdown/cancel`, `POST /lockdown/stop`, `POST /lockdown/unlock`) returns `403 Forbidden`
  (`error: "lockdown_cannot_be_cancelled"`).
- From Host 319 an agent the user asks can end it with any of those four, from its verified turn on a
  Host no organization manages. The answer is the document of `GET /lockdown` with
  `ended_by: "agent:<session>"`; `409 lockdown_not_active` where none is on. A schedule that is still in
  its window does not start again for that window.
- Background agents continue running quietly without being killed or paused;
  agent-to-agent and automated sends are unaffected.
- All APNs, FCM, VoIP ring, badge wake, and Live Activity pushes are suppressed while
  locked (`0` pushes, `0` badge updates).
- All user chat/prompt/steer sends (`POST /send`, `POST /orchestrator/route-delegation`,
  `POST /turn-queue/{id}/send`, `POST /turn-queue/{id}/steer`,
  `POST /turn-queue/{id}/take-over`, `POST /turn-retry`,
  `POST /agents/{session}/diff-comments`) are rejected with HTTP `423 Locked`:
  ```json
  {
    "ok": false,
    "error": "lockdown_active",
    "message": "Lockdown mode is active",
    "until_ms": 1766345678000,
    "remaining_seconds": 1799
  }
  ```
- Recordings (`/recordings*`) and Lockdown Notes (`/lockdown/notes*`) stay 100% open
  during Lockdown so ideas and voice memos can be captured without prompting agents.
- `GET /status`, `GET /server-info`, and `GET /agents/snapshot` include a compact
  `lockdown` summary (`{active, until_ms, remaining_seconds, started_at_ms, active_schedule_id, label}`).
- State transitions (start, extend, schedule auto-trigger, natural expiry) broadcast
  an SSE `lockdown-changed` event on `GET /events`.

### Endpoints

- `GET /lockdown`: returns `{active, until_ms, remaining_seconds, started_at_ms, active_schedule_id, label, schedules, notes}`. Readable by owner, full devices, and limited devices.
- From Host 319 (`agent_expanded_capabilities`) an agent with a verified turn may start and extend a lock and add, edit and tick off notes. On a Host no organization manages it may also do everything else marked "owner or full device" here, delete a note and end the lock.
- `POST /lockdown/start`: owner or full device. Body: `{"duration_seconds": <positive int>}` or `{"until_ms": <epoch_ms>}`, optional `"label"`. Activates immediately; if already locked, requires strictly larger `until_ms` or returns `409`.
- `POST /lockdown/extend`: owner or full device. Body: `{"add_seconds": <positive int>}`, `{"duration_seconds": <positive int>}`, or `{"until_ms": <epoch_ms>}`. Requires an active lock (`409 lockdown_not_active` otherwise) and strictly greater `until_ms` (`409 cannot_shorten_lockdown` otherwise).
- `POST /lockdown/schedules`: owner or full device. Body: `{"name"?, "enabled"?, "days": [1..7], "start_time": "HH:MM", "end_time": "HH:MM", "timezone"?: "<IANA or empty>"}`. `days` uses ISO weekdays (`1`=Mon..`7`=Sun). Overnight windows (`end_time < start_time`) wrap into the following day.
- `PATCH /lockdown/schedules/{id}` / `DELETE /lockdown/schedules/{id}`: owner or full device. Freely editable at any time; editing, disabling, or deleting a schedule never weakens or cancels an already active lock.
- `GET /lockdown/notes`, `POST /lockdown/notes` (`{"text"}`), `PATCH /lockdown/notes/{id}` (`{"text"?, "processed"?}`), `DELETE /lockdown/notes/{id}`: always open during Lockdown.

## Janitor decisions (feature `janitor_decisions`, Rust Host contract 367)

An open decision from a janitor appears in `GET /attention?decision_format=2`
with its original `agent_id` and `session`. It counts once in Updates. The same
decision appears in `GET /attention/inbox` with `attention_bucket: "decision"`
at the same priority as blocking artifacts. This keeps older apps from also
showing it as a document. Use the
decision ID on this Host to identify a single card across both feeds. No other
janitor artifacts enter those feeds. Failures keep their separate `janitor_items`.
Previously open decisions also appear. Answers, withdrawal, expiry, archiving
and snoozing remove them from active attention. Snoozed decisions still appear
in `snoozed_items`. Existing decision actions and revision checks apply.

A request may carry `"about":{"kind":"recording","id":"…"}` beside `question`
and `context` or in `payload`. The top-level value takes precedence. Both a
decision on an artifact and its attention row carry this optional object.
Use the recording ID on the card's own Host. Show the question without a link
for missing recordings, unknown kinds and older Hosts. The name and relevant
excerpt belong in the question and context so older clients can read them.

### Switching saved accounts (Host contract 375)

With `hotseat_switching`, `GET /hotseat/desk` includes `switching` when a desk is configured.
Its fields include `saved` (counts by service), `enabled`, `can_enable`, `failed_providers`,
`reason` and `janitor_resumes`. Show the latter warning only if true. The owner or a
full device the owner paired can send `POST /hotseat/switching` with `{"enabled":true}`.
It returns the saved choice. It does not select a different login. Once enabled, both
the owner and agents can use `POST /hotseat/switch` and an enabled account janitor can
resume. Earlier apps may need an app update to offer the button.

## Janitor readiness on the settings page

With `janitor_job_readiness` (Host contract 376), `GET /janitors/defaults`
includes `readiness`. For each of `fast`, `deep`, `fast_reader`, `deep_reader`
and `proactive`, show the selected runtime or the reason it is unavailable
separately from the saved choice. Reading readiness does not edit the defaults.

## One-off messages on Scheduled tasks

Check for `host_delayed_prompts` (Host contract 377). Fetch `GET /agent-schedules/one-offs?session=...`
when the profile opens and on `schedules-changed` for that session. Refresh on
return to the app and after a due time, since earlier Linux timers still fire
outside the Host. The response has a `prompts` array and an optional `warning`
about unreadable old timers. An error or warning does not mean the list is empty.

Each row has a stable `id`, a UTC deadline in milliseconds (`due_ms`), nullable
`from` (show `origin` such as watcher for an unnamed sender), recipient `to`, `remote`, `legacy`, a `preview` of the first 400 characters
plus an ellipsis if cut, `status` (pending, sending or failed), and nullable
`reason`. These are the sender's outgoing messages. A local wake without a
sender appears under its recipient. The owner can inspect earlier Linux timers.
From contract 387 a personal agent can also manage other readable personal
one-offs. Check `sender_verified` and identify the timer by ID. Older timers
have no verified sender and may omit the preview. Organization agents still
manage only their own one-offs.

On iPhone, combine these with the profile's existing repeating schedules, sorted
by the next due time, soonest first. Mark one-offs “Once”, show the recipient,
local time and preview, and offer Cancel instead of a switch. Keep cron toggles
and cron expressions on repeating rows. Show failed messages separately with
their reason and a Clear action. Disable cancellation while sending.
For Cancel or Clear send `POST /agent-schedules/one-offs/cancel` with
`{"id":"…"}`. Only `{"removed":"…"}` confirms removal. On conflict refresh the
list and show the error. Older apps keep the unchanged repeating schedule list.


### Who a command is from: `by_agent` and `turn` (feature `client_control_by_agent`, Rust Host contract 394)

Every command says who has the app do it. The fields are in the event `client_control.command`, in
`GET /client-control/devices/{device_id}/pending`, `GET /client-control/commands/{command_id}` and
`GET /client-control/history`, and in the answers to sending a command and to its receipt.

- `by_agent`: the agent's name, or what a script calls itself. `null` where the command is the user's own, and only
  there. It is never empty, and one line of at most 80 characters. A script that calls itself what an agent of this
  Host is called goes by `a script or tool without a turn`.
- `turn`: whether the user had asked for it when the agent sent it. `"owner"`: everything the agent had been given in
  that turn was written by the user in person. `"person"`: somebody else's words had a part in it, or the Host does not
  know. `null` where `by_agent` is `null`.

Both say what was so when the command was sent. They stay as they are when the app fetches the command later and the
agent is in another turn by then. Take a word you don't know as `"person"`. A third one, `"other"`, is kept for what
neither the user nor anybody else asked for just then, as when a schedule began the turn. The Host does not say it yet.

Do what the command says with `X-Pod-Agent-Action: 1` where `by_agent` is not `null`, and without it where it is:
what the user has one of their apps do from another device or from a terminal is theirs. Never go by `actor`: it is only
what the caller calls itself, and a script can say `user` there.

A Host without this feature sends neither field. A field that is missing is not `null`: it says nothing of who sent the
command. Take every command of such a Host as an agent's whose turn is not known. Tell the two apart by the feature.

### The page an app shows: `result.ui` (feature `client_control_page_words`, Rust Host contract 400)

An app can tell what is on its page, so that an agent uses it by what stands there. It does so in `result.ui` of a
receipt, also of one that failed. `state.refresh` presses nothing and answers with the page. `ui.surfaces` has the lists
in front, the front one first:

- `id`, and `rows`: the name of each thing that can be pressed or read.
- `about`, by the name of a row: its `kind` (`button`, `switch`, `field` or `text`), its `value`, the `actions` of its own
  menu, and `off: true` where it cannot be pressed now.
- `page`: where the user is, from the outside in. `question`: the `title` and `rows` of what lies on top. `session`: whose
  chat is in front or lies under it, and `""` where the page is of no chat. An app that leaves it out cannot say.
  Say `""` only where the page can show no chat's words: a page of a file or a form names the chat that it is of, or none.

`ui.row_open`, `ui.row_toggle` (`on`), `ui.row_adjust` (`delta`), `ui.row_write` (`text`), `ui.row_menu` (`title`) and
`ui.scroll` (`delta`) take `surface` and, but for the last, `row`. A row is named as it is in `rows`, or by how that begins.
An app lists in its catalog which of them it knows. `error` in the receipt: `not_found`, `ambiguous` (`result.fits` names
the rows), `off`, `covered`, `not_on_screen`, `ask_user`, `not_allowed`, `use_decision_command`, `use_composer_command`
or `private_chat`. `error` and `result.message` have no words of the page.

What stands in some fields is sent as the user's own words. An app does not let `ui.row_write` fill them. For a field
whose text goes to an agent, as the message of a chat, it answers `use_composer_command` (`composer.set`,
`composer.append` and `composer.send`, or `agent.prompt`: of these the Host knows who wrote it), and for the answer of a
decision or a form `use_decision_command`.

A `ui.*` command is for the page that is there now. It has `expires_at_ms`, the end of `wait_ms` (15 s without one). Then
it is over, with `error` `expired`: an app that comes back later is not told of it, and its receipt gets `409`. The app
does not begin one after that time: where its clock says that it has passed, it asks what still waits.

A caller may not be allowed to read every chat. Its `ui.*` command then has `withheld`, the sessions that it may not read.
The app answers `private_chat`, and presses nothing, where the page in front is of one of these, or where it cannot say of
which chat it is. A session that the app does not know counts as one of these. `keyboard.perform` has `withheld` too, for
the same: a key can press what is in front. A key that only leads to another page may still do so.

Those words are for the caller that waits for the receipt (`wait_ms`), and for no other:

- The Host does not keep `result.ui` and `result.fits`, and of a `ui.*` command nothing of `result`. Of its `params` it
  shows and keeps only `surface`, `on` and `delta`. `GET /client-control/history`,
  `GET /client-control/commands/{command_id}` and the answer to the receipt say what was done on which page and whether it
  worked. Only the app is told the whole command, in its event and when it fetches what waits. A receipt of a
  `state.refresh` that comes after `wait_ms` is kept without the page: ask again.
- A caller that may not read the chat in `session` gets that surface with `private chat, not shown` as its `page` and its
  only row. Where that is the surface that its command named, or the front one where that is not there, it gets no
  `result.fits` and no `result.message`, and for a press that failed the one `error` `private_chat`. The same goes for a
  surface without `session`, for a caller that may not read every chat: leave it out where the page can show
  several chats, as a list beside an open one does. In a state it is the chat in front (`ui.active_chat`, or
  `active_chat`, `ui.route` or `active_route`) that decides, also for `ui.composer_text`, in every route that gives a
  state out. In an answer that is the draft of `ui.active_chat`.
- What an agent has an app write, as the `text` of `composer.send` or the `prompt` of `agent.prompt`, is for that agent and
  for who may read the chat. Only `agent.prompt` and `recording.send` name their chat. Of any other command a caller that
  may not read every chat is told numbers, switches, settings, and the names of things (`id`, `session`, `route` and the
  like). In place of other text it gets `private chat, not shown`, and then no `result` and the one `error`
  `private_chat`. That goes for the history, one command, what waits and the answer to a receipt. The app is told all.
  The text of `org.dm.send` goes to a person: it is told only to who sent it and to the user.
- A caller that may not read every chat gets `private chat, not shown` for `ui.search_query` and for the `title` of what
  plays, in `ui.audio_playback` and in the answer to `audio.status`: no app says which chat that is of.
- A state is kept, and every agent can read it. An app puts no words of a page there: of `ui.surfaces` the Host keeps
  neither `about` nor `page` nor `question`, and `rows` is for names of the app's own.

An app sends what its page says only to a Host with this feature: an older one keeps it, where every agent can read it.

### App command attribution

On a send, decision answer or dismissal, form submission, or turn retry, set
`X-Pod-Agent-Action: 1` if the action came from an agent. Keep this fact with
the original action across drafts, outbox entries and retries. The header
can only remove authority. Omitting it leaves the Host’s own checks in place.
An older app can send a queued draft after a command receipt with no mark.
The Host cannot reliably identify that late send without the app’s help.

The Host binds the app installation ID to the authenticated device when
it reports state or takes delivery. A command counts as delivered when
published to a connected device or fetched by the device. Each command
keeps its own delivery state through restarts. On a later fetch only a
command naming the target chat or decision can narrow to that target.
Controls without a target stay in effect until the app acknowledges that
command or its normal one-day lifetime ends; a delivered `ui.*` press that
expires without a receipt keeps the app marked for 60 seconds after
`expires_at_ms`, or until its receipt arrives (which still answers `409`).
A new pairing made by the user can register the same installation again.
Its open commands (and any expired `ui.*` press still inside that 60-second
window) move with it and still need their receipts. An app paired
by an agent can report state, fetch commands and send receipts for its own
installation. Pairing through an agent alone does not mark ordinary messages
and card answers as app commands. Operations requiring the user's own
pairing keep that requirement.

A matching composer draft in the same chat keeps its attribution. A pointer,
shortcut or other control that finishes before an old client submits its
request can only be identified reliably with the header. Use the header
also on requests to remove an organization's artifact or change its
sharing. Those actions go to an owner confirmation card.

What an agent asks the user for, it asks for where it has an app do it, too. `POST /agent-org`,
`POST /agent-provider`, `PATCH /orgs/{org_id}/profile`, `PATCH /orgs/{org_id}/settings` (contract 399)
and, for what came by a link, `POST /artifacts/{id}/share-to-org` answer with `asked` then. What no agent
does is refused with the same `403`: a reader that is taken back, a limit on how often agents answer that
is raised or lifted, a link that is made or ended (`POST /artifacts/{id}/links`,
`DELETE /artifacts/{id}/links/{link_id}`), for which an agent has its own command, and sharing what an agent
with a model provider of its own made, which only the user in person does. Use the header on these requests as
well.

What an agent shares with an organization through an app is what it may share itself (`share-to-org`,
`org-sync`): what was made on the other side of the line gets `403 other_organization`. The Host goes by the
commands that the app is at work on. Which agent it is nobody can tell where the request has the header and the
app no such command, where the commands are from more than one agent, and where that agent is not on the
computer any more. While agents that work for an organization are on the computer beside the user's own, such a
request gets `403 verified_turn_required`, and the agent uses its own command (`pod-admin org artifact share`).

The app that owns a call keeps sending its speech while it is under
control. The command still disqualifies those words as proof of consent.
An agent can pair the same installation again after the old pairing has
been revoked. While the previous user pairing remains valid, an agent
cannot replace it. User commands carrying connection or invitation details
wait for a user pairing. The Host delivers a live command only on the registered app’s
authenticated connection. Command inspection omits pairing codes and tokens.

Combining or expanding an agent’s draft in the same chat keeps the resulting
message out of consent checks. The agent appears as author only for a match
of the complete text.
