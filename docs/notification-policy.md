# User Notification Policy

The Host checks the origin of a turn and the content of the finished answer.
An answer intended for the user can contain spoken words inside `<speak>` or
visible assistant text. Private team blocks, internal tool output and no-op
markers do not create unread messages. Alert delivery also depends on event
settings, phone registration and desktop presence.

Muting audio playback on the phone silences speech. The Host still
classifies the completed turn when it contains `<speak>`.

On Hosts with `chat_read_cursor`, per-agent mute, a helper's own updates and
an active snooze suppress both new unread marks and alerts. Earlier marks
remain until read. A muted chat and an agent currently in the helper role
hide their earlier marks without acknowledging them. When a regular chat
is unmuted, only the still-unread count returns. A reply or an explicit
note that ends a snooze is itself silent. A proactive tap (Second Thought,
Lingering) is told as a note, silently in a snoozed chat, and never ends
the snooze. A decision, job update or failure
cannot end a snooze. On older Hosts mute suppresses paging while leaving
unread enabled.

The desktop also offers a device-local Snooze filter in its chat list.
That filter hides the dot, the Unread entry and the Ctrl+J destination on
that desktop. It neither acknowledges a reply nor changes phone delivery.
An unexpired filter belongs to one Host and agent, even when a new chat
uses the old name. The next-message option recognizes two replies with
identical previews by their different positions.

The desktop identifies itself on `/send` with `"client": "desktop"`.
The Host keeps that value with the prompt. The event of its completed reply
has `push: false` and the reason `speak-desktop` or `text-reply-desktop`.
While a desk holds the [presence lease](desktop-notification-presence.md),
the phone is not told of that reply. Once the desk is left it goes to the
Attention Arbiter like any other reply, with `asked_from_desktop` set. The
unread and badge rules still apply. A muted chat keeps its `-muted` reason
and reaches no phone.

## The Attention Arbiter

A model decides whether a reply, failure, note or question reaches the phone.
The Host gives it the message, what the owner last wrote in that chat before it,
the words of the pushes of the last 24 hours and the facts: the owner's switch
for the event, whether a desk is active, when the chat was last read and, for a
question, how long it has waited. It is asked once for an event, and its answer
holds for every phone. The words of an agent bound to a model provider of its
own, and of its owner to it, are not given. Lockdown, mute, snooze and quiet agents are
settled before it is asked. If it does not answer in time, the Host's fallback
follows the owner's switch and the desk, and always sends a question of an
ordinary agent. An account or Janitor notice is shown at no desk: there the
switch alone decides.

- A failure or a reply whose switch is off still goes to the arbiter, so that
  an outage can ring. The fallback for it is silence.
- An approval always goes out. Where the model chose silence, the Host sends
  it anyway and logs both.
- Every verdict is one line in the Host's log, `attention verdict {…}`: the
  notification or decision it is about, the facts, the decision, the model's
  reason and, where the Host did otherwise, `model_decision`. The message, the
  owner's words and the recent pushes are not in it.

## Server Source Of Truth

The Host classifies completed turns and notes before dispatch. The fleet
writer stores a per-agent unread cursor and publishes it with the event.
Clients use that decision and never infer unread from a transcript refresh,
audio clip, or working state.

The classifier reads the original user row from storage. A fast backend
can produce a live draft before dispatch finishes recording its origin.

## User-Facing Boundary

The Host applies the same origin check to speech and text. Turns that
another agent, a schedule or a heartbeat started stay in the transcript
without paging the user. Janitor work is quiet. A user prompt, leader tick,
watcher or automation acting for the user can produce a visible answer.
The classifier requires the original message and the closing reply.

## Notes to the user

An agent can address the user during a coordination turn with
`clarp-admin tell-user` or `POST /agent-notes`. The note has its own
visible row and notification identity. A repeated request for the same
row produces no additional unread mark. Its turn ending produces no
second notice for the note. The Host checks mute, helper status, snooze
and quiet status when it publishes the note. The `update` setting controls
the alert. A note has no spoken playback.

## Quiet Agents

The Host identifies Janitors with `quiet` in snapshot rows. It suppresses
automatic notifications for their work.

- Completed turns receive `notify=0` with reason `janitor-maintenance`.
- From contract 367, pending decisions appear in `GET /attention`, `GET /attention/inbox`
  and the Updates badge. They send no push and play no sound. Oracle leaves
  them out when it brings up pending questions during a call. Other artifacts stay out.
- The agents working Live Activity and client working summaries omit Janitors.
- Clients omit Janitors from unread counts. Desktop Ctrl+J visits one only
  when the user has a decision to answer.

The chat stays readable when opened directly. A [Janitor failure](janitor-attention.md)
can still appear quietly in Updates as a `janitor_failure` item.

An ordinary agent that is only *named* a janitor (an agent driven by an
`agent_schedules` cron) is not quiet. Making it quiet means converting it to a
Janitor and moving its cron to a `schedule@1` attachment (a Janitor admits only
Janitor runs, so the old schedule would be refused). Muting a regular chat
hides its earlier count and suppresses new marks and alerts.

## Push Urgency

An ordinary reply or explicit note uses the APNs interruption level
`active` and requests no sound. If a decision still waits when the reply
or note is written, the Host requests the default sound and keeps
`active`. A reply with a pending decision uses the `needs_you` setting.
An explicit note continues to use `update`.

A new question requests the default sound. Its interruption level is
`time-sensitive` only when `blocks_progress` is true and `urgency` is
`time_sensitive`. Each other combination uses `active`. Device preferences
determine what the user hears. Muted, snoozed, helper and quiet agents
never page a phone with a question. Where the user archives an agent, what
it still asks them is withdrawn (Host contract 383). A chat that another
agent, a script or the Host archived can still hold a pending question, and
so can one whose agent asked it while it was archived. The Host checks it
when its reminder is due without restoring the chat to the active list.

## Client Contract

The Host decides whether each event adds unread. `transcript-updated` is
only a hint to refresh the chat. Clients on older Hosts keep the original
event-based unread behavior.

## Durable chat reads

With `chat_read_cursor` (contract 250), a chat row in the snapshot or a
single-agent response can include `"chat_cursor":{"latest":7,"read_through":5}`.
The cursor stays absent until the first unread or read. The same object
travels with each unread `user-notification` or `chat-unread`, every
`agent-focus` and `chat-read`, the matching HTTP receipt and corresponding
phone pushes. FCM carries the object as a JSON string. Targeted decision
clears carry no chat cursor.

- Use the authenticated Host identity and immutable agent ID. Check that the
  session matches. Accept only nonnegative integers with `read_through <= latest`.
- Keep the maximum of each counter independently. The example has two unread
  messages in one chat, so the icon counts one chat. A repeated event, an
  earlier snapshot or a delayed read cannot reverse either counter.
- To open the conversation without reading it, post `{"session":"oak","read":false}`
  to `/select`. This stores focus without publishing a read. A regular selection
  keeps the earlier behavior. With this feature an unread row may also include
  `chat_cursor_message_id`. Require that exact message in the displayed
  transcript. Use `source_message_id` on events and `message_id` on pushes
  for ordinary replies. On a failure, `chat_cursor_message_id` identifies the
  displayed failure notice. The push's `message_id` still identifies the
  prompt to retry. When `chat_cursor_message_revision` is present, require
  the displayed row's own revision to have reached that value. Drafts and
  completed answers can share an ID. A newer revision of a different row
  proves nothing about the answer. Keep this evidence with its `latest` only.
- `POST /chat-read` with `{"session":"oak"}` still reads everything now.
  For an explicit Mark Read action from a notification use
  `{"session":"oak","if_agent_id":"a1"}`. This reads the entire chat only
  while that ID still owns the session. A replacement returns HTTP 409.
  Do not combine that parameter with the automatic pair.
  A client reading automatically at the visible end of a chat sends
  `{"session":"oak","agent_id":"a1","if_latest":7}` on a supporting Host.
  The writer checks both values before it updates anything. A stale counter or
  foreign ID returns HTTP 409 `chat_cursor_changed`. Refresh and check what is
  visible again. Never retry a conflict as an unconditional read. An incomplete
  or invalid pair returns HTTP 400. A position for which no notification or
  receipt was stored has no safe automatic boundary and returns HTTP 409.
- A guarded read takes its dismissal boundary from the observed reply. An
  intervening question keeps its popup and reminder. Repeating an acknowledged
  position returns its original receipt, even across a Host restart. Neither
  case broadens the read to include a later message.
- The read or selection is saved before the event, silent push and HTTP
  receipt. The counters survive a Host restart. A storage failure during a
  read fails the request. An alert whose counter cannot be stored continues
  without one. Keep using the separate process-scoped order below for popup
  dismissal, including on older Hosts.

On desktop, a notification click on a Host offering both
`notification_action_target` and `agent_row` checks the named agent on the
original Host. This works for an archived chat even before the Archive list
has loaded. A deleted agent, a different owner or a new connection during
the lookup cancels the action. A cached archive page alone cannot authorize
it. When the roster and log arrive in opposite orders, the client waits
for the matching transcript before suppressing alerts or marking replies
read. The temporary view of the latest messages while paging back to a
search result also leaves them unread.

Opening a cached chat begins a new check against the Host. A transcript
request sent before this visit can update the cached rows, but the
desktop waits for a response to a request sent for this visit before
acknowledging it. Even an empty response must prompt a fresh display check.
This also applies to an archived chat with no visible roster entry.

## Notifications per event (contract 227)

The Rust Host lets the owner choose what notifies them, event by event and per
agent (feature `notification_events`). The one list of events, their defaults,
sounds, interruption levels and the English of every key is
`server-rs/crates/clarp-kernel/src/notify_events.rs`.

The events:

- `reply` (default on): a turn ended with a reply for the user, the decision
  above.
- `needs_you` (on, with sound): a request was made, or a reply came while a
  request of the agent waits.
- `failed` (on): a turn failed of a kind in `failures::NOTIFY` (or its process
  went away under it), and the Host has stopped trying. Told once per turn,
  under `failed-<id of the turn>`. Not for a Stop, a helper, a quiet agent, or a
  turn that was talk between agents or routine. The chat is marked unread.
- `update` (on): an agent's note.
- `job_done` (off): an agent's own job succeeded or failed (not a `sub-agent`
  mirror, not cancelled, not of a helper, a quiet agent or a bound agent).
- `helper_report` (off): a helper reported to its maker. Told in the maker's
  chat.
- `call` (on): a ring. Its global choice is the ring switch.
- `account` (on): the Quota keeper's and the Hotseat's notices.

The agent's override takes precedence, followed by the global choice and
then the default. A muted agent or helper has no chat alerts. Rings have
their own switch. Turning off one event keeps its unread policy and changes
its alert to false. The Host applies the choice to every push itself, so it
works with apps that know nothing of it. `job_done` and `helper_report` are
published only when on, so an older app never shows them.

Settings are kept in the Host's settings under `notify.events`, except the
global `call` choice, which is `rings.enabled`.

### What the review of 28 Nov settled

- An agent bound to a model provider of its own sends none of its words to a push service.
  Its failed turn's push says only `Open Clarp to see why.` (`notify.body.failed_withheld`, no
  arguments), with the codes and ids (`error_code`, `error_kind`, `turn_id`,
  `primary_action`) but no sentence, folder or provider message. Its request's push says
  `<name> asks` / `Open Clarp to answer.` with no `options`, no `response_type` and no
  answering category: a tap opens the card.
- A chat read advances the read-through boundary. Ending a request sends a
  separate silent clear for that decision. Its collapse ID is distinct from
  every other card and from the chat read on each Host.
- A question the arbiter kept off the phone is put to it again after three
  minutes, if the same revision is still pending, unexpired and outside any
  intervening read boundary. See [At the desk](#at-the-desk).
- A call switched off for an agent holds back a ring that begins to ring. What became of a
  ring that was pushed (answered, declined, missed, cancelled) still follows it.
- Every route that changes the choices (`POST /notification-settings`,
  `POST /calls/ring/settings` with `enabled`, `POST /agent-mute`) goes one change at a time,
  each with a version of its own. A change of the ring switch together with other choices is
  whole or not at all: the ring switch is set first and set back if the rest cannot be kept.
- A failed turn whose alert is off uses `chat-unread` with `alert: false` so
  older apps stay quiet. Check the `unread` flag. A muted or snoozed chat can
  receive this event with `unread: false`. `job_done` and `helper_report` are
  published only when on. A `reply` or `update` whose alert is off is still a
  `user-notification` with `alert: false`, so the chat preview can still update.
  A desktop from before the `alert` gate pops it up anyway; so the desktop with that gate is
  released before the Host feature is switched on.

### Settings document

`GET /notification-settings`, the answer to `POST /notification-settings`, and
the SSE `notification-settings-changed` (with `"type"` added):

```json
{
  "events": [
    {"id": "reply", "message_key": "notify.event.reply", "default": true, "on": true},
    {"id": "needs_you", "message_key": "notify.event.needs_you", "default": true, "on": true},
    {"id": "failed", "message_key": "notify.event.failed", "default": true, "on": false},
    {"id": "update", "message_key": "notify.event.update", "default": true, "on": true},
    {"id": "job_done", "message_key": "notify.event.job_done", "default": false, "on": false},
    {"id": "helper_report", "message_key": "notify.event.helper_report", "default": false, "on": false},
    {"id": "call", "message_key": "notify.event.call", "default": true, "on": true},
    {"id": "account", "message_key": "notify.event.account", "default": true, "on": true}
  ],
  "agents": {
    "a1": {"session": "theo", "muted": false, "events": {"job_done": true}},
    "a2": {"session": "ola", "muted": true, "events": {}}
  },
  "version": 3
}
```

`agents` lists the agents that are muted or have an override. `version` grows
with every change through this route.

`POST /notification-settings` takes `{"events": {"failed": false}}` (every
agent; booleans only) or `{"agent": "theo", "events": {"job_done": true,
"reply": null}}` (one agent by session or id; `null` follows the global choice).
Refusals (nothing is changed): 400 `bad json`, 400 `events_required`, 400
`unknown_event`, 400 `invalid_choice`, 400 `invalid_agent`, 404
`unknown_agent`, with `{"error": <code>, "message": <words>}`. The owner's apps
and the agents' tools may change it.

### `user-notification` (SSE)

Every kind carries `event` and `alert`; `reply`, `needs_you` and `update` also
`message_id` (the row a tap opens, the same as `source_message_id`):

```json
{"type": "user-notification", "event": "reply", "alert": true, "notification_id": "pn-…",
 "agent_id": "a1", "session": "vera", "persona": "Vera", "origin": "user", "reason": "text-reply",
 "cause_message_id": "m-8", "source_message_id": "m-9", "message_id": "m-9",
 "preview": "The build is green.", "done_ts": 1795010000000, "badge": true, "unread": true,
 "push": true, "muted": false}
```

A failed turn:

```json
{"type": "user-notification", "event": "failed", "alert": true, "notification_id": "failed-…",
 "agent_id": "a1", "session": "vera", "persona": "Vera", "origin": "user",
 "reason": "failed:usage_limit", "error_kind": "usage_limit", "error_code": "usage_limit",
 "turn_id": 41, "cause_message_id": "m-8", "source_message_id": "", "title": "Vera couldn't finish",
 "preview": "Your Codex account is out of usage until 14:00. Try again then, or switch model.",
 "time_ms": 1795017600000, "primary_action": {"id": "retry_at", "at_ms": 1795017600000},
 "title_loc_key": "notify.body.failed_title", "title_loc_args": ["Vera"],
 "body_loc_key": "error.usage_limit_until", "body_loc_args": ["Codex", 1795017600000],
 "done_ts": 1795010000000, "badge": true, "unread": true, "push": true, "muted": false}
```

A job (`job_status` `succeeded` or `failed`; `notification_id` is
`job-<job id>-<run>-<status>`) and a helper's report:

```json
{"type": "user-notification", "event": "job_done", "alert": true, "notification_id": "job-j1-2-succeeded",
 "agent_id": "a1", "session": "theo", "persona": "Theo", "origin": "job", "reason": "job:succeeded",
 "job_id": "j1", "job_status": "succeeded", "cause_message_id": "", "source_message_id": "",
 "preview": "Finished: Nightly build", "body_loc_key": "notify.body.job_succeeded",
 "body_loc_args": ["Nightly build"], "done_ts": 1795010000000, "badge": false, "unread": false,
 "push": true, "muted": false}
{"type": "user-notification", "event": "helper_report", "alert": true,
 "notification_id": "helper-a7-1795010000000", "agent_id": "a1", "session": "theo", "persona": "Theo",
 "origin": "agent", "reason": "helper_report", "helper_agent_id": "a7", "helper_session": "theo-h1",
 "cause_message_id": "", "source_message_id": "", "preview": "Scout reported back",
 "body_loc_key": "notify.body.helper_reported", "body_loc_args": ["Scout"],
 "done_ts": 1795010000000, "badge": false, "unread": false, "push": true, "muted": false}
```

A request made (event `needs_you`), published when the owner wants questions
from that agent (not muted, not quiet). It carries what the push carries to
answer it from a button: `decision_id`, `response_type`, `revision`, and
`options` where the push offers buttons (an approval's `accepted` and
`rejected` with the card's labels, or a choice of two to four):

```json
{"type": "user-notification", "event": "needs_you", "alert": true, "notification_id": "decision-d1",
 "agent_id": "a1", "session": "vera", "persona": "Vera", "origin": "decision", "reason": "decision",
 "decision_id": "d1", "artifact_id": "art1", "response_type": "single_choice", "revision": 1,
 "options": [{"id": "a", "label": "Ship"}, {"id": "b", "label": "Wait"}, {"id": "c", "label": "Drop"}],
 "title": "Release?",
 "preview": "Which way?", "cause_message_id": "", "source_message_id": "", "done_ts": 1795010000000,
 "badge": false, "unread": false, "push": true, "muted": false}
```

### At the desk

While a desk is present, it receives the question immediately, and the arbiter
may leave it there. If the same revision still waits after three minutes, the
arbiter is asked again for each phone that missed it, with how long the
question has waited and how often it was kept back. If it stays silent while
the owner is still at the desk, the Host looks every three minutes and asks
again when the desk is left. If it stays silent while the owner is away, it is
asked again after 6, 12, 24 minutes and so on, at most a day apart, for as long
as the question is open. A question whose switch is off, or that expires before
the next look, is not kept.

The Host saves a timer with the decision ID, agent, revision, issue order, due
time and what the arbiter said so far. It restores outstanding timers after a
restart and rebuilds each notification using current privacy settings.
A phone that already received the question is excluded from a partial retry.

Reading the chat cancels covered reminders in the same transaction. Explicit
Mark Read and a normal selection cover the whole chat. Passive focus alone
does not acknowledge anything. An automatic read of a reply leaves later
questions pending. The Host keeps the order of stored questions and
replies across restarts, even if its wall clock moves backwards. It uses
this order only to retire covered reminders. Clients still compare popup
orders within the original process epoch.

### Push payloads

What a push carries beyond what it always did:

- `event`, `agent_id`, and `message_id` where there is a row.
- `aps.relevance-score`: `needs_you` and `call` 1.0, `failed` 0.8, `reply` 0.5,
  the others 0.3.
- `title_loc_key`, `title_loc_args`, `body_loc_key`, `body_loc_args` at the top
  level, only on texts the Host made (the empty-reply body, "X answered" and
  "X asks" of a bound agent, call titles, failures, jobs, helper reports). The
  English stays in `aps.alert`. The keys are not put in `aps.alert` (`loc-key`),
  because an app without the key would show the key itself; the app's
  extension translates from the top-level keys. Arguments are `{1}`, `{2}` in
  the English templates.
- `aps.category`: `agent-turn` for `reply`, `needs_you` after a reply, and
  `update`; `turn-failed` for `failed`; for a request `decision-approval`,
  `decision-choice-<n>` (a single choice of 2 to 4 options), or `input-request`
  (text). A choice of more than four has no category. Rings keep `agent-call`.
- For a request: `revision` (always, so a button can resolve it with
  `expected_revision` without reading the card), `response_type`, and `options`
  `[{id, label}]`: the choices with a `decision-choice-<n>` category, or with
  `decision-approval` the yes and no, `[{"id": "accepted", "label": <yes_label>},
  {"id": "rejected", "label": <no_label>}]`, the card's words or `Yes` and `No`
  where it gave none. Every app titles its buttons with these labels. A bound
  agent's request sends no choices, and its yes and no are `Yes` and `No`.
- A reply's or a note's push copies `preview_parts` from its `user-notification`
  (the Host's preview formatter: `{kind, ...}`), and keys its body by the chat
  list's own strings: `preview.image` or `preview.image_caption` [caption],
  `preview.images`, `preview.files` and `preview.attachments` [count],
  `preview.file` [name], `preview.code`, `preview.decision` [question, outcome],
  `preview.tool.<category>` [label]. Plain text has no key. A bound agent's push
  carries neither, only `notify.body.answered`.
- `failed` is the failure as every app draws it (`docs/turn-errors.md`,
  `turn_error::explained`): `body_loc_key` is `error.key` and `body_loc_args`
  the values of `turn_error::placeholders(key)` from `error.params` (`time` as
  epoch ms), the English body is `error.text.en`, and it adds `error_code`,
  `time_ms` where a time is told, and `primary_action` (`{id}`, with `at_ms` for
  `retry_at`; never the text to copy). `message_id` is the user's message a
  retry sends again (`POST /turn-retry`), absent where there is none. It also
  adds `error_kind` and `turn_id`; `job_done` adds `job_id` and
  `job_status`; `helper_report` adds `helper_agent_id` and `helper_session`.

A reply (APNs):

```json
{"aps": {"alert": {"title": "Vera", "body": "The build is green."}, "content-available": 1,
         "interruption-level": "active", "mutable-content": 1, "thread-id": "vera",
         "relevance-score": 0.5, "category": "agent-turn"},
 "kind": "user-notification", "session": "vera", "persona": "Vera", "needs_response": false,
 "notification_id": "pn-…", "server_instance_id": "host-1", "avatar_url": "https://…",
 "event": "reply", "message_id": "m-9", "agent_id": "a1"}
```

A request with three choices (APNs):

```json
{"aps": {"alert": {"title": "Vera", "body": "Which way?", "subtitle": "Release?"},
         "content-available": 1, "interruption-level": "active", "mutable-content": 1,
         "thread-id": "vera", "sound": "default", "relevance-score": 1.0,
         "category": "decision-choice-3"},
 "kind": "user-notification", "session": "vera", "persona": "Vera", "needs_response": true,
 "notification_id": "decision-d1", "server_instance_id": "host-1", "event": "needs_you",
 "agent_id": "a1", "reason": "decision", "response_type": "single_choice",
 "options": [{"id": "a", "label": "Ship"}, {"id": "b", "label": "Wait"}, {"id": "c", "label": "Drop"}],
 "revision": 1, "decision_id": "d1", "artifact_id": "art1"}
```

An approval (APNs):

```json
{"aps": {"alert": {"title": "Vera", "body": "Merge the release branch?", "subtitle": "Release"},
         "content-available": 1, "interruption-level": "active", "mutable-content": 1,
         "thread-id": "vera", "sound": "default", "relevance-score": 1.0,
         "category": "decision-approval"},
 "kind": "user-notification", "session": "vera", "persona": "Vera", "needs_response": true,
 "notification_id": "decision-d2", "server_instance_id": "host-1", "event": "needs_you",
 "agent_id": "a1", "reason": "decision", "response_type": "approval",
 "options": [{"id": "accepted", "label": "Merge"}, {"id": "rejected", "label": "No"}],
 "revision": 1, "decision_id": "d2", "artifact_id": "art2"}
```

A failed turn (APNs):

```json
{"aps": {"alert": {"title": "Vera couldn't finish",
                   "body": "Your Codex account is out of usage until 14:00. Try again then, or switch model."},
         "content-available": 1, "interruption-level": "active", "mutable-content": 1,
         "thread-id": "vera", "relevance-score": 0.8, "category": "turn-failed"},
 "kind": "user-notification", "session": "vera", "persona": "Vera", "needs_response": false,
 "notification_id": "failed-…", "server_instance_id": "host-1", "event": "failed", "agent_id": "a1",
 "message_id": "m-8", "title_loc_key": "notify.body.failed_title", "title_loc_args": ["Vera"],
 "body_loc_key": "error.usage_limit_until", "body_loc_args": ["Codex", 1795017600000],
 "error_kind": "usage_limit", "error_code": "usage_limit", "turn_id": 41,
 "time_ms": 1795017600000, "primary_action": {"id": "retry_at", "at_ms": 1795017600000}}
```

On Android every top-level field goes into the FCM data as a string (lists and
objects as compact JSON), with `title`, `body`, `subtitle`, `category`,
`thread_id`, `interruption_level` and `sound` lifted from `aps`, plus `badge`
and `unread` for turns, `collapse_id`, `sent_at` and `payload_version`:

```json
{"payload_version": "1", "title": "Vera couldn't finish",
 "body": "Your Codex account is out of usage until 14:00. Try again then, or switch model.",
 "interruption_level": "active", "category": "turn-failed", "thread_id": "vera",
 "kind": "user-notification", "session": "vera", "persona": "Vera", "needs_response": "false",
 "notification_id": "failed-…", "server_instance_id": "host-1", "event": "failed",
 "agent_id": "a1", "message_id": "m-8", "title_loc_key": "notify.body.failed_title",
 "title_loc_args": "[\"Vera\"]", "body_loc_key": "error.usage_limit_until",
 "body_loc_args": "[\"Codex\",1795017600000]", "error_kind": "usage_limit",
 "error_code": "usage_limit", "turn_id": "41", "time_ms": "1795017600000",
 "primary_action": "{\"at_ms\":1795017600000,\"id\":\"retry_at\"}", "badge": "true", "unread": "true",
 "collapse_id": "failed-…", "sent_at": "1795010000000"}
```

A ring adds `event: "call"`, `aps.relevance-score`, `title_loc_key`
(`notify.body.call_ringing`, `_missed`, `_declined`, `_answered`,
`_cancelled`) with the agent's name, and `body_loc_key`
`notify.body.call_incoming` where the reason is not shown.

### The silent read push

After `POST /chat-read`, a chat opened on a device (`agent-focus`), or a request
answered, dismissed or withdrawn, every phone gets:

```json
{"aps": {"content-available": 1}, "kind": "read", "session": "vera",
 "server_instance_id": "host-1", "decision_id": "d1"}
```

Only a request carries `decision_id`. APNs uses a background push at
priority 5. A collapse ID hashes the Host instance, immutable agent, session
and either the decision ID or a chat read’s order epoch. A delayed read
from before a restart and the first read after it cannot replace each other.
Each can remove only the popups for its own process epoch.
FCM carries string data with normal priority.

For a chat read, compare `(read_through_ms, read_through_seq)` with the displayed
notification's `(event_at_ms, event_seq)` as integer pairs in lexicographic order.
Scope comparisons to the same Host instance, immutable agent ID, session and
opaque `order_epoch` (one per Host process lifetime). A replacement
agent at the same session cannot cancel the original owner’s pending clear.
The Host samples its clock and allocates the sequence together. During a
backward clock step it retains the last millisecond and advances the sequence.
APNs and SSE use JSON integers. FCM uses decimal strings. Record the
maximum boundary. Remove a displayed notification or suppress a late alert only when its
order is at or below that boundary. Preserve it if either order is missing or malformed or
the epochs differ. Use the sequence to break ties within a millisecond. Thus reading A,
displaying B and then receiving A's delayed read leaves B visible. A read with `decision_id`
clears only the matching card and leaves the chat boundary unchanged.

### Delivery after a refusal

The Host retries a refused reply, note, failure, question, enabled job or
helper alert, or read on the affected phone. The six APNs delays are 1, 2, 4, 8, 16 and 32 seconds. A longer
`Retry-After` wins. A provider 5xx waits at least 15 minutes as specified in
[Apple's APNs response guidance](https://developer.apple.com/documentation/usernotifications/handling-notification-responses-from-apns).
A 503 `RelayNotSent` identifies a known non-acceptance. This includes a
dead-token refusal when another pairing renewed the same installation
before the Worker could confirm the rejection for the original registration.
A timeout after submission, an ambiguous gateway error or a
`RelayDeliveryFailed` result provides no safe basis for another send.

A full pairing that takes over an existing device token supplies its own
grant and base URL. This includes previously unowned tokens. Renewing
that token from the same pairing can omit those values. A result arriving
late from an earlier registration cannot disable the new one.

A signed grant may outlive a rejected APNs address. On a relay that reports
`grantBindingCleared` the Host checks whether another pairing has rebound
the phone. A negative check disables the address immediately. The retry
timer can check once more, and a later alert can find a renewed grant.
No message goes to that address while the binding is absent. A changed
binding uses only the grant until the app registers again on this Host.
Unregistering, revoking the pairing or replacing the route ends recovery.
A token-only registration on that same pairing also supersedes a
grant-only route from its previous APNs environment. Independent pairings
retain their own registrations.

Before submitting after a slow account bind, a fallback or an Android
token exchange, the sender checks the current recipient and eligibility
again. This includes a helper report whose parent was snoozed during
authorization. A registration race at grant authorization waits for the
grant instead of using the old local token.

The Android sender admits ordinary chat events and urgent decisions
independently of Apple's responses. A queued clear or message can follow
a rotated address belonging to its original pairing. A separate pairing
that joins later receives none of that queued work.

The Host commits each chat read and its pending silent clears together.
Each eligible phone gets a separate delivery record. An unattempted clear
or a confirmed refusal can survive a restart. Only a later read
for the same immutable agent, session and popup epoch can replace a pending
chat clear.
Clearing an individual decision or a separate epoch remains independent.
The Host records a decision dismissal for the original recipients before
confirming the answer or withdrawal. A deleted chat’s stored identity can
still authorize its earlier clear, even if the session now names a new
agent. It cannot authorize a new alert.
The sender claims a record before network submission, so a lost response
cannot authorize a duplicate.

For a pending question the Host indexes the immutable owner and card ID.
A phone can open that card directly after a restart without first fetching
the chat. A personal connector approval also appears in its pending list.
The notification contains the question and a route to the full card.
The operation arguments and the approval buttons stay in the app.

Before an answer, dismissal or withdrawal can change the agent's book,
the Host records the intended phone recipients. The final fleet write
retires the pending lookup and queues the silent dismissals together.
If a restart interrupts that handoff, recovery checks the decision in
the original book. A withdrawal that never committed must leave the
question open. A committed withdrawal must dismiss it on the original
phones. A failed local recovery can retry without resubmitting the answer.

When a question expires, the Host removes its pending lookup and sends a
targeted dismissal. An answer's Undo hold is independent of this deadline.
A held answer can still be withdrawn from a busy agent's queue after the
hold ends. Undo restores the question's original expiry. Connector
approvals take effect immediately and do not offer Undo.

A time-sensitive question with an expiration has its own dispatch on each
phone. This lets a short-lived question reach the provider while another
chat still awaits acknowledgement. The desk hold, provider backoff, read
receipt, current decision revision and expiration still apply.

For Android chat traffic, [FCM retry guidance](https://firebase.google.com/docs/cloud-messaging/scale-fcm)
sets a ten-second minimum and a 60-second default for a 429 without
a usable retry time. The Host spreads the six exponential waits by
device and respects the provider window. While a retry is pending,
newer reads can pass it and cancel the alert. An unanswered submission
has an unknown outcome and cannot authorize another attempt.

Before the API acknowledges a new question, the Host stores each pending
recipient in one transaction. It can restore unattempted decisions, desk holds
and refused decision sends after a crash. Only the question’s identity,
revision and routing coordinates are kept. Rebuilt notifications use current
content and privacy settings. On a failed storage write the Host logs the
failure and falls back to memory. The sender claims each recipient separately.
After a restart each claim waits for the agent’s decision data, including for
archived chats. A failed claim keeps the original key and backs off locally
until storage recovers or the read or decision makes the send unnecessary.
A crash between claim and acknowledgement leaves the outcome unknown. A read can suppress a pending
alert but cannot recall one already handed to the provider. The badge
recovers from the next snapshot even when a background push goes missing.

The Host measures the final alert including JSON escaping, the portrait URL,
the cursor and all localized preview data. An alert over 4096 bytes first
loses optional images and formatting. Both senders shorten the preview
before removing a choice. If the complete button labels still
cannot fit, the notification opens the original card for the answer. No
button ever gets an abbreviated choice. Routing identifiers and revisions
stay exact.
