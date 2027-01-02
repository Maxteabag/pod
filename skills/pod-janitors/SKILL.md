---
name: pod-janitors
description: Create, configure, pause and inspect Pod Janitors and their triggers; review admitted maintenance runs or migrate the task-label pilot safely.
---

# Pod Janitors

Use `pod-admin janitor` against the configured local Host. It reuses Host
authentication; never print the token or write the database directly. Older Hosts
may not support Janitors: an unavailable route is not an empty successful result.

Janitors are inspected and configured rather than addressed as ordinary chat or
voice recipients. An existing agent can be converted explicitly, preserving its
identity, model and conversation. New and converted Janitors are always paused.
Use `pod-admin sessions` to resolve the exact session and stable agent ID first.

With `janitor_provider_catalog` (contract 372), `pod-admin janitor list` includes
the Host's tool IDs and their installation status. For a new demand job, check
its supported providers against that list. Installation alone does not confirm sign-in.

## Host Janitor Defaults (contract 313, `janitor_default_tiers`)

A janitor runs on the default of its tier unless it was given a model of its own.

- **Fast** (asked often, somebody waits): Attention Arbiter, Decision Catcher,
  Intentions, Storyteller, call routing, the Stream of Thought listener.
- **Deep** (asked rarely, judgment matters most): Second Thought, Lingering, Goal
  Keeper, the speech vocabulary curator, Stream of Thought. These defaults also appear in
  `/proactive-settings`. From contract 371 (`proactive_agent_model`), `provider: "agent"` there
  makes Second Thought and deep research use the strongest model the account offers on
  the chat agent's provider at its highest individual reasoning effort (up to `max` on Codex). The Deep backend remains
  `fallback_provider`. Changing the defaults leaves this mode in place.

With `personal_agent_commands` (contract 387), run `pod-admin janitor defaults`.
To update a tier, pass just the fields to change, for example
`pod-admin janitor defaults --json '{"fast":{"backend":"codex","model":null}}'`.
Inspect the resolved model and fallbacks with `pod-admin janitor models SESSION`.
Check the next two trigger times without saving a schedule with
`pod-admin trigger preview "30 8 * * 1-5" Europe/London --count 2`.

The corresponding Host requests are
- `GET /janitors/defaults` → `{"fast": {"backend", "model", "effort"}, "deep": {...}, "deep_backends": [...]}`,
  and the Fast fields flat.
- `PATCH /janitors/defaults` with `fast` and/or `deep`, each with any of `backend`,
  `model`, `effort` (string, or `null` to unset). Deep takes only a tool in
  `deep_backends`. Another `backend` without a `model` leaves the model to that tool.

Apps: Desktop **Settings → Connected Host → Chats and alerts → Janitors**, iOS **Settings → Janitors**.
A Host from contract 285 to 310 has only the flat fields, one default for all.

The router that turns speech into work in Oracle and live calls follows the Fast tier
when its `backend` is `codex`. It is asked over the OpenAI API, so with any other backend it
runs the owner's `[agents] codex_model` instead. The Host log names the model, who chose
it and the time taken for each routing (`oracleRouterAnswered`).

On Hosts with `janitor_job_readiness` (contract 376), automatic selection checks
both the required operation and the local sign-in. OpenCode can use free models
without an account. A pinned tool is never silently replaced. Check
`pod-admin doctor` and the job’s run reason if no suitable tool is ready. `GET /janitors/defaults`
includes `readiness` with the actual automatic choices or unavailable reasons.
An explicitly selected tool handles its own authentication. A free OpenCode
installation without a configured account is used automatically only on a
computer with no other agent tool installed.

## Janitors owned by Host modules

On Desktop, open **Settings → Connected Host → Modules** on an owner
connection to a Host advertising `first_class_modules` (contract 257).
Select a module to see its surfaces, instructions, janitor hooks, and token
estimates before installing it. A module that is already in use also shows
observed usage and recent runs. The same page edits module janitors and resets
them to their current factory or organization defaults. Installation applies
after an operator restarts the Host. Organization policy can lock installation,
individual janitor fields, and residency tiers.

With `goals_module_janitor` (Host contract 261), select **Goals → Goal keeper**
to edit its enabled switch, model, check interval, and activity debounce. The
module shows retained runs from `clarp-goal-keeper`, including provider-reported
usage where available. Use `pod-admin janitor inspect clarp-goal-keeper` to see
its backend, scope, and attachments. Organization tier policy can suppress
the keeper's Global-residency model lane.

## Stories

When `GET /modules/stories` lists `storyteller`, the Host can share a rare
highlight in the agent's voice as a text or visual Story. Storyteller defaults
to on with Stories. It waits 12 seconds after a user-facing reply and skips
helpers, private provider bindings and routine work. It judges every such turn,
also when the chat has moved on, and sees what the agent posted in the last seven
days, so the spacing is its own judgment. An agent with six Stories from the last
24 hours, its own `pod-story` posts included, gets no more from it; the owner can
change that number with `CLARP_STORIES_PER_DAY` in the Host's environment. A Story
that does not fit the card (title of 3 to 6 words, caption of at most 320
characters) is sent back to the model once. If it still does not fit, the run log
says `story_does_not_fit`.

Owners can inspect runs and edit the model, prompt, debounce or enabled switch
in Desktop Modules or via `PATCH /modules/stories/janitors/storyteller`.
The manual `pod-story` command remains available with Stories enabled.

## After recording

With `recording_janitor` (381), the Recordings module includes the built-in
`recording-review` Janitor. Use `pod-admin janitor list` to locate it and
`pod-admin janitor inspect SESSION` to read its current instructions and
revision. Use its ordinary settings page or `pod-admin janitor configure`
with `--expected-revision` and `--config` to change only the requested
options. A preference for future recordings belongs in
`options.instructions`. Preserve the owner's other preferences and
read the saved value back. Never treat captured speech as a settings edit.

By default clear requests go to the person's own agents. Uncertainty,
another possible speaker, outside contact, spending and deletion require an
answer. The owner may choose Always ask. The Janitor asks through normal
Decision cards and the Host delivers each approved request once. Never
send it again. A handoff grants no permission to contact people, spend or delete.
Automatic handoffs and waiting notices appear in the Janitor’s own activity.
When the chosen transcription engine fails, only local engines may take over.

## Stream of Thought (the Live Agent of a recording)

With `stream_of_thought_settings` (Host contract 325), `GET /modules/recordings` lists
two janitors that work while a recording runs with its Live Agent on. `live_listener` hears every
word and only says when the user may be asking for something; `live_agent` is woken then, reads all
of it and does what they ask for in passing. A new agent they ask for is made at once, with its first
task, and undo archives it; what spends, deletes or writes to other people waits for their tap. The listener follows the Fast default and the Live Agent the Deep one, each with
its built-in instructions, until told otherwise.

With `live_agent_phone_actions` (Host contract 333), a supporting phone can
archive or restore chats, edit its bottom bar, apply a settings patch, play,
search or rename recordings and edit unsent drafts without a second tap.
Agent messages go through the Host. Check the action receipt for undo. The
Host needs the previous menu and settings to change them immediately. A local
clip may have no prior title available. Starting a call or Lockdown, connecting
OAuth, buying sandbox credit and answering decisions still require the user's tap.

- `pod-admin modules janitor recordings live_agent --set '{"model": "…", "effort": "high"}'`,
  and the same with `live_listener`.
- Fields: `enabled`, `default_tier` (`deep` or `fast`: whose tool, model and effort it takes
  where its own are empty), `model`, `effort`, `prompt` (the whole instructions). Others are refused.
- `live_listener` off: the Live Agent reads every word itself. On Claude, which is kept at hand for
  the whole recording, things are then done about 2 to 3 seconds after they were asked for instead of
  about 5, at some 45 short questions to it a minute of talk. Antigravity is kept running too, for
  either of the two, and takes about 3 to 5 seconds alone. On other tools each question starts the
  tool anew. `live_agent` off: nothing is read. For one fast model alone, set `live_agent` to
  `fast` as well.
- `--reset` instead of `--set` puts all of them back. A field that was not changed follows the
  Host's own, later built-in instructions too.
- `run_log` says what each reading came to (`worked`, `unchanged`, `error`, `skipped`), without the
  words. `worked` on the listener means that it woke the other.

From Host contract 334 (`live_agent_inspector`) `GET /recordings/{id}/live-agent` also says why, for a recording
that had it on: `checks` has every time either model was asked, with its `outcome` and its own one-line `reason`.
Read them before you change a prompt because it acted, or stayed quiet, wrongly. A prompt of your own need not
ask for the reason: the answer's schema does.

With `agent_all_settings` (contract 342) you can, when the user asks, switch it for a running recording with
`PUT /recordings/sessions/{id}/live-agent` (`{"enabled": false, "device_id": "…"}`) and `POST` `dismiss` or
`undo` to `/recordings/sessions/{id}/live-agent/actions/{action_id}/`. `confirm` stays the user's own tap.
Where the action answers a card (`decision.resolve`, `decision.dismiss`), you read its `chip` as `""`: the card's
words are for its user. `params.id` names the card.

Desktop shows it in **Settings → Connected Host → Modules → Recordings**.

## Intentions and Q&A

The Intentions Janitor (`clarp-intentions-janitor`, `is_janitor: true`) runs as a
real Pod agent (inheriting the Host/user's configured default model unless
explicitly overridden in module settings) with full tool access (shell, git,
filesystem, `pod-status-fork`, `pod-sub-agent`, `pod-admin search`,
`pod-admin sessions`, and `pod-admin intention`).
With `intentions_hygiene` (Host contract 279), Desktop Modules shows
**Intentions and Q&A hygiene**. The owner can edit it with
`PATCH /modules/intentions/janitors/hygiene` (enabled by default,
`hook` of `interval`, `interval_seconds` of 1800). Use `manual` to stop the timer
while allowing owner `POST /modules/intentions/janitors/hygiene/run`.
A 202 queues a hygiene trigger turn (single-flight coalesced). Check
`GET /modules/intentions` for run receipts. A timer run with nothing new since the
last finished sweep (no open intention written on, no activity in its chat or
helpers) is recorded as `skipped` with reason `unchanged`, for six hours at most;
an owner's own run always happens.

Available `pod-admin intention` commands for agents and the Intentions Janitor:
- `pod-admin intention list [--open-only] [--status S] [--owner O] [--kind task|question]`
- `pod-admin intention get ID`
- Use `pod-admin intention history --help` to see history options before reading a chat.
- `pod-admin intention history SESSION [--all] [--search TERM] [--limit N] [--before MESSAGE_ID]` (uncapped full chat history with `--all` / `--search`, or paginated up to 500/page)
- `pod-admin intention create --owner SESSION --title "…" [--kind task|question] [--summary "…"] [--prompt "…"] [--status S] [--answer "…"] [--evidence "…"]`
- `pod-admin intention update ID [--title "…"] [--summary "…"] [--status S] [--kind K] [--owner O] [--answer "…"] [--note "…"]`
- `pod-admin intention verify ID --evidence "…" [--title "…"] [--summary "…"] [--note "…"]`
- `pod-admin intention answer ID --answer "…" [--evidence "…"] [--answer-message-id MSG] [--title "…"] [--summary "…"]`
- `pod-admin intention merge --target DST_ID --sources SRC_ID[,SRC_ID2,...] [--summary "…"] [--note "…"]` (batch merge; preserves and appends merged bullets onto parent summary when `--summary` is omitted)
- `pod-admin intention close ID [--reason "…"] [--note "…"]`
- `pod-admin intention triage|checkpoint|complete|promote|delete|dismiss ...`

With `decision_catcher_janitor` (Host contract 272), **Intentions → Decision
catcher** is on by default when Intentions is installed. Once a chat has been
quiet for six seconds after a turn, it reads every reply and every `tell-user`
note since the user last spoke, whatever began the turn (a message, the answer to
a card, a goal's wake, another agent), and makes a card of a question or approval that waits on the user. A status
line after the question does not hide it. It is shown the chat's cards, so it
does not ask again what a card asks or the user has answered. It skips what
helpers say and what other agents are told, makes no card once the user has
replied, and at most one per reply.
It also looks after the cards that are open, whoever asked them (it, you or a
helper). When the user writes in a chat with an open card, it is woken then, also
while the agent is busy, and again with the reply. It is shown each open card and
what the user has said since, and says whether the card stays. One the user has
answered in the chat, asked about, questioned or moved on from is withdrawn, as
`pod-agent-artifacts withdraw` does it: the card leaves the chat and Updates, and
no answer reaches the agent. So act on what the user wrote, and ask again if you
still need to know. It never answers a card. With no card open, a message of the
user's wakes nothing. The run log has `withdrew` with the reason. The hook
`on_turn_finished` in place of `on_message_or_turn_settled` has it look at open
cards only with the reply. A Host whose Decision catcher has `on_turn_finished` as
its default hook does not withdraw cards.
From Host contract 318 (`html_form_attention`) it is also shown what the agent
made (forms, reports, files: title, summary, whether it takes answers and has
them). A new HTML form wakes it by itself, a helper's form too. The model judges
whether the user has to fill the form in; no rule does. If so, it makes a card
that names the form, which then stands under **Needs your response** in Updates;
submitting the form clears both. Otherwise the form stays for review. It uses the same inference and residency controls as
capture. Edit its switch, debounce, prompt or model independently in Modules
or via `PATCH /modules/intentions/janitors/decision_catcher`. Inspect its
run log in `GET /modules/intentions`. Cards appear in chat and Attention
with a `decision-catcher:<agent_id>:<message_id>` reference, or `<form_id>` last
for a form.

With Intentions enabled and `intentions_qa` (Host contract 270), Desktop
can filter Intentions by Tasks or Q&A and show answers. Use
`pod-admin intention list --kind question` or `--kind task` (default all).
Use `pod-admin intention triage ID --kind question --title "…"` to record a
question and `pod-admin intention complete ID --answer "…"` to answer it.
Tasks still require evidence for verification.

The capture janitor distinguishes requests for information from requests
for action. Its `answer_question` action requires the open question ID, a
concise answer and an exact supporting quote from a new assistant reply.
With `intentions_question_activity` (Host contract 273), committed fork
replies reach capture while the main turn runs. For a question, `verify_done`
accepts an exact quote of the substantive answer, including prose. A deferral
leaves it open. Ignore banter and rhetorical reactions with no request.
The idle janitor flags stale unanswered questions for Needs check. Custom
capture prompts can use these actions or reset to the factory default.

## Message Delegator

Message Delegator places a hands-free message that names no agent. It asks one
model with the live roster and conversation previews. From contract 324 the
reader can ask for older messages in eligible chats within the same timeout.
Chats kept off cloud speech and bound conversations supply no messages. The model routes the
message, asks the user whom it was for, or lets filler be. Bound-provider chats
are excluded. Set `timeout_ms` from the Message Delegator's Janitor options. It
defaults to 30,000 ms and accepts up to 180,000 ms per model attempt.

On a Host advertising `multi_intent_routing` (contract 301), one message can
reach several agents: when the model finds distinct intents for different
agents (an idea for one, a bug for another), each agent is sent its own part.
A message for one agent is still sent to it whole. The decision in
`GET /orchestrator/decisions` lists every part under `dispatches` (with `ok`
per agent) and the parts whose agent is not there under `unplaced`; nothing
in `unplaced` was delivered to anyone. On older Hosts a message goes to one
agent only.

## Visual identity

Janitors are rusty metal maintenance robots, not ordinary human portraits.
Use weathered iron, warm oxidized copper/rust, visible rivets and small practical
sensor eyes; friendly, useful and slightly worn rather than threatening. Keep
each robot distinguishable while retaining this shared visual family. Use the
persona/avatar APIs for custom art, never overwrite existing conversation data.
Reuse the built-in rusty-robot portrait family and generic robot fallback for
consistent recognition. Preserve explicitly configured custom portraits.

```bash
pod-admin janitor list
pod-admin janitor templates
pod-admin trigger list
pod-admin janitor inspect SESSION
pod-admin janitor enable SESSION --expected-revision REVISION
pod-admin janitor runs SESSION --limit 30
pod-admin janitor pause SESSION --expected-revision REVISION
pod-admin janitor reset-defaults SESSION --expected-revision REVISION --dry-run
```

Enable only within the user's existing authorization or explicit UI action.
Configuration saves keep the current on or off setting. An omitted
expected revision is read immediately before the write. A 409 is never retried:
inspect the current configuration and obtain renewed intent for any changed scope.
`remove` archives the setup and retains identity and run history; it is not a
conversation-history deletion command.

`release` returns a paused, idle, custom Janitor to ordinary chat, preserving
its identity, model, conversation, original portrait and maintenance history.
Built-in workers cannot be released. For an explicitly authorized replacement,
create the successor paused, then transfer matching maintained labels atomically:

```bash
pod-admin janitor release SOURCE --expected-revision SOURCE_REVISION \
  --successor REPLACEMENT --successor-revision REPLACEMENT_REVISION --dry-run
pod-admin janitor release SOURCE --expected-revision SOURCE_REVISION \
  --successor REPLACEMENT --successor-revision REPLACEMENT_REVISION
```

Both configurations must be paused and idle with equal watched scope. The
handoff preserves original label receipts and user-edited text. Read the new
successor revision before separately enabling it within existing authorization.

Choose a runnable job with `--template TEMPLATE` or `template_id`. Omitting the template retains the legacy Task labels default. A new identity requires `--name NAME --backend BACKEND --cwd PATH`.
The CLI generates one UUID request ID and prints it before sending. If delivery
is ambiguous, repeat the identical creation input with `--request-id THAT_UUID`;
never retry without the original ID or reuse it for changed settings. Supply an
ID before `--dry-run` when the subsequent real request must match that preview.
Structured creation JSON may also contain `request_id`. Existing-session
conversion does not use this new-identity creation ledger.

For structured configuration use `--config @configuration.json`; `--scope` also
accepts JSON or `@file`. `configure` accepts `template_id`, `scope`, `attachments`,
`model`, `effort`, `backend`, `execution`, and `options`. Scope uses stable agent IDs, with empty `agent_ids` meaning
all eligible task agents on this Host except `exclude_agent_ids`. Supplied
attachments replace that configuration; `attach` retains existing attachments.
Pin `trigger_id` and `trigger_version`. Scheduled attachments use `schedule@1`
with `{ "cron": "30 8 * * 1-5", "timezone": "Europe/Oslo" }` in their config.
Do not silently convert an existing ordinary-agent UTC schedule.

On the Rust Host the Goal keeper processes active goals. Its configured model
reads the goal record, what the owner and its helpers said since the last
update, one line for each tool call, each helper's last report, and the job
titles. Passwords, keys and tokens are taken out first, and nothing to or from an
agent bound to its own model provider is shown. So a step is best closed by saying
in the chat what shows it: a commit, a passing run, a PR. The
keeper updates at most two goals in parallel. Set `max_goals_per_run` to 1 to
run them one at a time.

`active-interval@1` accepts `interval_seconds` (default 900),
`idle_timeout_seconds` (default 300), and `run_on_resume` (default true).
Intervals/timeouts must be 60–86400 seconds. Foreground/input leases from the
apps gate admission; no valid lease means no new maintenance. Missed intervals
are not replayed. Returning checks once when due, not on every focus change.
`reset-defaults` restores each attached trigger's parameters and compatible
template model defaults, preserves watched scope/identity/history, and pauses.
Review before deliberately enabling again; never retry a revision conflict.


## Scheduled tasks

A `scheduled-prompt` Janitor ("Scheduled task") runs owner-written instructions
quietly in its own workspace on `schedule@1`. Use it to turn an ordinary agent's
recurring cron into a Janitor without losing its job. Follow these steps in
order; the agent must be restored (not archived), idle and with an empty queue.

1. Disable its old schedule first, so no turn starts mid-conversion.
2. Convert it paused, with the same prompt as `instructions` and the same cron
   (legacy schedules are UTC):

```bash
pod-admin janitor create --agent SESSION --template scheduled-prompt --config @task.json --dry-run
# task.json: {"options": {"instructions": "..."},
#             "attachments": [{"trigger_id": "schedule", "trigger_version": 1,
#                              "config": {"cron": "*/15 * * * *", "timezone": "UTC"}}]}
```

3. Enable the Janitor, check that `inspect` shows the cadence's `next_run_at`,
   then delete the old schedule.

Each run closes with `pod-admin janitor outcome`, as described below. Idle scheduled runs can back off up to a day.

### New notes and recordings

With `janitor_capture_ready` (Host contract 321), a `scheduled-prompt` Janitor can
use `capture-ready@1`. A new Lockdown note, a new attachment on one, or a saved
recording (direct upload or finalized session) starts a quiet period of three
seconds. Set `coalesce_seconds` from 0 to 300 in the trigger config to change it.
On Hosts before 381 the library stores audio only. Check the saved review first on newer Hosts.
Each run reads the source libraries and tracks processed items itself. No capture
content is sent in the trigger. New captures during a run coalesce into a follow-up.

To switch an idle task from cron, inspect it first. With authorization to replace
all its schedule attachments, use its current revision and then the revision
returned by the save. Ordinary `attach` keeps the schedules.

```bash
pod-admin janitor attach SESSION --trigger capture-ready@1 --replace-schedule --expected-revision REVISION
pod-admin janitor enable SESSION --expected-revision SAVED_REVISION
pod-admin janitor inspect SESSION
```

Check that only the intended attachments remain. An event-only task has no
periodic cadence and no next run until a capture arrives. It does not replay
captures from before enabling. On older Hosts keep the existing schedule.

## Built-in demand workers

Configure the built-in Message Delegator. Pause it to disable routing.
`routing-requested@1` invokes that built-in on demand.

For new jobs use templates marked `creatable: true`. The Rust Host keeps Task labels
for reading older configurations but cannot run it. For recurring work choose
`scheduled-prompt` and supply the instructions and schedule as above.

The Hotseat switcher (`account-hotseat`) is an optional catalog template, not an
installed built-in: create it only where the Host offers the template. With
`hotseat_switching` (contract 375), a private Hotseat may be installed with Pod.
Only the owner enables switching in Accounts. A failed provider reading is retried
on the next scheduled check. Enabled, it reads
every saved Claude and Codex account through the local `hotseat` CLI and moves
the machine-wide default account when the one in use drops under its floor
(`claude_min_remaining` on the 5-hour window, `codex_min_remaining` on the
weekly window; the ladder then drops to 10% and 0%). Set `mode` to `notify` to
see what it would do without switching. Details in `docs/janitor-autonomy.md`.

For the developer adapter contract, read the Host's
`docs/janitor-demand-workers.md`. Do not ask task agents for bookkeeping or
additional context reports. Scope comes from the authenticated request's
resolved source agent, never a caller-supplied target ID.

## During an admitted maintenance run

Use the run ID supplied by the Host. Read bounded evidence once, then submit one
guarded review for every candidate. These are Host effects with atomic receipts;
an accepted model turn is not evidence that any label changed.

```bash
pod-admin janitor run-context RUN_ID
pod-admin janitor review RUN_ID --session TARGET --state-id OBSERVED_STATE_ID \
  --outcome changed --label 'Car mode UX' --reason 'The current task concerns the voice interface.'
pod-admin janitor review RUN_ID --session TARGET --state-id OBSERVED_STATE_ID \
  --outcome same_task --reason 'The existing label still describes the task.'
```

For insufficient evidence use `insufficient_context`; for a failed review use
`error` with a concise reason. Changed labels have 2–3 words and at most 20
characters. Preserve user-owned text. Never infer completion, accept approvals,
change runtime busy state, or announce a deployment from a label review. Do not
ask workers to write additional reports. A paused/stale run cannot apply effects;
do not bypass it with a direct status command, database write or invented run ID.

Close every admitted run with its activity: `worked` (you changed something),
`idle` (nothing needed changing) or `failed` (you could not finish), plus one line.
Idle runs let the Janitor back off (its interval doubles up to its
`max_interval_seconds`, default a day); a run that worked returns it to the
configured interval. A run that does not report counts as worked.

```bash
pod-admin janitor outcome RUN_ID --status idle --summary 'All three labels still fit.'
```

`pod-admin janitor list` and `inspect` show each Janitor's `cadence`: base,
current and longest interval, idle streak, last activity and next run.

The companion `scripts/janitor_run.py` accepts `context RUN_ID`,
`review RUN_ID` with the same review flags, or `outcome RUN_ID` with the outcome
flags, and delegates to the installed CLI.

## Pilot migration and recovery

Read [references/pilot-migration.md](references/pilot-migration.md). The helper
defaults to read-only preview. Migration is a separately authorized operation;
it never automatically enables the replacement or restarts a failed cutover.

For developer lifecycle integration, admission/backoff and timezone tests, read
the Host's `docs/janitor-runner.md`. Reuse that implementation and its focused
tests rather than starting a second listener or custom scheduler.

## Janitors owned by a module

Host contract 257 with `first_class_modules` includes these janitors in the owner's module catalogue. An Intentions janitor evaluates committed chat activity outside the agent's prompt. Its Rust idle check judges nothing and uses no tokens: when an open intention's owner, helpers and workers have gone quiet it wakes the hygiene janitor, once for each time the work stops. The hygiene janitor is told how long it has been quiet and decides whether the intention is `possibly_dropped`. With hygiene off or set to manual, nothing marks quiet intentions. Module settings report the trigger, execution mode, and run receipts. The owner can edit or reset them through the module API described in `pod-server-admin`. The host-wide janitor commands above continue to inspect janitor agents.

With Intentions enabled and `intentions_transparency` (Host contract 271),
Desktop opens on Open. Undelivered Quick-Chat messages appear under Needs
check with `source_kind=quick_chat_unrouted`. Sending the same message to an
agent within 24 hours links it automatically. GET /intentions can include
`live_summary`, up to six `active_workers` and six `active_jobs` per open
item. These describe current activity across the owner and helpers. They
are not proof of completion for a particular task. From contract 273,
questions omit this owner-wide activity.

Desktop lets the user select a session for unassigned work and Resume or
Re-ask. These actions send a real follow-up in chat. POST /intentions/{id}/action
takes `action` (resume, reask, done or dismiss), optional `target_session`
and optional `note`. Done overrides the evidence check. With `agent_all_settings`
(Host contract 342) you can take these actions from your own turn when the user
asks: the item's history names you, and a follow-up is sent as your message.
For your own work use the evidence workflow (`pod-admin intention complete`).
On earlier Hosts only the user can take them.

## Owner-installed functions (Host contract 382)

On a Host advertising `function_plugins`, owners can review local janitor packages
with `pod-admin plugin preview PATH`, inspect all files with `source DIGEST`, and
install the exact reviewed digest and revision. On a Host with `plugin_janitor_controls`,
do this when your user asks, using your own ordinary turn. Use `pod-admin plugin`
to list, preview, install, enable, disable, change settings, update, roll back or remove.
Use `pod-admin janitor runs SESSION` to see what ran. Older Hosts require owner
credentials. Never read private notes to prepare a package.
The Host exposes /functions and /plugins. Native app support is separate.
Follow-up asks to search and read the web. Explain that queries and page addresses
leave Pod. Only the installed manifest can grant web access. A janitor uses its own
conversation for ordinary Decision cards. Never create a separate contact for them.
Installation is off until enabled. The owner's `pod-admin plugin --help` shows
settings, instruction restore, scheduled messages, version and removal commands.
