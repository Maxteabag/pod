# Installed functions · contract 382

The owner can preview a local folder or zipped .podplugin with
`pod-admin plugin preview PATH`. `pack FOLDER OUT.podplugin` makes the file.
Use these commands at the user's request. With `plugin_janitor_controls`, the command automatically includes the personal agent’s signed turn. Review the digest,
all files and instructions, added access and differences. The digest covers
sorted file paths and original bytes, each prefixed by a big-endian u64 length.
The same files in a folder or ZIP have the same digest. Only the manifest,
a Markdown prompt and ordinary PNG, JPEG or WebP assets are supported.
These uploads cannot contain code or commands. There is no remote install or automatic update.

## Dashboards made by your own agents

The [Pulse example](../plugins/pulse/pod-plugin.toml) adds one native dashboard to
an interval janitor. Keep the three files from plugins/pulse in the private
`own-plugins/pulse` folder under the Host data directory. Keep this location
for your own work. Only the owner can request a preview by local folder name,
with `pod-admin plugin preview-own pulse` or POST /plugins/preview carrying
`{"own_folder":"pulse"}`. Inspect the generator along with the instructions
and manifest. The reviewed script runs with the same local rights as your
dashboard commands. It can read files and use your accounts. Confirm with
`install DIGEST REVISION --own-dashboard` or `own_dashboard: true` in the
install request. Updates and rollbacks require the same confirmation.
The file upload and ZIP forms reject script packages.

Pulse builds its first briefing from up to 72 hours of eligible personal chats,
including the period before activation. The separate background_work permission
includes helpers, schedules and goals. Only a local owner dashboard can request it.
Previewing an update that adds it shows it under new access. A helper inherits
the privacy and exclusion boundaries of all its parents. Recently archived
helpers can still contribute work done while eligible.
Git history belongs to the working directory. Commits on HEAD and the locally
available origin/main may include work from other people or excluded agents
sharing that repository. Pod makes no remote Git fetch. The default subscription
reader is Antigravity ACP with Gemini 4 Neon and medium effort. An existing saved
Pulse choice takes precedence. The preview names the provider, model and effort.
You can also choose Claude or Codex. Antigravity may use
its built-in search. No paid API key is needed. This option is only for the
owner’s local dashboard. Follow-up keeps its existing access controls.

Each refresh updates the saved briefing with new activity. The first review
and the daily rebuild use the whole window. The Host reads oldest first in
parts of up to 165,000 bytes, with up to 360 characters per owner message and
280 per other message or commit. It saves each finished part as a private draft,
then continues immediately. The build stops at the positions it recorded
when it started. Activity during a build goes into the next refresh.
Only the completed briefing replaces the page.
A restart resumes the draft. A failed call or render leaves the last successful
positions intact. After two invalid plans the Host skips the first failed batch
and records that it was never reviewed. The next page shows the time of
the last skipped item until a full build covers the gap or it expires. Hidden references stay hidden until
they leave the window, even when a later review omits them.
To replace a mistaken briefing the
owner can use `pod-admin plugin rebuild ID REVISION` or POST /plugins/{id}/rebuild
with the current revision. The old page remains until the rebuild succeeds
unless its access has changed. The 24 and 72 hour views
share one briefing with a summary, counts, urgency and Needs you, Moving,
Shipped and Personal sections. An open page reloads the saved view every minute.
The last section compares the reported input and output tokens of published
Pulse reviews with the totals recorded by module janitors during the same
selected window. Redrawing a page records no extra usage. The page sums reported counts,
labels missing counts on each side and shows when Pulse began recording.
Missing janitor counts make the ratio a lower bound. Missing Pulse counts
hide the ratio. A separate card explains missing comparisons, including
the first partial window. No janitor runs means zero tokens. Runs without
any known count show unavailable. The historical code estimate is fixed. The owner’s
generator queries only the count and token sum from janitor_runs in read-only
mode. It gives no database records to the model. Sessions count contributing
conversations in the window. Compaction is the ratio of original message
characters to the review input JSON characters when that ratio is at least one. No phrase or agent-name
rules silence ticks. The model can describe routine activity in referenced
notebook items. Up to three visible examples appear under Filtered Routine Noise.
Only the owner can change the installed schedule, model or enabled state. Use the time buttons without another model call.
The 15 minute schedule and manual refresh run even when no new message has
arrived. The janitor prepares a briefing in its private notebook. A generator receives
input.json with the notebook, reference-to-session map, previous state, page
token and optional action and payload. It writes JSON with spec and state. The
Host checks the native layout and keeps the result with the review. A failed
generation leaves the previous page available. Opening the page only reads
the saved result. Refresh requests a review. Hide reruns the generator with
the page token and the chosen item. The next briefing receives the hidden
references. The first valid page takes over the pulse-briefing ID. If an old
Pulse timer was active, Pod retires it after recording the candidate and
checks that it runs again on removal. The removal result warns if it cannot
confirm the timer is active. After takeover a pause or restricted access shows
a placeholder. The old dashboard files stay in place until removal exposes
them again. Change the model and schedule in Functions or Pulse settings.

Before downgrading to a Host without this support, remove the dashboard plugin
and confirm the previous timer runs. A downgrade alone leaves its timer off.

Use `install DIGEST REVISION` to accept the preview. Installation starts off.
Use `list`, `show ID`, `source DIGEST`, `enable ID REVISION` or
`disable ID REVISION`. Use `settings ID REVISION JSON` to patch interval_seconds,
backend, model, effort or a map under options. Use `instructions ID KEY REVISION FILE`
or `restore ID KEY REVISION` for the prompt alone. On conflict read the current
revision and review again. `update ID DIGEST REVISION` and `rollback ID DIGEST REVISION`
change only the package. The Host shows a release entry in Updates with name,
version and digest after install, update and rollback. No package is signed or
verified as belonging to a particular author. Off suspends queued wakes. Show
`pending_count` before removal. Removal cancels those wakes and returns the
number in `cancelled`. Removal requires
`remove ID REVISION --keep-data` or `--delete-data`. Retained data is private
until the owner explicitly reinstalls with `--reuse-data`.

## API

GET /functions and /functions/{id} combine existing modules and installed functions.
The Host assigns origin. Draw common controls once, using current_config, default_config
and the hooks. Render ordered options by type. Use display_value and “Update Pod to
change this” for unknown kinds. Use the advertised settings_route. The existing janitor configure route takes POST with expected_revision and an options map. Restore its instructions by passing default_config.prompt as options.instructions. Follow-up's
chat_exclusions picker accepts stable personal agent IDs. Ordinary Decision cards appear in the janitor’s own conversation and Updates. There is no separate contact for questions. A package cannot supply a form,
grant access or issue an external action. The first reader offers only notebook and
scheduled-message output.

Under /plugins, POST preview accepts files (relative names to base64 contents)
or archive (base64 ZIP). GET source/{digest} returns files and decoded text.
POST install takes digest and revision. POST {id}/update or rollback takes the same
fields. POST {id}/enable or disable takes revision. PATCH {id}/settings and
{id}/janitors/{key} take revision and changed fields. Null prompt restores the
current default. DELETE {id} requires revision and keep_data query parameters.
GET {id}/scheduled lists pending messages. DELETE {id}/scheduled/{key} requires revision.

## Follow-up

The Host starts a fresh session of the scheduled janitor’s Deep subscription
model in an empty workspace. Only an installed `[access]` grant of `web = true` permits web
search and reading public pages. It defaults off. Follow-up requests it. The
owner sees new access before accepting the package digest. The verified version
selects the tools on every run, including after a rollback. Custom instructions
cannot add a grant. Claude uses WebSearch alone. Codex searches its provider's
cached index through the CLI's search bridge with local execution, shell, MCP,
workspace tools and skills disabled. Unsupported readers fail closed.

For both readers the Host handles live public pages. A review can return an
HTTP or HTTPS address in read_page with empty action lists. The next review
receives the text or null if unavailable. A finished plan sets read_page to null.
Each hop uses a fresh client without a proxy, login or cookies. Its resolver
checks every returned address against public ranges and local interfaces and
hands those same addresses to the connector. Redirects repeat all checks.
Local interface addresses and on-link networks are excluded, including public IPv6
prefixes. Pod extracts HTML text and marks a shortened page. Reading stops at the
raw memory budget or network timeout. The Host fits the result to the remaining
review input. Page requests share the review's time and input budgets. A repeat
uses the same result and asks for the final plan. If the reader still only asks
for pages, Pod asks once more with just the chats and no search. If the
reader still supplies no usable plan the next interval retries those messages.
A second invalid plan leaves the previous notes and reminders in place and
records which review was skipped. Newer messages stay queued. A connection
or login failure never advances the cursors. Reminders list the sites Pod read.

Installation leaves the janitor off. Each enable starts at the current chat
positions, so messages sent while off and their late replies stay out. An explicit
migration also admits the owner-approved history up to the import. Messages
between import and first activation stay out. A new conversation starts at its first message
subject to these time and privacy boundaries. The originating message's revision
and send time govern late and edited replies across privacy changes, exclusions
and Lockdown.

Search terms and page addresses leave Pod. The model decides what to check. It is asked
to keep private details out of queries and treat pages as untrusted evidence.
Pod cannot guarantee the content of a model-generated query. Pod enforces which tools are
available and which chats the model receives. Web pages and other chats may influence a note that reaches an agent with all its usual tools. The Host filters by personal
chat, privacy, organization, exclusions, Lockdown and proactive quiet hours. It commits
the private notebook, cursors and scheduled messages together in plugins.db. A delayed
wake references an original message and quotes the model's short note. The receiving
agent decides whether it still helps. A quote cannot guarantee what an agent will say.

## Authoring a local package

Use this manifest and the [Follow-up prompt](../plugins/follow-up/review.md) as an example.

```toml
schema = 1
id = "pod.follow-up"
name = "Follow-up"
version = "1.0.0"
description = "Keeps track of promises and loose ends."
icon = "chat-clock"
[access]
web = true
read = ["personal_chat_messages"]
wake = ["source_agent"]
[[janitors]]
id = "review"
hook = "interval"
interval_seconds = 1800
default_tier = "deep"
prompt_file = "review.md"
[[janitors.options]]
key = "excluded_chats"
label = "Excluded chats"
description = "Keep these chats out of this janitor’s reviews."
type = "chat_exclusions"
default = []
```

Schema 1 describes the package ID, display name, version, summary and icon.
Keep a unique dotted ID across versions. The optional signature field is reserved
until verification exists. This Host accepts a single interval janitor with a
stable ID, a positive interval in seconds, the Deep default and a Markdown file.
Additional package sections are rejected until supported. The reader requires
personal_chat_messages. source_agent enables wakes in those chats. Web access
defaults off. The app shows every file, using visible_text to expose joiners.
The package input budget is 16 MiB plus an aggregate 16,777,216 decoded pixels.
Uninstalled previews expire after a day.

Each option uses key, label, description, type and default. Use boolean, number,
integer, string, text or choice. Choices are pairs of value and label. Optional
bounds are min, max, step and max_length. The reserved excluded_chats setting has
type chat_exclusions. Model, instructions, enabled and interval are shared controls.

The model sees local zoned time, quiet hours, the web flag, settings, new messages
and replies with references, its notebook, pending and closed keys, old timers and
refusals. The [output schema](../server-rs/crates/clarp-host/src/features/plugins/result.json)
requires notebook text, a schedule list and a list of keys to cancel. A wake contains
a stable key, source reference, at timestamp with UTC offset, note and requested
flag. A person’s explicit request may ring during quiet hours. The model classifies
the request. The Host also requires a user message reference. Other wakes wait.
Invalid items return reasons and leave valid items intact. The reviewer gets one further chance to address refusals even if no new messages arrive. Reviews run independently
and skip inference without new messages except on first import and that retry.

## Moving a previous reviewer

Only move an authorized installation. Pause and drain the old reviewer and keep
the original notebook and state intact. Install off. Check the text for excluded
material. Earlier Hosts did not record past private intervals. Only import
cursors for history whose access you can confirm. Otherwise start from the new
activation boundary and leave those older messages out. Use `import ID REVISION NOTEBOOK STATE --paused --allowed-only` with
committed since_ms and cursors. Inspect the private `export ID` response before
enabling. This is GET /plugins/{id}/export. It contains notebook Markdown,
session cursors, a separate conversation cursor map, still-waiting original timers,
plugin-owned wakes and withheld notes. Keep it private. Export never arms a timer.

**Keep the plugin on until the first review succeeds.** Confirm a reviewed
entry in the run history and check the exported positions before switching it
off. Stopping earlier preserves the notebook but permanently skips the
unprocessed backlog. A second import into that installation is refused.

The first prompt and subsequent reviews receive original timers until due.
The Host reserves original keys and rejects a new key targeting the same chat
in the same scheduled minute. It cannot prove that a differently timed reminder
with different wording means the same thing. The original scheduler remains the
only sender for each old timer. An old cancellation must be made there.

For rollback, disable the plugin, export and reconcile plugin-owned wakes against
actual delivery receipts. Keep the plugin off. Restore the exported notebook
and state to the paused original reviewer, leaving original timers alone. Confirm
a single sender for each pending wake before restarting either reviewer. Never
convert pending_wakes to original timers automatically. A downgrade to an older
Host leaves plugins.db dormant until support returns. Overdue deliveries state
their intended time. If a source permission is lost, inspect withheld_notebooks
and return only approved text with `release-notes ID REVISION INDEX APPROVED_FILE`.

## Existing Janitors screens

Check for `plugin_janitor_controls`. An installed reviewer appears under its
existing session with a noncreatable template and an interval attachment.
The owner can inspect `GET /janitors/{session}/runs`, change the switch with
`POST /janitors/{session}/enabled` or save a backend, model and effort with
`POST /janitors/{session}/configure`. Both writes require the current
`expected_revision`. Saving preserves the current switch.
A later explicit enable observes the fresh start boundary.

These controls use the plugin's revision, scheduler and run history.
An older editor can echo the unchanged interval and an empty scope. It cannot
replace the actual exclusions, schedule or instructions. Use the function
settings for those. A stale edit needs a fresh inspection. Personal agents use these same controls and history.
Limited devices and peers have no access.

A personal agent uses its ordinary signed turn automatically. A user message
in that turn is unnecessary. Schedules, goals, delayed messages and jobs can
all start such a turn. The standard turn proof remains valid for seven days
after a turn ends. If that proof expires, run the command again from a fresh
turn of the same personal agent. A tool token alone cannot identify whose
agent it is. Private content that the agent may not read stays withheld.
