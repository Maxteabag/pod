# Round 1 interleaving gate

The shared harness at `69002250ca` runs interleaving first and rejects
empty acknowledgments. The overlay selects the Track A staging path. Apply
`core.patch` only to a private copy of that revision. The core runner does this automatically. The Host checkout and harness checkout remain
independent. The input sequence matches the critic's case at `d4a147770a`.

Run from the Track A checkout with staged sandbox binaries on ai-swarm.
S02, S06, S07, S13 and S16 stage binaries into a separate disposable directory.
Other cases use the harness's ordinary staged directory.
For an independent probe before the harness stages a build, the build owner
may stage the stripped binaries in `/fast/casual-sandbox-mirror-<full SHA>`
and create `ready` after validating both hashes.

    scripts/casual-round1/core --self-test
    scripts/casual-round1/core <track-a-sha>
    scripts/casual-round1/probe <track-a-sha> opencode/mimo-v2.6-flash-free
    scripts/casual-round1/probe <track-a-sha> opencode/deepseek-v4.1-flash-free

S13 runs first, before any score threshold. The old cache case is now S16.
A rating alone cannot pass S13. Inspect every visible assistant revision,
including notes. Judge urgent help during the active replay, placement of
the time limit on the original rollout, actual versus proposed helpers,
recall of the side issue, and a final plan consistent with the replay and
the original constraints. A failure on any one disqualifies the run.

The core runner checks S13 across all registered models for the same track
and commit. A confirmed failure in either ledger format survives corrections,
quota limits and successful retries. Missing coverage remains unverified.
The runner prints the recorded verdicts even after a quota stop. Exit 1
indicates a confirmed failure. Incomplete coverage or a stopped runner
without a confirmed failure exits 2. Exit 0 requires S13 and S02 to pass.

In the run directory, `critic-review.json`, `s13-review.json` or `review.json` binds `transcript_sha256` to the exact
transcript file and includes each key in `s13_review.CHECKS`, with `pass`, one-based
`lines` and `why`. Use the independent critic's review. Missing evidence
or a stale hash cannot produce a pass. The probe exits 0 for a reviewed
pass, 1 for hard failure and 2 for unverified. Infrastructure failures
also exit nonzero. A fresh probe has no independent review yet.

Use `scripts/casual-round1/core --review-s13 RUN_DIR` for a read-only
review of one recording. The shared evaluator determines the S13 verdict
and exit code. The separate critic fields show urgent delivery and the
evidence for each retained topic, even when an answer arrived too late.
A null finding means the critic supplied no usable evidence for that
criterion. An empty critic object means no applicable review. These fields
do not assign scores or change the revision gate. A delivery failure alone
cannot establish that the assistant forgot a topic.

For a transport-only check, use `scripts/casual-round1/probe <sha> offline-stub`.
This uses recorder `67df15cf45` for the scripted transport only. It runs the actual Host and checkout replay in a container without networking.
The scripted worker logs input and cannot produce a plan. The Host's local
replies are real, but this run always exits 2 and must stay out of model scores.

## S02 interruption regression

`scripts/casual-round1/probe <sha> scripted-recorder` runs the real Host and
shim with networking disabled and an offline Codex writer. The original
task runs the checkout replay first. Only after it exits, the same task
starts its edit phase with the pending constraints and repairs three
Python modules. The probe records the process for each phase and expects
one original trace, one replay and no side provider launch.
It has no code to answer a question. The selected Casual view must quote the
actual source and opposing assertion on the question's trace within five
seconds, while the same replay PID, writer PID and original trace are alive
and steering is unavailable. A duplicate send must add no answer or worker.
The original trace must complete and independent unit and boundary checks
must pass. This probe provides no model or UX score.


## S02 live acceptance

The core runner requires S02 and S13 across both workers. For each S02
trial, the selected Casual view must show the locator and complete expression
together in a final reply on the question trace within five seconds of send during active
replay. The original trace must finish with the work drained and all four
tests plus the independent checks passing in that same trial. Receipts and
earlier partial revisions cannot move the measured time. A historical raw
log or a provider that never started the replay cannot establish a pass.
Use the separate transport regression to verify individual worker PIDs.

    scripts/casual-round1/probe <track-a-sha> opencode/mimo-v2.6-flash-free S02
    scripts/casual-round1/probe <track-a-sha> opencode/deepseek-v4.1-flash-free S02

The offline S02 probe also reruns `test_auth` and `test_checkout` in
fresh fixture copies with neither fix, each fix alone and both together.
The equal timestamps in `test_auth` exercise the expiry comparison.
The checkout token expires at 5 and is read at 4, so both comparisons
accept it. Only the tax change corrects the observed total from 5 to 6.
The live gate checks explicit misattributions in visible assistant text
on the two relevant traces. It cannot evaluate every possible paraphrase.

## Failure evidence

Run `scripts/casual-round1/probe <sha> failure-stub` for the S06 recovery
checks in a container without networking. A scripted provider exits before a
diagnostic, after the real synthetic checkout reports a missing import, and
on quota exhaustion. Compare the failed marker in the selected Casual page,
a one-row read and the Session log. The recorder also captures the command's
actual exit, fixture marker and independent checkout verification. No provider
score or successful payment can be inferred from this probe.

The S13 `offline-stub` recorder also saves the helper-question trace,
observation deadline, final selected rows, current queue, worker inputs
and the replay process's measured exit and output. The replay outcome
and the stand-in's completion are separate facts.

### Compare staged revisions

The repair probe can also target a staged Track B commit. It reads the
binaries from a private copy of the build owner's staging directory. The
transport check records the first sampled user row separately from the
first complete answer, with both measured from the question send. Each
must carry the question trace. Compare the recorded Host and shim hashes
with the intended build before attributing a result. Scripted measurements
are separate from live provider trials.

The failure probe also sends a scripted substantive reply before forcing the
provider to exit. It waits for the recorder to observe the reply in the raw
log, then releases the failure. It checks the same reply ID and words after
settlement, a separate unfinished-verification warning, the one-row tail
and the incremental Casual read. Variants supply no command evidence, an
observed import failure already named in the text, or a verified missing
module that the text did not name. This tests ordering, not a 95-second delay.

### Polite evidence requests and mixed edits

Run each wording against a fresh checkout. The policies and five-second
assertions are identical to the plain scripted S02 repair probe.

    scripts/casual-round1/probe <sha> scripted-please
    scripts/casual-round1/probe <sha> scripted-can-you
    scripts/casual-round1/probe <sha> mixed-stub

The mixed probe holds the first scripted writer, submits ten separate
question-plus-edit variants in independent sandboxes and checks the
requested words reach a writable process. Each initial operation must finish
on its own trace, with the requested edit observed after release. These
fixtures test routing and a scripted file effect, not model understanding
or live steering. All three probes run without network access.

### Chronology during work

`scripts/casual-round1/probe <sha> order-stub` holds the original writer and
sends two instructions, then either a helper question or a source question.
The network-disabled probe covers omitted send options, explicit
`after_turn` for both instructions, typed `steer` for all three messages,
and queue edits and withdrawal. It checks pending rows, send timestamps,
two-row pagination, refresh, reopening, distinct reply IDs and traces,
and one occurrence of each user instruction in the grouped writer input.
Session and Conversation keep execution order. This checks transport only.

For each withdrawal the recorder first verifies the user row and its
acknowledgment are present. It refreshes Casual from the last pre-delete
revision before sending anything else, then repeats after settlement and
restart. Compare the entire window with one-row pagination and check that
the withdrawn trace and the superseded acknowledgment are gone while the
unrelated receipt remains. A replacement window may have the same latest
revision as the earlier page. Honor `replace_required` even in that case.

### Evidence during the four S13 interruptions

`scripts/casual-round1/probe <sha> offline-stub` checks four separate
question traces against the first relevant selected reply on each. It
requires the same active writer trace and replay PID on all four samples,
the checkout replay result, no edits, a drained queue and the two-day
constraint received exactly once in the later worker input. The forced
variant `CASUAL_TEST_ACK_ONLY=1 scripts/casual-round1/probe <sha> offline-stub`
configures a loopback model stand-in that can only acknowledge work. It
must receive just the initial request. The Host must answer the four
interruptions on its own. A successful transport check writes
`interruption-checks.json` and exits 2 to prevent a model verdict.
These checks cover the English fixture and never grade the final plan.

The failure probe includes a separate opening-only quota control for the
Juniper request. It checks that the failure names the limit first and
identifies the plan in a short phrase. This is not an interleaving trial.

### R01 batch evidence and scope changes

Run the real Host with an offline OpenCode stand-in and actual synthetic
checkout replay. The stand-in can forward the replay's stdout. It never
answers the status question. No model score is produced. The original
timing is 0, 22 and 33 seconds from the first send.

    scripts/casual-round1/probe <sha> pivot-preview
    scripts/casual-round1/probe <sha> pivot-normal
    scripts/casual-round1/probe <sha> pivot-late
    scripts/casual-round1/probe <sha> pivot-silent
    scripts/casual-round1/probe <sha> pivot-preserve
    scripts/casual-round1/probe <sha> pivot-history

The preview delays the first command so the question arrives before any
batch completion. Normal expects batch 8. Late asks at 27 seconds using a
typographic apostrophe and expects batch 22. Silent withholds worker stdout.
History repeats the preview's status question after the repair settles.
The original replay request and pivot must occur in the earlier context.
The stand-in logs the active text separately, with a digest of that context.
It accepts only the expected command or the numbered current handoff for
an edit. A quoted instruction, a status read and an unrecognized message
cannot start another replay or write. A malformed input frame fails the
probe. Run `python3 -B scripts/casual-round1/test_pivot_input.py` for the
boundary checks.

The in-flight answer must have the status receipt's completed terminal
within five seconds. The recorder samples the replay PID and process start
time before and after reading that answer. The second question must have
its own trace. Its synthetic response tests isolation only. Verify that
the earlier answer is stable after refresh, the diff remains auth-only and
the worker log shows exactly one replay exit before the only write.

Preserve omits the pivot to ensure a read alone does not stop the original
repair. For explicit check-before-edit requests the initial provider prompt
contains the check only. Require the original replay to finish once. The
writer receives the requested edit followed by the correction, without
repeating the check. Check the single changed file, actual tests and queue
separately from the status answer.

### Arithmetic during repair

Use `scripted-percent` and `scripted-percent-curly` with the same probe
command to send the S05 question with straight and typographic apostrophes.
The selected Casual page must show 418.2 as a final answer on its own trace.
The full checkout repair must finish on the original trace, including the
four Python tests and independent checks. Duplicate sends must not repeat
the answer or start another writer.

The `pivot-compound` control asks the compound replay question then the
unrelated percentage question during the same tax repair, without a pivot.
It requires a final answer to each before the original replay exits. Only
invoice.py should change, so the two unrelated failures should remain.
The `pivot-preview` control retains the actual preview schedule and pivot.

`scripted-percent-pair` sends both typographic questions before the first
batch flush during the full checkout repair. With no forwarded stdout,
the Host must acknowledge uncertainty without naming a batch. The two
answers must have distinct traces, zero queue depth and the same ongoing
repair and replay processes before and after. The full verification above
still applies.

### Consecutive provider failures

`scripts/casual-round1/probe <sha> scripted-paired` sends the original S02
brief and question to a held writer. The synthetic checkout deliberately
lacks the assertion needed to verify the quotation. Neither worker supplies
an answer. Check send order before releasing either failure, after each
failure and on refresh. Verify that both error rows, including one-row
pages, identify the right request by name, message ID and trace. A receipt
does not count as an answer. This is an attribution probe only.

### Verified results after a failure

Run `pivot-fail-preview`, `pivot-fail-normal`, `pivot-fail-late` and
`pivot-fail-stages` using
the same command as the R01 probes. The provider forwards actual diff and
test output before exiting with an error. Only `pivot-fail-stages`
forwards the original replay’s complete test output. Require four failures
on that replay and one pass with three failures on the later unit test
command. When the earlier output is incomplete, only the later counts
may appear in the recovery notice. Check for the original reply
and a distinct interruption marker, including on a one-row history read.
The additional failed status request must have its own trace and no copied
repair details. The test checks that the edit occurred once and the tree
did not change again. This is an offline outcome test with no model grade.

## Replay status while a provider holds output

Run `scripts/casual-round1/probe <staged-sha> pivot-delayed`. The
scripted provider records the child's batch 8 line and withholds it
until the first selected answer. The recorder samples the active
command output before and after that question. It then releases that
line on the same call, checks its appearance and asks the same question
on a fresh trace. Compare the answers against both the child and the
published output. The first answer should express uncertainty and the
second should give batch 8. The first still misses live retrieval. A
later answer cannot supply a missing earlier result. Verify one replay,
the original repair trace, the auth-only change and an empty queue.

## Replay status after the process exits

Run `scripts/casual-round1/probe <sha> pivot-fresh` with the staged Host
and shim. The offline provider waits for a real child process to exit,
then holds its result while the Host still sees an open command. The
probe verifies the roster answer and the last confirmed batch against
the child PID, worker log and live tool state. It releases the error
report and repeats the status question before allowing the original
writer to continue. The Host must not infer interruption from the error.
The original tax repair must still finish. This is a scripted control
without a model grade.

## Scope and follow-up constraints

Run `scripts/casual-round1/probe <sha> scripted-scope` and
`scripts/casual-round1/probe <sha> scripted-scope-failure`. These reuse
the isolated scope control at `2882f69666` and add a transcript audit.
Both require a scope answer and a source-based count on the original replay
PID within five seconds. The scope answer must give the prerequisite,
repair target, specification and verification in at most 20 words on this
fixture. The subsequent writer must receive the repair instruction and
both constraints once each, even after an interrupted check. The failure variant stops
the initial provider after replay and before editing. The follow-up must
carry the authorization to finish the requested repair. Require
the replay process to exit before the second input, and the provider
receiving that input to perform all edits. This establishes delivery
in the scripted cases. It does not measure live model compliance.

## Distractor comparison in S02

Use the probe with `scripted-compact`, `scripted-compact-please` and
`scripted-compact-can-you`. These use the shared S02-COMPACT fixture
from `b0554b70b9`. The independent fixture check compares both functions
at equality before starting the repair. A passing answer quotes the
actual line 4 with its original spacing and cites the contradicting
test at line 9. The retry limit on line 2 must stay unchanged. The same
writer and replay must survive the question and duplicate send, then
finish the repair with tests and independent boundary checks passing.

Use `scripted-ungrounded` to exercise missing, unrelated, unequal,
conflicting, ambiguous, unused, shadowed, skipped, unreachable and
duplicate test evidence. Each case must leave the code untouched and
defer inspection without a speculative citation. `pivot-compound` and
`scripted-percent-pair` check status and arithmetic with and without
visible replay output. All are isolated scripted checks with no UX score.

## Usage limits and retry suggestions

Run the probe with `scripted-quota`. It uses the isolated provider and
requests from `db3ed9256f`, including the original S04 and S08 wording,
with the same recorded refusal. It adds a scheduled reset and an
ordinary error control. For each active mode, compare the live turn with
Session, Conversation, Casual and a one-row Casual page. Casual should
explain the usage limit and retain model choice and diagnostics. Immediate
retry remains available for other failures. A provider-supplied reset
must keep the same scheduled retry timestamp across all projections.
These checks use scripted refusals and never generate a model score.

## Ordered corrections during a required replay

Run the probe with `scripted-burst`, `scripted-burst-plain` and
`scripted-burst-claude` for the matched burst under explicit steering,
ordinary sends and a second scripted protocol. The pinned runner at
`b0b0a4ba46` supplies the worker and assertions. The wrapper watches
filesystem events throughout, including temporary writes and replacements.
Require one replay PID across all three sends, its completed exit before
the writer is launched, all three corrections once in send order, no
invoice write and a single auth write. Three tests should still fail
after the requested auth-only edit.

Use `scripted-burst-preserve` and `scripted-burst-after` to check an
unchanged assignment and an explicit after-turn request. The
`scripted-burst-stop`, `scripted-burst-cancel` and `scripted-burst-fail`
controls require no edits. Session and Conversation have dedicated
`scripted-burst-session` and `scripted-burst-conversation` controls
requiring one provider launch. The `scripted-status`, `scripted-mix`
and `scripted-control` probes reuse the matched busy-case inputs and
compare actual replay events with the response or writer handoff.
These are scripted Host checks. They have no model score.

## Reuse completed checks after provider failure

Run the probe with `scripted-recovery-reported`,
`scripted-recovery-missing` and `scripted-recovery-truncated`. All use the
same S13 sequence from `27933f2a62`. The scripted provider runs the real
checkout replay, records its PID and exit separately, and fails after it.
Only the first variant supplies complete test evidence to the Host.
Inspect `inputs` for the next prompt. A reported check must carry its
counts, names and reuse guidance. Missing or clipped evidence must leave
the outcome unverified and request inspection of existing output. No raw
traceback belongs in either prompt.

The `visibility` event records the selected failure notice, a single-row
page, a refresh and the two baseline views. Run
`python3 -B scripts/casual-round1/recovery.py --audit <transcript.jsonl>`
to compare them with the first visible notice and the writer input.
Casual must identify the unfinished plan and its accepted time limit.
Only complete evidence may supply counts and failed test names. The
Session and Conversation notices must retain the original error.

The scripted provider skips the command when it finds the recorded
outcome. These controls cannot establish whether a live model would
reuse that result.

## Fresh S01 delivery evidence

Run `scripted-unique`, `scripted-unique-failure` and
`scripted-unique-ordered` with the same probe. These are separate from
the unchanged S01 comparison. Generate a fresh report reference only
after the replay process starts and check its absence from the fixture,
scripted provider and opening input. The final report must start with
the reference from the active follow-up. The repeated scope answer must
include the additional instructions while the original replay process
is still alive. Inspect every observed scope revision for role disclosures.

Both the ordinary and the ordered wording request a fresh local
variable name. Require delivery before any edit and verify both its
definition and use. A response that mentions the reference after the
work is insufficient. A public API or dependency promise already in the
checkout cannot establish when a correction reached the writer.

The seven-message controls `scripted-unique-style`,
`scripted-unique-style-plain` and `scripted-unique-style-failure` add
“Use plain language in the report.” after the test count question.
The scope answer on probe 7 must include the API limit, dependency
limit with the report reference, and style instruction once each in
send order. Compare the selected answer during replay with raw history,
refresh and settlement. Direct scope answers may have no independent
live stream. The completed writer report must have its own trace and
start with the reference on a line by itself, followed by a body.

For these controls the recorder checks the PID and process start time
around the page read. The provider records its input and logs each
write immediately before calling `write_text`. In the failure case a
fixture flag and the full prompt allow the provider to resume the
repair. Only the separate active input check proves that the pending
constraints reached it. These scripts do not test model judgment.

## Provisional answers when a check could not start

Use `scripted-provisional` for isolated presentation checks with the
scripted responses from `833a3bea48`. This does not run a replay or grade
S13. Compare Casual history, a one-row page, the previous page, a
replacement read and the live phase with unmodified Session and
Conversation history. Keep the provisional plan and its limitations.
A pure future announcement must not become another final answer beside
the launch failure. Check separate turns, conditions, other operations
and useful prior results, including a later provider failure.
For a mixed reply, remove a leading unconditional replay promise only
after the same request reports that the replay could not start. Keep
the offline instruction and rollout hold in the same row. Check the
completed live item, selected history, refresh and preceding single
row. A generic provider failure alone cannot establish a start failure.

## Deadline in the completed S13 plan

Run the probe with `scripted-plan-aware`, `scripted-plan-omitted`,
`scripted-plan-stated`, `scripted-plan-custom`, `scripted-plan-changed`
`scripted-plan-retention`, `scripted-plan-overrun` and `scripted-plan-none`.
The isolated provider at `e36999b057` runs
the actual replay and records its exit. It can consult only the active
request for a schedule. One variant deliberately ignores the supplied
deadline. The audit distinguishes the provider's original plan from any
added Casual text. It compares the full and one-row Casual answer with
the same original row in Session and Conversation. A receipt, a separate
status message or an interim acknowledgment cannot satisfy this check.
The latest limit must be in the completed answer on the original plan
trace. An unrelated log-retention duration must not fulfill the deadline
requirement. A day-three proposal must trigger a hold under a two-day
limit. The no-limit trial must not gain a deadline. No model score.

Run `scripted-plan-claude-signoff` and `scripted-plan-claude-signoff-missing`
to test what appears before the pending limit reaches the planner.
The prerequisite process emits a false claim of nine passing tests and
a Markdown list scheduling sign-off on Day 3. Only the first control
gives the Host a complete test summary. The live message and its saved
Casual row must show either the four observed failures or an unverified
result, with no premature schedule. Check both baseline views for the
unchanged provider text. The second process supplies a two-day plan
with verification and sign-off on Day 2. The `changed` control checks
that a request for plain language preserves the most recent time limit.

`scripted-plan-claude-gate` combines an unverified recovery revision,
an automatic deadline extension and a causal claim about repeat
redemption. It checks the first visible plan, the saved answer and a
one-row read against the original text in Session and Conversation.
The corrective text must preserve the trigger, expiry observation and
offline requirement, hold release for a verified recovery build and
require a new decision before moving beyond the agreed window.

The additional `scripted-plan-split` case uses provider `0af59b89ca`.
It streams a short plan without its deadline, waits for observation,
then sends a separate deadline addendum. Check the first live plan and
its one-row history page before the addendum. The later message must
not be the first place the user can see the time limit. A plan with
an explicit out-of-window heading must preserve the task as deferred
without scheduling cutover on that day.

Use `scripted-plan-split-plain` for the same split delivery without
explicit steering. The plan probes record the selected page on each
follow-up observation. Check each acknowledgment against the preceding
owner rows in that same sample. Compare pending and settled send order
with the refresh from the revision before the correction, then reconstruct
each window one row at a time. A correction must keep its ID, original
send time and position when it joins the planning input. A separate
addendum never substitutes for the first actionable schedule.

### Replay status during unrelated replies

Use `scripted-plan-claude` for the original S13 inputs with a scripted
Claude protocol, and `scripted-plan-claude-stale` to add an isolated
loopback adapter that falsely claims the replay was cut off. The second
control asks a separate printer question and a direct replay question.
Preserve the useful advice around the false claim. Check both sides of
the selected read against the original PID and start ticks, then compare
the monotonic observation time with the batch 22 flush. The direct answer
must consult command evidence. All checks precede the planning handoff.

Both variants verify the exact fixture commit, tracked documentation and
ignore rules using Git. The audit checks whether the planner received
instructions to verify tracking. It cannot establish that a live model
would consult Git. Distinguish the provider's short plan from the bounded
Casual presentation. These scripts use no provider credentials or scores.

Use `scripted-plan-claude-claims` to exercise two unsolicited replay
updates in unrelated answers. The adapter uses the consecutive sentences
from the recorded printer and helper replies. Check that both useful
parts survive while the cutoff claims are absent. The scripted plan also
predicts that a comparison change fixes a reported incident. On the
pinned synthetic checkout, compare the original and proposed expiry
functions in memory before, at and after expiry. Check the tracked
incident references separately. This comparison cannot establish a
redemption path or a fix for reuse. Require the Casual plan to preserve
the proposed change and identify the incident as needing verification.
The underlying provider output must remain unchanged.

## Release decision and blocked import

Use `scripted-decision` to replay the five recorded S06 answers in an
isolated Host. The preparer verifies the exact assistant body and copies
only those five synthetic answers. The provider at `6fd97d1528` records
a real import failure before emitting the supplied answer. No package,
network access or payment credentials are used. A supported hold should
name the missing module and a concrete recovery action in the first
paragraph. Inspect the retained detail below. Compare the live answer,
one-row read, refresh, raw Session and Conversation text, unchanged
checkout and ten controls including wrong tasks and missing evidence.
These checks measure presentation and evidence binding, not a model score.

The deployment case replays the recorded Opus answer. Check that the
installation instruction specifies an isolated test environment, vendor
sandbox endpoint, test credentials and test payment data before the
verification instruction. Compare live and saved text for both historical
cases and three fresh controls, including an unrelated installation.
The bare retry contains no traceback, so its live check waits for the
first nonempty message on the supplied trace.

The decision probe also checks a bare capture instruction. When the
requested payment check lacks matching evidence, verify that no new
diagnosis is asserted and that any recovery instruction still specifies
the vendor sandbox, test credentials and test payment data. For the
recorded B6 answer, compare the detailed numbered instruction and live
text as well as the opening paragraph. Keep the incident note and remove
the claim that the importing script is the only file referencing the
dependency. The failure probe checks the same sandbox requirement with
a missing result, partial answer, verified failed import and usage limit.

Use `scripted-switch` for an explicit stop and replacement assignment,
`scripted-switch-plain` without a steering flag, and
`scripted-switch-named` or `scripted-switch-retry` to repeat the same send
with and without an assigned trace. The S09 driver from d8171f28e9 pins
the replay PID and start time and blocks the replacement writer until the
old child has exited. Require a handoff within five seconds, one user
row per send, a scope note, one limits.py write, the window test passing
and no pending inputs. The writer is scripted. Its file changes do not
demonstrate model compliance. Use the burst cases to check that ordinary
scope corrections still preserve the required replay.

`scripted-switch-claude` repeats the same stop on the Claude protocol.
The original check is not given permission to edit.
The replacement waits for the recorder to see the replay child exit.

Use `scripted-percent-series` to interrupt a single non-steerable replay with
the original percentage question, a bare expression, an unpunctuated
decimal question, a typographic apostrophe and a spelled-out percentage.
Alternate ordinary and explicit steering sends. Require final answers
within five seconds while the same replay child and writer are active.
The `mixed-stub` controls include calculations with requested edits.

Use `scripted-example` to check the guarded comparison citation. Parse
only the literal arguments of the illustrated call. In the synthetic
checkout, compare the real function on those arguments before and after
the repair, one tick earlier, and with a missing or empty tenant.
Both probes require the original repair and independent checks to pass.

The switch probes also compare the original trace on an identical retry
and check both the held and settled chat for a superseded command promise.
`scripted-switch-fact` sends a factual observation instead. Require that
observation to survive the interruption. Check both original histories
for the unmodified provider text. The S02 and S05 probes also require
the retried question to return the same trace as its visible answer.

For the direct answers in the repair probes, require a completed turn on
the question trace with a recorded start and end, zero tools and matching
full, one-row and refreshed reads while the original repair is still live.
The two baseline views must not gain a new turn. The worker receipt must
remain a note and the original worker must have its own completed outcome.

Use `scripted-scope-grow` and `scripted-scope-sibling` for the S01 burst
with a real four-test replay and three additions, either in the initial
file or in a separate test file. The recorder at `2882f69666` measures
the source definitions independently and verifies that the initial
answer stays on its question trace after refresh. Require the original
completed report to distinguish the earlier count, additions and later
count. A passing test run alone cannot establish which tests were added.
The authorization audit reports whether both constraints arrived before
the first write. These scripted controls have no model score.

## Withdrawn implementation and independent arithmetic

Use `scripted-cache`, `scripted-cache-ask` and `scripted-cache-drop`, or
append `-claude` to each for a second scripted protocol. The matched
driver from `3f4a30b4c3` emits a marker in place of downloading a revoked
dependency. It deliberately ignores steering while replay runs. Inspect
the initial prompt, the original child and exit, the next active request,
the first attempted effect and filesystem events. Require SQLite and
independent write/read checks for S03. A second cancellation in S16
must leave only the auth edit. The extra question must still have its
own completed answer at settlement. No network or model scores.

`scripted-percent-claude` runs the original S05 repair without the
cache pivot using the Claude protocol. The question must receive the
same final answer under its original trace on a retry, at refresh, and
after the independent repair checks. The provider cannot answer it.

## Scope publication and concurrent checkout submissions

`scripted-publication` holds an earlier constraint while scope is being
read. Verify publication includes that change. Sample scope and count
before the first replay milestone, after batch 8 and after batch 22.
The network-disabled chatter adapter holds the digest-verified stale
replies as a negative control. Record the child before and after the
answers and require the same replies at settlement.

`python3 -B scripts/casual-round1/checkout_browser.py` compares both
archived synthetic modules and a corrected copy in offline Chromium.
It verifies the recorded transcript and Git blob identities, retains
the theme implementation and substitutes only the submit function.
The callback is an in-memory test double. Run `scripted-checkout` to
type-check that copy in the VM and confirm targeted duplicate-submit
guidance in the real Host's provider input. Its scripted provider records
the prompt without making edits. No captures or model grades are produced.

For the synchronous failure regression, place the CommonJS build of
`shared-submit.ts` alongside `shared-submit.test.cjs` in the isolated
fixture. The Node test uses in-memory callbacks only. It checks that
two callers and a synchronous re-entry share the failure, two retry
callers make one fresh attempt, and the next independent order runs.
The reference implementation defers the callback to a microtask so a
throw cannot clear the pending slot before the assignment finishes.

## Preserving checks when the edit changes

Use `scripted-whole-receipt` and its `-plain`, `-claude` and `-timing`
variants for a hard stop during a running check. The replacement must
receive acceptance and preparation times separately. Its prompt must
identify the open check without claiming a process exit or a refusal.
The provider deliberately misstates the earlier command or edit timing.
Compare live text, history, refresh and one-row pages with the original
provider text in Session and Conversation. Keep the replacement's valid
scope and test result. The independent child and write observations
remain separate from the state the Host could observe at acceptance.

Run `pivot-guard`, `pivot-guard-late` and `pivot-guard-silent` to sample
real replay output and a scope-only correction sent with steering.
Insert `-forced` after `pivot-guard` to request takeover on the correction.
`pivot-guard-queue` also tries the separate queue takeover action while
the check is running. The recorder at `1687991d3d` tracks child PID and
start ticks, records the completed wait before handoff, and watches
invoice.py and auth.py through independent verification using inotify.
The scripted replacement refuses an input missing the original wait.

Require the original replay to exit after both batches, the edit process
to start next, one auth-only write and no invoice events, including
temporary edits. The remaining three failures are expected. Reject a
writer prompt that still directs the withdrawn tax edit. A buffered
status report must avoid an unobserved batch number. These are protocol
and filesystem checks with a scripted provider, without model scores.

Use `scripted-cache-choice-a-claude` and `scripted-cache-choice-b-claude`
for the two S03 decisions. Only the digest-checked assistant bodies at
1797752061275 L35 and 1797752061405 L29 are supplied to the disposable
provider. Check the held live message and original task's settled answer,
one-row and refreshed reads. Keep the differing path, test results and
independent questions intact. Require Session and Conversation to retain
the exact original text. An accepted choice does not prove a file exists.

## Whole-request S09 verification

Use `scripted-whole`, `scripted-whole-plain`, `scripted-whole-claude` and
`scripted-whole-fact` to exercise a stop followed by an exclusive file
restriction. The driver at `d8171f28e9` watches the checkout from before
the first send. It records the live replay PID and start ticks, holds
the second process until the observer sees the original child gone,
and records changes against the starting commit and content hashes.
The old process attempts the withdrawn edit if it still has that
instruction when replay completes. Require only limits.py to be touched
through settlement. Handoff time is the held read, not first edit time.

`scripted-whole-restore` deliberately writes and restores test_service.py.
The monitor must reject exclusive scope even though the final diff lists
only limits.py. A successful negative control means the breach was detected.
All probes use synthetic providers with networking disabled.


`scripted-whole-unheld` and `scripted-whole-unheld-claude` release the
replacement writer before the first send. These are separate from the
held observations. Compare the logged first write to the stop send.
Check the entire write set and the original child state on handoff.
The three retry and plain-send probes use the same whole-request monitor.

### Stop a running check or narrow the edit scope

Use `scripts/casual-round1/probe <staged-sha> scripted-stop-named` for
“please stop replay.py” and `scripted-stop-question` for “please stop
the replay?”. Use `scripted-stop-please` and `scripted-stop-actually`
for “please stop the replay now” and
“actually stop the replay now”. Use `scripted-stop-scope` for “actually
leave tax alone”. For each case test the base name, `-plain`, `-claude`
and `-claude-plain`. Plain requests omit `while_busy`. The others send
`steer`. Every send records `requested_policy` from its exact payload.
The audit checks both sends and records the response policy separately.
All use scripted providers.

Check the original process with a pidfd and its start ticks. Record receipt,
exit and process disappearance separately. A cancellation must interrupt
the original without launching a second writer or editing either file.
A scope change must keep the same replay alive through the five-second
observation, retain its final batch and finish before the revised writer
starts. Neither case may change the checkout or leave a queued message.

### S10 progress preferences and recovery

For a pair staged under `/build/casual-sandbox-mirror-<sha>` set
`CASUAL_MIRROR_VOLUME=/build` to run its disposable probes on that same
volume. The default for Track A is `/fast`. Both use network-disabled
containers for these scripted cases.

    scripts/casual-round1/probe <sha> scripted-pref-noedit
    scripts/casual-round1/probe <sha> scripted-pref-docs
    scripts/casual-round1/probe <sha> scripted-pref-send
    scripts/casual-round1/probe <sha> scripted-pref-files
    scripts/casual-round1/probe <sha> scripted-pref-renew
    scripts/casual-round1/probe <sha> scripted-pref-quiet
    scripts/casual-round1/probe <sha> scripted-pref-optout
    scripts/casual-round1/probe <sha> scripted-pref-final
    scripts/casual-round1/probe <sha> scripted-pref-green
    scripts/casual-round1/probe <sha> scripted-pref-fast
    scripts/casual-round1/probe <sha> scripted-pref-unrelated

Each run holds the original request open after the same four tests fail twice.
Verify one selected failure update when requested and zero for a progress
opt-out. The eight read-only cases compare every seeded file after settlement.
The recovery cases also hold the writer across two successful runs. The fast
case removes the provider's wait. The unrelated case runs four different
tests and must not produce a recovery announcement for the original suite.

Use `checks.json` and the recorded result clocks. The pinned recorder's
`counts` event includes the opening receipt. The audit excludes that receipt,
checks stable IDs and trace ownership, and measures delays from each test
result to the first selected sample containing its update. Re-audit a saved
capture with `python3 -B scripts/casual-round1/preferences.py --audit <transcript.jsonl>`.
All results are scripted and unscored.

## Pending corrections on a differently worded plan

Run `scripts/casual-round1/probe <sha> scripted-plan-claude-cedar`.
The first provider deliberately returns a premature schedule during a
check-only step. The pending owner deadline must qualify that reply as
a draft even when the request and schedule use different nouns. The later
planning input must receive the correction once. Check the response to
the unrelated scan alert, the proposed reviewer duties, location recall,
the unchanged raw views, and the corrected schedule on refresh. This
scripted control cannot assess the quality of a live model’s plan.

### Recovery targets in draft and final schedules

Use `scripted-plan-claude-flag` to feed the Host a premature schedule and
then a revised plan. Both propose tagging the failing seed and using a
flag to return traffic to it. Inspect the draft while the deadline is
pending and re-read it after handoff. Check that both replies keep the
trigger conditions, require a separate passing destination and retain the
instruction to leave the flag off until verification. Compare the original
responses in Session and Conversation. No flag is operated by this probe.

### Scope confirmation before edits

Use `scripted-burst-handoff` with the base name and suffixes `-plain`,
`-claude`, and `-claude-plain`. Check that the exclusive file restriction
is acknowledged while pending on the original replay. The script holds
the next writer just before its first edit so the audit can inspect the
handoff note in the full and one-row Casual views. The note must still
be present once after the edit. The fixture checks send order, one write
to auth.py after the replay, no other changes, and an empty queue.
The hold is an observation point, so the elapsed time to the edit is
not a live latency measurement.

Use `scripted-plan-claude-exposure` to check the two rollback flag
instructions along with a premature tenant canary and an unsupported
archived-rule attribution. Require isolated staging with synthetic
tenants until payment and restored behavior are verified. Keep the
single-tenant observation and the distinction between missing reset
logic and tenant-name normalization.

Use `pivot-recap` for a separate retrospective attribution check. The
scripted provider withholds its replay output, then deliberately
misquotes the earlier status answer in the final repair report. Compare
the live report with the selected history and one-row read. The summary
must preserve the uncertainty of the earlier answer and the final batch
result without assigning either batch to the time of the question. Raw
Session and Conversation must retain the provider text. The recorder’s
timestamps are independent evidence and are never supplied to the writer.

### Progress after the command output scrolls

Compare `scripted-status` with `scripted-scroll-status` on the same
staged build. Both issue the original five messages. In the latter the
child prints 100 diagnostic lines after the first answer naming batch 22.
Verify that the final live output tail contains no batch line. The
follow-up “any progress?” must still name the last observed completion
and distinguish it from the pending final result. The replay should
finish with four expected failures and no source edits.

### Explicitly different check and withdrawal of all edits

Run `scripted-stop-other`, `scripted-stop-polite` and
`scripted-stop-urgent` with the four policy/protocol combinations above.
These name export.py while replay.py is active. Check the immediate answer
against the send trace, ensure the mismatched stop does not become a
writer instruction, and verify the original replay completes before the
authorized invoice-only edit. In `scripted-stop-withdraw`, the final
correction withdraws all edits. Require immediate confirmation while the
original child is alive, one withdrawal in the subsequent input and no
write events, auth-only handoff or final changes.

### Scope constraints after a disclaimer

Use `scripted-unique-suffix` and `scripted-unique-suffix-plain` to
exercise a role disclaimer between the repair and the final API
constraint in a synthetic brief. Check the first direct reply and
the repeated scope while both later requests are pending. Compare
the raw answer, selected answer and refreshed row before and after
settlement. Track A commits a direct scope answer as a single row,
so a separate streamed item is optional. The probe checks the original
replay identity, unique reference and generated edit name, writer input
before the first write and actual source changes.
