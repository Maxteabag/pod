# Long-lived sessions and safe rotation

Scope of the audit is the Rust Host at `8dcb7ec0f1`. The accompanying change
checks the source on the agent thread for fresh, compacted and restored
chats. Automatic rotation remains off.

## Performance evidence gate

**Failed for an on-demand, single-reply handoff.** In the
[paired ACP experiment](../../evals/session_rotation/README.md), preparing
the brief and answering took longer than the full log in 19 of 20 pairs.
Both conditions passed every synthetic task. The shorter reply latency
with a brief already in hand excludes its preparation. Reuse across later
turns remains unverified.

**Unverified for production.** The writer check is a correctness fix.
Its CPU, memory, latency and token effects have no paired benchmark.
The architecture below is a design for evaluation. There is no measured
performance claim for automatic rotation, generation switching, idle lane
retirement, background preparation, native disk compaction, segmented
summaries, or any change to the Host. The earlier pilot data below lack
paired CPU and tail latency measurements. They cannot establish a speedup
or eliminate the possibility of a quality regression.

## Three things that grow independently

The Host keeps an agent log and turn spools. The tool keeps its native
session. An optional lane may keep a process warm. Eviction ends an idle process
while the next turn can reopen the same native history. A provider
cache hit still counts toward input context when the tool reports a cached
prefix. The Host already shares a memory budget across lanes and evicts idle
ones (`clarp-host/src/lane/{mod,room}.rs`).

- **Claude** resumes a project JSONL by ID. It alone implements
  `Backend::shortens_with` for `POST /compact`. The stream reports compact
  boundaries and sometimes post-compaction tokens. Last request input
  includes cache creation and reads (`clarp-backend/src/claude/`).
- **Codex** resumes a rollout thread via exec or the app-server lane. The
  stream recognizes native compaction. For the gauge use the lane context
  or rollout's last token usage. Exec totals accumulate across a thread
  (`codex/interpreter.rs`, `past/codex.rs`).
- **agy-acp** resumes an ID in the profile's conversation database. The
  optional lane keeps the transport. ACP usage updates give context used,
  while the prompt charge includes cached reads and can accumulate across
  steers (`agy_acp/interpreter.rs`, `clarp-acp/src/schema.rs`). Installed
  agy 1.6.6 offers a separate idle disk compactor with backup and undo.
  A dry run on a new synthetic ID skipped files modified within ten minutes.
  After that interval the isolated one-message probe compacted in 1.142 s.
  Its active DB plus WAL fell from 1,016,272 to 524,288 bytes, excluding
  shared memory. Backups kept all 1,016,272 original bytes, so total storage
  grew. Undo restored the original file sizes in 0.267 s. Its impact on
  tokens, RAM and multi-week stores remains unknown.
- **Grok** resumes a session directory with `chat_history.jsonl` and
  `summary.json`. The latter indexes the session. Only confirmed
  single-request usage updates the gauge. There is no kept Grok lane.
- **Muse** keeps dated `session.jsonl` files and can use a serve lane.
  Its adapter sums usage across models. Neither Muse nor Grok reports
  a separate cache breakdown here, and the Host refuses both as readers
  for nonempty compacted chats (`past/native.rs`, `grok_muse.rs`,
  `clarp-host/src/once.rs`).
- **OpenCode** resumes a session in per-agent SQLite. Native compaction
  messages are hidden from replies. The gauge includes the last step's
  cache reads and writes (`opencode_store.rs`, `opencode_stream.rs`).
- **DeepSeek** uses that same implementation and lane type. Provider
  limits and cache behavior can differ. Both cards use the fallback
  one-shot command for summaries, with a single argument below 128 KiB
  (`clarp-kernel/src/janitors/routing_input.rs`). Check permissions before
  automating this path. It invokes `run --auto` without the dedicated
  isolated reader used by Claude or Codex.

None of these adapters guarantees a rotation at a fixed turn count. At
100, 1,000 and 10,000 simple two-row turns the Host extraction needs
1, 10 and 100 pages of 200 rows respectively. Tools can add more rows.
The retained input depends on actual content and provider compaction.
On an invalid session or after certain rejections the actor can start
fresh with a bounded recent reconstruction (60,000 bytes). The janitor
`afresh_above` option explicitly carries nothing. Neither is a continuity
strategy for long-lived conversations (`clarp-actor/src/turn_run/mod.rs`).

## What the manual switch does

`pod-admin chats new --compacted` defaults to `turn_end` for self. A 202
only schedules a switch. The newest request wins in memory and is forgotten
on restart. A message that overtakes the switch is answered first, and the
switch is then tried again. An idle agent can have an active conversation between replies.
There is no conversation quiet period (`session_history/later.rs`).

An `agy-acp` agent writes the summary itself, as described below. For any
other the Host pages the conversation into memory, builds a text projection
and asks the same backend, model, effort and binding for one summary. There is
a 180-second model timeout, a request for at most 1,500 words and a hard
16,000-character validation limit. There is no chunking. Profiles-only
mode or a failed summary leaves the chat unchanged. With no extracted
messages the route starts fresh. The first turn receives the summary and
a notice remains in the chat (`agent_transit/runner.rs`,
`session_history/{archive_rows,mod,routes}.rs`).

The archive stores projected text and the old native ID. It omits tool rows,
commentary, hidden blocks and original routing details. A compatible restore
can reuse the native session. Goals, goal ledger, artifacts including decision
cards, and published media are copied. Contact settings, helpers' separate
agents and the working directory exist independently. Job records, helper
receipts and delivery traces fall outside the copied ranges. The summary
does not query these books or inspect worktrees. Preferences, rationales
and unrecorded work can disappear from the next model's view
(`clarp-actor/src/session_ops.rs`, `clarp-kernel/src/journal/kind.rs`).

The actor now compares the source conversation ID and revision immediately
before any destructive steps. This closes a race where an agent could
finish work during the snapshot write and appear idle again. Lane retirement
can still wait up to 15 seconds and failures are logged. Deleting the live
log and spool, reseeding, indexing the archive and updating fleet identity
remain separate operations. A crash or I/O failure between them can lose
state (`clarp-host/src/agent/services.rs`).

### A handoff the agent writes itself (`agy-acp`)

Antigravity passes on the first 192,000 bytes of a message, so a summary of the Host's record of
a long chat lost its newest part or failed. An `agy-acp` agent now writes the summary itself, with
the prompt measured in [the paired experiment](../../evals/agy_long_conversation/README.md):

1. The Host notes the conversation ID and head revision, and reads the chat for the archive.
2. It copies the agent's Antigravity conversation into a private profile under
   `<data>/conversation-copies/`, through SQLite, so that the write-ahead log is in it. The login
   is linked. A bound agent stays on its own provider (`clarp-backend/src/agy_acp/copied.rs`).
3. It asks for the handoff in the copy, sandboxed, with every permission declined
   (`clarp-host/src/once/conversation.rs`). User messages after the agent's last answer go
   along, as its conversation may not have them.
4. A message, note or turn that comes meanwhile ends the writing (409). Otherwise the actor
   compares ID and revision once more and switches, as below.
5. The next turn opens a new Antigravity conversation with the handoff before the user's message.

The copy is there because agy cannot fork a conversation: asked in the conversation itself, the
question would stay in it after a failure, and a message that came meanwhile would put two
programs into one conversation. The copy needs as much disk as the conversation file and is
removed afterwards, or at the next start of the Host. The whole reply is read, since the driver's
closing line holds only its first 4,000 bytes. A failed, empty, cut or too long handoff is a 502
with the reason, and there is no fallback to another way. A Host in profiles-only mode refuses, as
for any summary. The experiment measured the conversation itself, in a copied profile. What
an agent forgets of a real month is not measured.

## Unverified design for evaluation

1. Keep automatic switches off. Record per-agent observations on completed
   turns with backend, binding, native ID, turn count, last request context
   and window, cache reads and writes where reported, native and Host bytes
   including WAL, and lane PSS. Keep missing readings unknown. For shared
   files report their scope. Separate memory pressure, disk growth and
   prompt pressure. Measure idle process retirement separately under memory pressure.
2. Make rotation recoverable. Persist a request keyed by agent, conversation,
   revision and binding. Stage the complete old journal, bodies, spool and
   immutable native reference under the original access policy. Preserve
   live jobs, helper links, deduplication receipts and queue state across
   generations. Verify checksums and restore before switching. Flush the
   next generation, atomically switch one durable manifest, reconcile index
   and fleet on replay, and keep the previous generation for rollback.
3. Use explicit physical budgets and a configured quiet window to request
   preparation. Pin a snapshot and prepare outside the mailbox. Postpone
   while the user is composing, calling or steering, while work is queued,
   paused, running or moving, or while a terminal or native goal owns the
   session. Require verified lane retirement. Recheck all conditions,
   generation, policy, binding and revision on the writer. A new user
   message wins and invalidates preparation. Never stop a turn.
4. Give the same authorized model the living brief, current books and
   read-only access to all source pages. For long histories process every
   range with durable coverage receipts and let the model reconcile changes.
   The model chooses what matters and whether to defer. Include an
   access-checked saved-chat ID, message anchors and a scoped recall or
   clarp-memory lookup only where that index covers the archive. Keep
   agent-only material out of public notices. Fail visibly and retain the
   source on missing coverage, lost permission, unreadable pointers, or
   provider failure. Never silently replace a failed summary with fresh.
5. Before enabling, replay several generations with changed decisions,
   branch renames, pauses, late arrivals, jobs, crashes at each write and
   provider isolation cases. Require at least 95% continuity, zero privacy
   or delivery failures and measured benefits including the summary cost,
   cold reopen and cache loss. Verify that the previous record remains
   retrievable. A summary alone cannot guarantee lossless recall.

## Earlier synthetic pilots (incomplete for the performance gate)

Each trial serialized N user and assistant pairs as text. Numbered checks
and acknowledgments surrounded 12 shuffled facts spanning the history.
One outdated branch was superseded. A fresh CLI answered the same question
from either the full text or a new model-generated brief. The summary used
`SUMMARY_ASK` from `clarp-backend/src/transit/budget.rs` with a JSON response
request and the next prompt used the Host's compacted opening. The ACP prompt
also explicitly restricted the summary to the synthetic ledger. The fixtures
used no real conversation logs or personal examples. A discarded Claude
pilot included account metadata in generated summaries that the harness
passed to the next Claude invocation before the problem was detected.
Future synthetic tests must check generated handoffs before
feeding them back, even with tools disabled and an empty home.

Scoring was strict equality on five branch and next-action pairs, three
constraints, two unresolved option sets and two design choices with their
reasons. Each counts once. Seeds 41 and 42 reversed the order of the two
conditions. CLI startup, provider response and local transport are included.
Peak RSS is Linux wait4 for the CLI, excluding the Host and any persistent
fleet. The model calls used subscriptions. These are single-prompt replays,
so they do not measure thousands of real native turns, the time to rotate
the Host log, warm-lane PSS or multi-week retention. Runner and account
availability, prompt cache hits and reasoning length affect latency.

Each line gives **input tokens / output tokens / elapsed ms / peak RSS KiB**
in the order full, rotated, summary generation. Output uses the CLI's own
field. Cached input comes within the Codex input figure.

### Codex CLI 0.164.0, subscription default

Both conditions scored 12/12 in all six pairs. Codex reported 107 output
tokens on every answer. The 31,563 ms cold observation had zero cache hits.
At 10,000 pairs, median input fell by 89.1% while median wall time went
from 6,118.5 to 6,053 ms. The second rotated answer was slower. There is
no demonstrated general RAM or latency win.

- 100, seed 41 — 14319/107/31563/286104, 13369/107/5478/293500, 14352/185/6222/293336
- 100, seed 42 — 14319/107/5354/393212, 13404/107/6002/418264, 14352/220/6850/419416
- 1,000, seed 41 — 23313/107/7137/267980, 13395/107/6421/312852, 23346/219/7356/277124
- 1,000, seed 42 — 23313/107/5622/391220, 13397/107/5102/392712, 23346/217/7083/400780
- 10,000, seed 41 — 122308/107/6276/310220, 13412/107/4866/278568, 122341/223/6565/311744
- 10,000, seed 42 — 123895/107/5961/308432, 13404/107/7240/372748, 122341/218/10773/408168

### agy ACP 1.6.6, gemini-4-neon-high

At 100 and 1,000 pairs all six answers scored 12/12. At 1,000 pairs the
median next prompt fell from 29,528 to 15,760.5 input tokens. The median
response took 20,398 vs 9,266.5 ms, with 43,055.5 ms spent generating the
brief separately. Peak RSS increased from 338,204 to 352,066 KiB. Reasoning
varied considerably. All three initial pairs reported zero cache reads.

- 100, seed 41 — 16937/1166/11381/355456, 15789/755/7232/382148, 16972/2483/18177/375088
- 1,000, seed 41 — 29527/1936/26329/314544, 15751/688/7937/357620, 29569/8405/46778/338308
- 1,000, seed 42 — 29529/1982/14467/361864, 15770/1024/10596/346512, 29572/6532/39333/348544

A second native turn resumed each 1,000-pair ACP session from disk with a
new process and asked only for the branch and one pending decision. All
four answers scored 2/2. Input below includes cache reads, respectively
29,528 and 29,530 for the original sessions and zero for the shorter ones.
A smaller prompt can still incur more uncached input. In these responses
`totalTokens` equaled input plus cached reads plus output. Adding
`thoughtTokens` again would overstate totals for this version. The ACP
reader accepts either inclusive input or separate cached reads when the
reported total confirms the split. If neither sum matches, it keeps the
reported input and output and logs the discrepancy once per process.

A second synthetic session on agy 1.6.7 confirmed the separate cache shape.
On resume the input was 2,323 plus 72,035 cached reads and the output was
50 including 48 thought tokens. The provider reported 74,408 total. Use
the reported context update for pressure.

- Seed 41 — 31703/183/6631/305188 vs 16679/152/6461/301248. Startup through resume took 964 vs 884 ms.
- Seed 42 — 31751/202/17556/303696 vs 17034/137/16182/309428. Startup through resume took 1076 vs 913 ms.

### Long ACP input can lose evidence before the model sees it

Seed 42 had 382,506 ASCII characters of conversation. The ACP native
`transcript_full.jsonl` recorded a truncation marker after 192,000 bytes
of the input envelope. Four active branches, one decision and one rationale
were missing. The apparent model window did not protect the request.

- The full prompt with the question last lost the question itself. The
  harness stopped on a tool request. The three tool calls were canceled.
  Moving the question first produced **6/12**, 89663/1773/24204/426460.
- Asking for JSON up front yielded a syntactically valid single brief,
  89697/2347/18073/387596. It lost 191,466 bytes in transport. The next
  answer scored **6/12**, 15760/677/6708/420320.
- With the installed read-only shim and the Host's schema at the end,
  a 383,071-byte request lost the schema and the same six facts. The shim
  exited successfully in 28,772 ms, 90383/2254 input/output and 413192 KiB
  peak RSS. The reply lacked the required summary field. The Host would
  reject this response. This tested the shim independently of the HTTP route.
- Two consecutive source ranges with the JSON request first took
  89637/1748/16220/380780 and 90268/2550/24770/389540. Both source ranges
  were present verbatim in the native records. The tool still truncated
  224 and 202 bytes of trailing envelope. The two briefs, supplied together
  in chronological order, yielded **12/12**, 15899/1066/18663/415636.
  Preparation alone took 40,990 ms. Allow room for the entire tool envelope,
  including a trailing schema, when choosing a production page size.

Seed 41 used the installed read-only shim with three consecutive ranges
and the schema at the end. Native records contained each request in full
including the schema, with no truncation marker. The three calls used
65459/1676/32876/406376, 66164/2095/17774/424560 and
66109/1630/17152/419340. Preparation took 67,802 ms. The following
ACP turn used 16107/765/9550/420756 and scored **12/12**. This supports
testing segmented reads with verified coverage before any automatic
switch. It does not establish quality over repeated rotations.
