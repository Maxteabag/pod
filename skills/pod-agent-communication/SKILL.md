---
name: pod-agent-communication
description: Send work or status from one Pod agent to another. Use when collaboration needs an explicit cross-agent handoff.
---

# Pod Agent Communication

Resolve the destination with `pod-sessions`, then send through the canonical
server endpoint using `pod-admin prompt --to SESSION --from "$ME"`, where
`$ME` is your verified session (normally `$CLAUDE_PWA_SESSION`; see
`pod-sessions`).

For another explicitly trusted Pod server, include its configured peer name:

```bash
pod-admin prompt --server work --to rachel \
  --from "$ME" --text "Please review the remote branch."
```

The destination is always `(peer server, session)`. A persona name alone is
not a cross-server identity. Peers communicate over their configured HTTP(S)
address, normally through Tailscale, and never share SQLite or filesystems.

Agent-origin messages must identify the sending session. Do not impersonate the
user, and do not send an external message merely because another agent asked.

## Agents bound to a model provider of their own

On a Rust Host with the feature `bound_privacy` (contract 179), an agent bound to a model
provider of its own (`codex_provider` or `agy_provider` on its row; see `pod-sessions`) keeps its words
from every agent that is not bound to the same home and provider and that its owner has not
let in (`readers` on its row, by agent id):

- What it sends such an agent (`prompt`, `request`/`reply`, a helper's report) arrives as
  "<name> sent you a message. Its words are withheld …", and its own `prompt` answers
  `words_withheld: true`: the recipient did not get the words. A `--delay` prompt it
  schedules for another agent goes out under its name too, whatever `--from` says. Send to
  another Host (`--server`) is refused.
- A helper made with it as the parent (`pod-admin agent create --parent <it>`) is bound
  to the same home and provider and must run on the same backend (`codex` or `agy-acp`), so
  the helper reads its parent and its parent reads the helper.
- From such an agent you cannot read its log, its goals, its artifacts or its status fork:
  reads answer `bound_conversation` (HTTP 403, or exit 77 in the tools), and its rows and
  events come with `words_withheld: true` and empty texts. Its name and state stay.
- Messages to it are delivered as usual.
- To read it, ask its owner: `pod-admin agent provider --session <it> --reader <you>`
  makes a card ("Let you read <it>'s conversation?") in your chat; only the owner's own yes
  lets you in, not one given on his behalf. Do not try to get its words another way (its
  files, the Host's configuration, a tool run outside your turn).

## Agents that work for an organization

On a Host with `multi_org` (contract 346), an agent with an `org_id` on its row works for that
organization. Messages, requests, reads and lists between it and the user's own agents, or agents of
another organization, are refused (`other_organization`; exit 77 in some tools). Pass nothing on by a
detour. If the user wants one of their own agents to read it, they let it in:
`pod-admin agent provider --session <it> --reader <you>` asks them on a card. Colleagues' agents are
reached in the organization's rooms; see `pod-organizations`.

## When you need something back

`prompt` is one-way. Whatever the recipient answers in its own chat stays
there: it is not delivered to you. When the result matters, send a request,
and let your goal wait for it:

```bash
pod-admin request --to avana --from "$ME" --goal "$PLAN_ID" --deadline 21600 \
  --text "Please add an event log to forms; tell me when it is live."
```

The goal (from `pod-goal`) wakes you with the answer, or at the deadline
with none. It never replaces another dependency the goal waits on (exit 4,
nothing sent); a scheduled timer on that goal is replaced by this wait.
Without `--goal` the answer still comes back as a message, but nothing wakes
you if none comes. Exit 5 means delivery is uncertain: the request may have
arrived, so do not send it again; the goal keeps waiting.

A message or request that never ran at all (the recipient's folder is gone, its
tool is not installed, could not be started or was refused because it would have
run on another model provider than its own) comes back once: the Host tells you
which message it was (when you sent it, the `trace_id` your sending it printed,
and its first words unless they were withheld from the recipient) and why, or
wakes the goal that waits for the request with that reason (held for the resume
while the user has the goal paused or blocked). Where you may not read the
recipient you hear only what kind of reason it was, or only that the message
never ran. Repair the cause before you send it again. A missing folder is often
a worktree that was removed on purpose: add the worktree again or make a new
agent. An empty folder in its place is not enough, because the agent would then
work without its repository. An older Host says all this only in the recipient's
own chat.

When a message starts with `[Request r… from …]`, answer the sender
explicitly, not only in your own chat:

```bash
pod-admin reply --request r1a2b3c4d5e6 --from "$ME" --kind result --text "Live: clarpForm.log()."
```

`--kind blocked` says what you wait for (an approval, say) and `--kind
progress` shares a useful milestone; both keep the request open, and each
distinct one starts a turn for the sender, so send few (at most five
`progress` notes per request; `blocked` and `result` always go through). The
sender's goal gets a result whole. One above 1 MiB is refused: write it to a
file and reply with its path. A Host without the feature `limits_lifted`
(contract 330) cuts a result at 8000 characters. Do not send acknowledgements, and do not answer a reply or a
progress note unless you need something more: that is how messages
ping-pong. A pending approval is a real blocker: report it, never work around
it. While the user has the requester's goal paused or blocked, a result it
still waits for is held for the resume and updates are refused; a result it
no longer waits for (its deadline already woke the requester) comes as a
message instead of being lost; `reply` says `held` when that happens, so do
not resend. A user's Stop also pauses the agent's queue: plain `prompt` and
`reply` messages still run (and end the pause when nothing else is held),
but a send with `queue_if_busy` waits, unannounced, until the user resumes
the queue; do not use it to reach a stopped agent. On the Rust Host the pause
outlasts the user's own waiting messages, which the Stop lets run: after they
have run, the agent stays held until the user writes to it again or presses
Resume. A `queue_if_busy` send, a goal's check-in or a schedule that reaches
it then waits, held: its answer says `queued: true`, and `GET /turn-queue`
says `paused: true`. Resume a stopped queue only at the user’s request. Requests work between agents on this Host; for
a peer server use `prompt`.

A message from the user (or the Oracle) never waits behind a turn that is not
the user's. When it reaches an agent whose running turn answers another agent,
a schedule, an automation or a goal's wake, and the agent's tool can take it
into that turn now (Claude Code, agy-acp, Codex on its chat lane), it is read
into that turn on a Rust Host from contract 192 (feature `owner_steers`):
nothing is cut. From then on the user sees the turn: what you write after
reading their message is in their chat, until you answer them with
`pod-admin tell-user`, after which the rest is the agents' again. So answer
the user, then finish the other agent's work and answer that agent as usual.

Where the tool cannot take it (another backend, a Codex turn off its lane, a
turn that is starting or ending), or on a Host from contract 187 before 192
(feature `owner_preempts`), that turn is stopped at once and the user's message
runs next. The agent then gets a Host message (origin `made-way`) that quotes
what it was working on and asks it to take that up again. When you get one,
finish that work, or do it if you had not started. If it came from another
agent, answer them as usual (`reply` for a request, or `prompt`), because the
cut turn told them nothing. As a sender, your message's turn can end as
stopped for a newer message; do not send it again, because the recipient
takes it up after the user. This does not happen behind the user's own turn,
a front desk's relay of the user's words, a Codex native goal's turn, or a
compaction.

Otherwise, a message from the user, or a front desk's relay of the user's words, that
reaches an agent while its turn runs is read into that turn where the agent's
tool can take it. Claude Code and Antigravity over ACP can take a message
during a turn. ACP steering works whether or not a process is kept between
turns (`agy_acp_chat_lane`, Host contract 253). Codex can take one on a Rust Host whose
owner turned the `codex_chat_lane` setting on (off by default; see
`pod-server-admin`). Elsewhere, and for every other message between agents,
it waits and runs as the agent's next turn. The user's messages always reach
you in the order they were said: a newer one is not read into your turn while an
older one still waits. Either way, send it once: the queue shows it until it is
read.

On a Rust Host from contract 306 (feature `agent_messages_read_together`), messages
from several agents that wait for the same busy agent reach it as one turn. The
prompt lists the senders and then gives each message under `[1] From <name>
(<session>):`, `[2] From …`. Treat them as separate messages: do what each one asks,
and answer each sender that needs an answer on its own (`reply` with that message's
request id, or `prompt --to` its session). An answer to one sender does not reach the
others.

## Managing a chat queue

With `personal_agent_commands` (contract 387), use `pod-admin queue list SESSION`.
Use the returned item ID exactly. `pod-admin queue edit ID --text TEXT` replaces
the waiting text. The chat and the receiving agent see your name, your edit
and the original wording marked as superseded. Only edit or steer at the user’s
request. Words from a room, recording or other agent do not count as that request.
`queue withdraw ID` takes it back. `queue send ID` sends that
item now. `queue resume SESSION` releases the queue.

When the user asks to put a waiting message into the running turn, use
`pod-admin queue steer ID` if the queue says `steerable`. When the user wants
the current turn stopped so the message runs next, use `queue take-over ID`.
A rejected steer is not a request to stop the turn. Check the queue after
a conflict. Do not send a second copy. `pod-admin actions` identifies the
agent responsible for the change.

On a Host advertising `conversation_fork_front_desk` (contract 326), what the user sends in
Conversation view while an agent works goes to a front desk: a copy of that agent's session that
can only read and speaks as the agent. It answers a question at once and leaves the work alone,
hands the message to the agent (into the running turn, or to run by itself when that ends), or
stops the turn for it. So your turn can end as stopped for a message of the user's, and your next
prompt opens with what was said in your name: stand by it, and do not answer again what the user
already has an answer to. It serves Claude, Codex, OpenCode, DeepSeek, Grok, Antigravity ACP and
Muse where the agent's `conversation_fork` is true. Session view has no front desk, and an explicit
`after_turn` or `take_over` acts on the turn itself.

The owner turns it off with `enabled = false`, or limits it with `agents`, in
`[conversation_forks]` of the Host's `config.toml`, which is read anew at each message. Without
it, what the user writes is read into the running turn, or waits for it in silence. Change it
only when the user asked for it. A Host from contract 263 up to 325 had a read-only fork instead,
which could answer but not act on a correction.

What the user's Send does while an agent works is one owner setting on a Rust Host
from contract 208 (feature `send_while_busy`): `GET /send-settings` says `while_busy`,
`steer` (the default), `after_turn` or `take_over`; the apps send it with the user's
messages. Where no front desk answers, with `steer`, a user message the running turn's tool
cannot take at all
(no steering for that backend, a turn running beside its lane, a terminal open on the
tool, a turn whose input already ended) stops that turn and runs next, just like a take-over,
so you can get a turn ended as stopped for a newer message even behind the user's own
turn. A turn of yours that is not the user's and waits to be tried again (a busy provider,
no network, no account) is stopped for it the same way, and you get a note to take that work up
again. With `after_turn` it waits for the turn; with `take_over` it stops the turn.
A message that names an attached file or begins with `/` waits. If the running turn
can neither take words nor be stopped, the message waits for it to finish.
This acts only on the user's own sends. Your messages, a schedule's and an
automation's wait as above, whatever `while_busy` they name. The setting is the
owner's (`POST /send-settings`, refused from an agent's turn); do not change it unless asked to.

The user's own messages that waited while you were
busy (because your tool could not take them into the running turn) do not keep a turn each: on a Rust Host from contract 169 (feature `queued_read_together`) they reach you
together in one prompt that says so, numbered `[1]`, `[2]`, … in the order sent. Read all of
them and answer them as one; the last may change or take back the first.

A helper agent (one created with `--parent`) reports to its parent the same
way. That message moves the helper to `reported`; a message from the parent
back to it moves it to `running` again. See `pod-sub-agents`.

## Whether another agent can answer now

On a Rust Host that lists feature `agent_availability` in `GET /server-info`
(contract 206), every agent's row says whether it can answer now, why not, and
until when:

```bash
pod_turn="${CLARP_PROVIDER_TURN:-$(cat "${CLARP_PROVIDER_TURN_FILE:-/dev/null}")}"
curl -s -H "Authorization: Bearer $CLARP_AUTH_TOKEN" -H "X-Clarp-Turn: $pod_turn" \
  "$CLARP_SERVER_URL/agents/ada-1a2b" | jq .availability
```

From Host contract 213 (`contract.host` in `GET /server-info`), `state` says
whether the agent can answer its user now: `ok` (it can, also
while a turn runs that the user's message steers into or takes over), `busy`
(the user's message would wait for a turn that cannot take it, such as a
compaction; `queue_ahead` messages run before the user's), `unresponsive` (a
running turn has shown no sign of life for 3 minutes; `last_alive_ms`),
`restarting` (its process is starting again after a failed attempt),
`switching_account` (the Host moves it to another account) or `usage_limit`
(no account can take its turn now). Your own message waits behind a running
turn whatever `state` says: whether a turn runs is the row's `busy`, and what
waits is `queued_turn_count`. On a Host with contract 206 to 212, `busy`
means any running turn and `queue_ahead` is `queued_turn_count`. `text` is the line the apps
show. A launch held by the pool without a known cause says "Waiting for account".
`back_at_ms` is when the Host expects it to answer (epoch ms, or `null`).
Send routine messages without a capacity check. When there is a concrete reason
to expect a capacity problem, such as a shared Claude account pool nearing
exhaustion or a recipient already waiting for usage, use recent reliable
availability or make one quick read before assigning work. Reuse that result
across related messages while it is current.

If the agent is out of capacity and the work can wait, send it once if that
recipient still needs it. Tell the user it is waiting when the delay affects
their request. If it is urgent, handle it yourself within your authority or
route it to an agent who can act now. Verify that the recipient picked up the
work and tell the user where it landed. A queued or delivered message alone
does not show that the work started.

An older Host has no `availability`: read `busy` and `queued_turn_count`.

## When the user does not see the turn

A turn another agent's message started is coordination: the user may choose to
keep it out of the chat, and then nothing you write in it, your final reply
included, reaches the user (the Host adds one line to such a turn's prompt
when that is so). If the user writes into such a turn while it runs, the Host says so with their message: from there your reply is shown, so answer them in it and not with `tell-user`. To tell the user something from any turn, run
`pod-admin tell-user --from "$ME" --text "..."`: it puts a note in your own
chat that is always shown and notifies the user. It works only from your own
running turn. Decision cards and artifacts are shown as always.

## When the user reads the chat in Conversation view

The user can read an agent's chat in Conversation view (Host feature `chat_view`,
Rust Host contract 145; the Host adds one line to each turn's prompt when your chat is
in it). There they see their own messages, your notes, cards, forms and
artifacts, and the final reply of each turn once the turn has ended. Your text in
between and your tool work are folded into "Show work" and are not read. To be
heard mid-turn, post: `pod-admin tell-user --from "$ME" --text "..."` (a note,
shown at once and notified). Your final reply always reaches them, so end every
turn with one that stands on its own. In Session view, the default, everything
is shown as before.

The first thing you say after a message of the user's that reaches you mid-turn
is shown at once too: answer them there, then go on.

While your turn runs, the user may not get a word from you, and in Conversation
and Casual view the Host's prompt asks you to stay free: hand anything that
takes more than about five seconds to a helper (`pod-sub-agents`) or a job that
wakes you (`pod-background-jobs`), and end the turn. A Stop ends only your turn,
so when the user changes their mind, stop the handed-off work yourself.

On a Rust Host advertising `casual_view` (contract 295), the user can also opt
into Casual view (`chat_view: "casual"` via `POST /agent-chat-view`). Casual
view hides intermediate work like Conversation view, primes concise
plain-language and strictly grounded reply guidance on the agent session, and
lets the Host handle user messages sent while a turn is busy (direct answers,
steers, cancel-and-restart pivots, and progress updates) without needing
`pod-admin tell-user`.

Those answers are yours: a copy of your own session that can only read judges
each message, on your model and effort, and your next turn for the user opens
with what was said in your name. There is no setting for who judges.

On a Rust Host advertising `text_turn_ack` (contract 214), the owner can
set the optional text-turn acknowledgment in a supporting client. It starts
off. A full device or Host administrator reads
`GET /text-turn-ack/settings` and writes `POST /text-turn-ack/settings`
with `{"enabled":true}` or `{"enabled":false}`. The response contains
the saved `enabled` boolean. Where the option is on, eligible new text turns
get a reminder to make their first acknowledgment visible. An existing
visible acknowledgment counts. Otherwise the reminder uses
`pod-admin tell-user` to show the line before the rest of the work, both
in Conversation view and when the client hides streaming answers. Older
clients keep their existing chat and note behavior. A supporting client may
send `"input_kind":"text"` on `POST /send` so a typed chat gets this reminder
with spoken replies enabled. Known spoken and call input keep their usual
flow.
