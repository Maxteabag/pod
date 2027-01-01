# After recording

Host contract 358 advertises `recording_janitor` with the Recordings module.
Older clients keep their audio library, playback and manual sharing. Check
for this capability before showing review controls.

## The Recordings contact

The Recordings module installs a built-in `recording-review` job and an
ordinary, chat-capable contact with the same stable agent ID. Discover it
through `GET /janitors` by template ID. Use the returned session even when
the usual name is already taken. A person can give the contact future
preferences in chat. It saves them through the ordinary revision-checked
Janitor configuration, where they remain visible and editable.

Use the Janitor page for its enabled switch, instructions, model and
`handoff` choice. `send_clear` is the default. The model judges whether a
request is clear and the person meant it. If someone else might have
spoken, Pod asks. With `always_ask` every request waits. A handoff only
authorizes delivery to one of the person's agents. Contact with another
person always needs a separate yes to the recipients and full text.

For an existing audio library, `GET /recordings/review-settings` returns
`enabled: null` and the Janitor revision until the owner answers. Ask
“Let Pod act on your recordings?” Explain that the speech service hears
the recording, clear requests go to their agents and uncertain requests
wait for an answer. Send `enabled` and `revision` to
`PATCH /recordings/review-settings` for Turn on or Not now. Either answer
persists. Existing recordings stay as they are. New libraries start on.
Calls, discarded recordings and uploads with `auto_transcribe: false` or
`X-Recording-Auto-Transcribe: false` stay audio only.

The Host tries its configured transcription engine, any selected local
fallback and the additional engines the owner has chosen for the Recordings
contact. Credentials alone do not authorize another speech provider.
Managed and local-only speech policy still applies.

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

## Playback and review

Fetch `GET /recordings/{id}/review` on open and after
`recording.review_updated` for that ID. Its `status` updates the waiting label in the library. Keep playback available in every state.

- `audio_only` has no job. A new job starts `queued`.
- `waiting_transcription` keeps the audio. Tell the owner when
  `recording.review_waiting` arrives. The Host retries at `retry_at_ms`.
  An owner can also `POST /recordings/{id}/review/retry`.
- `mending` and `waiting_model` already have `raw` text and the effective
  `engine`. Retrying uses that text. When the provider returns labels,
  `speaker_segments` contains pairs of anonymous number and spoken text.
  Otherwise display “speakers not told apart”. Labels do not establish identity.
- `ready` adds `mended` and the frozen `requests`. Display one line with
  the recipients and number waiting. Open the `janitor_session` chat on
  the same Host when tapped. A `live_session` leaves all requests with
  Live Agent, including late words, dismissed actions and uncertain results.

## Decisions

An `ask` row names its normal `decision_id`. The card appears in the
Recordings chat and Updates through the standard Decision notification
path. The owner chooses the named agent, another agent, or Don’t send,
or writes a custom answer. Another agent opens a native follow-up.
The janitor interprets a written answer with the same model. It cannot
approve unrelated requests. Dismissal, expiry and withdrawal confer no
permission. Answer through `/decisions/{id}/resolve` using the displayed
revision. Never send the request from a client.

A `pending` request awaits mailbox admission. `sent` means the mailbox
accepted it. `dismissed` ends it. `held` requires inspection.
Deleting a recording removes its review. Messages already handed to
agents remain in their conversations. No extra storage account is required.
