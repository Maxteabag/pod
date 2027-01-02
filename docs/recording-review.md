# After recording

Host contract 381 advertises `recording_janitor` with the Recordings module.
Older clients keep their audio library, playback and manual sharing. Check
for this capability before fetching the saved text.

## Settings and privacy

The Recordings module installs one built-in `recording-review` Janitor.
Discover its session in `GET /janitors` by template ID. It stays in the
Janitor roster. Its work and questions belong to its own activity log.
There is no separate chat contact, tab or composer.

Use the ordinary Janitor settings for the model, instructions, switch and
`handoff` option. The default `send_clear` delegates a clear request to one
of the owner's agents. A clear request gives a colleague enough to start
reversible work. The model reads a personal voice note as the owner's intent
unless the words, conversation or speaker evidence suggest otherwise.
It asks when unsure. With `always_ask` every request waits.

If the owner has chosen no reader, automatic review uses a signed-in Claude,
Codex or Antigravity. Other readers require an explicit choice for this
Janitor or its Deep default. If no default sign-in can be confirmed, the
Janitor keeps the text and tells the owner where to choose a reader.

Requests involving outside contact, spending or deletion always wait for an
answer. Sending a request to an agent never approves these actions. The agent
must get separate approval for the exact action, including recipients and
wording for outside contact.

For an existing audio library, `GET /recordings/review-settings` returns
`enabled: null` and the Janitor revision until the owner answers.
Ask “Let Pod act on your recordings?” Explain that the speech service
hears the recording, clear requests go to the owner's agents and uncertain
requests wait for an answer. Send `enabled` and `revision` to
`PATCH /recordings/review-settings` for Turn on or Not now. Either answer
persists. Existing recordings stay as they are. New libraries start on.
Calls, discarded recordings and uploads with `auto_transcribe: false` or
`X-Recording-Auto-Transcribe: false` stay audio only.

Only the selected speech engine may receive audio remotely. On failure the
Host tries available local models within speech policy. The Janitor retries
with backoff, and explains a repeated failure or a permanent refusal in its
conversation.
A second provider's credentials never grant permission to send it the audio.

## Whole recordings and repairs

Send the original recording first. Batch transcription bounds connection
setup and each stalled write separately. On Linux and macOS, the Host
checks the TCP send queue after the last local write. Sending new bytes
or receiving acknowledgements keeps the upload alive. A queue that makes
no progress for 30 seconds times out. After the queue drains, the response
allowance runs from 30 seconds to ten minutes depending on audio size.
When a queue counter is unavailable, the Host gives the buffered tail up
to 30 extra seconds. Chirp keeps its own response budget per piece.

The Host logs `speech_upload_retry cause=timeout` for another upload
attempt after a timeout in the same fallback sequence, adapter retry or
saved recording job. Retrying a whole clip as pieces counts once when
the first piece goes out. This marker includes no audio, transcript,
identity or destination. It counts retry attempts, not provider charges.
An independent client submission is a separate job.

Only the whole saved recording requests Scribe speaker groups. Voice
messages, individual repairs and separate fallback uploads omit that option.
Pod requests no names, roles or library matching. The Host preserves the
provider’s grouping as anonymous numbers in order of first appearance.
A speaker can receive different numbers across languages and different
people can share a number. The model considers the conversation and asks
when the owner’s intent is uncertain, with or without speaker labels.

For personal Scribe recordings with provider times, the Host uses Symphonia
to measure local speech activity without uploading pieces. The model reads
the complete transcript and compares it with activity throughout the file.
When it identifies a gap, only the affected interval is heard once more,
with context on each side. A word belongs to the interval containing its
midpoint. The Janitor sees the joined text before planning any handoff.
When the service refuses the whole upload for size or time, the Host instead
uses overlapping pieces cut at pauses. Managed speech, dedicated long-form
selections and other engines keep their normal service routes.

The Host saves the whole response and each piece before the next step.
After a restart it reuses each saved response. If an upload, split piece or
repair was in progress without a receipt, it sends that audio again
automatically and logs the repeat in the Janitor’s conversation. The provider
can bill both attempts. The frozen request IDs still prevent duplicate agent
handoffs.
On a persistent gap, `unheard_ms` contains pairs of millisecond offsets. A
zero-width final range indicates an unknown end. Show “Part of this
recording couldn’t be heard” even when the text is empty.

## Checking a local backup

If a later local engine hears any of the audio, the Host
commits the provisional transcript, the engine that heard it and the obligation
to recheck it together. On a Janitor upload to `POST /transcribe`, the response
names the engine in `stt.effective_engine` and the unavailable first choice in
`stt.backup_for` when a backup was used.

The model judges which requests were reliably heard. Only reliable, clear
requests eligible for automatic delivery may go ahead. The others wait for
the chosen service. A retry follows the current speech settings and never
falls through to another backup. If it is the same engine as the backup,
requests still require confirmation.

The second review compares both transcripts and accounts for each earlier
request by ID. It can dismiss a false reading, carry a deferred request
forward, record new work or send a single correction to the original agent.
The original receipt stays in the private ledger. A missing audio file leaves
deferred requests as questions for the owner. Explicit deletion of the
recording and its review continues to withdraw open questions.

The review response includes `backup` when used, with its raw text, corrected
text, speaker segments, engine and phase. For a mixed transcript,
`local_ranges_ms` gives the original recording intervals and engine of
the local pieces. Label the local text as provisional
while waiting. The top-level text becomes the chosen service's version after
it returns. Keep the backup available with the original text.

The activity note counts requests waiting for verification. After an hour,
try the chosen service once more before turning each deferred request into
an ordinary question about the unverified reading. Keep retrying the
transcript while the service is unavailable. A successful recheck leaves
open questions under their original IDs. A corrected handoff revises the
same question. Only an answer to the new revision authorizes it, including
when the owner answered while the comparison was running. If the better
hearing omits the request, the Janitor withdraws the open question or asks
again on the same card if the owner had approved it. A delayed automatic
delivery waits for verification. An approved delivery retries as soon as
the block ends, even if transcription is still offline. The reader sees earlier refusals and the
owner’s answers. Any unmatched request alongside an open or refused
question requires a decision.

When the source may be another
speaker, the question says so. Approving the handoff never authorizes an
outside message, purchase or deletion.

## Choosing the upload before recording

With `recording_upload_options`, fetch `GET /recordings/upload-options` before a new take.
The Host checks that `ffmpeg` and `ffprobe` can run. It reports both booleans
and `preferred`. The same check appears in `pod-admin doctor`.

- `rolling` supports multi-segment recording and recovery.
- `single_file` means to use one finished file. Use `POST /recordings` with
  a stable `X-Client-Id` for a new direct upload. A session can also upload
  one complete file as chunk zero and finalize with `total_chunks: 1`.
  Preserve the file until the Host acknowledges publication.

The session endpoints remain available for offline and interrupted work.
Retain every existing segment on failure. Do not start a second upload for
a partially uploaded session. Retry the same finalization after the missing
tool is restored. An unavailable tool returns 503 with `tool` and
`retryable: true`. The Host wakes capture consumers only on initial publication.

## Playback and text

Fetch `GET /recordings/{id}/review` on open and after
`recording.review_updated`. Show the player and text only. Offer the original
`raw` and corrected `mended` versions when available. `speaker_segments`
contains pairs of anonymous number and text from the engine. Omit speaker
labels when absent. A voice label does not establish identity. Only the whole
reply supplies speaker labels. In a labeled transcript, zero marks an
unassigned repair. Render that text without a speaker heading. Never reuse
the surrounding speaker or a number from the independent repair.

Where an adapter provides word or segment times, `timed_segments` retains
each `[start_seconds, end_seconds, text]` independently of speaker labels.
The same field is available on the backup and under `stt` on Janitor uploads.
A timestamp gap does not establish that speech was lost. Providers may return
no timestamps, and the last reported word can precede a silent ending.

The response contains no request ledger or decisions. The Host retains the
audio and any completed text while waiting. Retrying a model uses saved text.
An owner can request an immediate retry through `POST /recordings/{id}/review/retry`.

## Decisions

A Send answer selects the named agent’s current conversation. While Lockdown
blocks it, a card shows why and the same handoff waits until the lock ends.
A temporary refusal schedules another attempt with the same request ID.
If the destination changes after an attempted send, a new question names
the intended recipient and request before any further delivery.

Each uncertain request becomes a standard Decision in the Janitor's own
session. Its question names the recording. Its context includes an exact
excerpt and the proposed handoff. The optional `about` object links to
`{"kind":"recording","id":"rec_…"}` on the same Host. Contract 367
(`janitor_decisions`) also surfaces the same card in Updates.

The owner can choose the named agent, another agent or Don’t send, or
write an answer. Another agent opens a follow-up question. The Janitor
interprets a written answer with the selected model. Dismissal, withdrawal
and expiry confer no permission. Use the displayed revision on the normal
`/decisions/{id}/resolve` path. The Host waits through the undo window,
then admits the frozen request once under its stable key. Automatic
handoffs are logged only in the Janitor's conversation. When Live Agent
owns a take, it retains sole responsibility for its requests.

Deleting a recording removes its review, partial text and open questions.
The ledger keeps only recording, request and recipient IDs, status and any
delivery timestamp. Unsent held requests end with `recording deleted`. Sent
requests keep their receipts and delivered messages remain in their
conversations. No extra storage account is required.

## Unsupported language combinations

If the chosen service refuses a language combination, the Janitor may try a
compatible local engine. The answer carries the normal `engine_fallback`
receipt and identifies the original choice in `stt.backup_for`. A recheck
uses the chosen engine alone. A permanent `language_set_unsupported` refusal
ends the retry timer. The Janitor explains the refusal and asks the owner
about deferred requests using the local text. The backup phase is
`unsupported`. If no engine provided text, changing the speech or language
settings wakes the saved recording. Existing decisions stay with the owner.
