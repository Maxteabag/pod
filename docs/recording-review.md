# After recording

Host contract 358 advertises `recording_janitor` with the Recordings module.
Older clients keep their audio library, playback and manual sharing. Check
for this capability before showing review controls.

## Setup

`GET /recordings/review-settings` returns the owner's `enabled`, `handoff`
and `backend`. A new library starts enabled. For an existing audio library
`enabled: null` means the app should ask once whether to review future saves.
Show the returned `upgrade_question` in the app's language. By default it reads

> Find requests in new recordings? The recording goes to the speech service
> you chose, and the text to the model you chose for careful janitors. Both
> versions are kept on your computer. Pod sends clear requests to your agents
> automatically. It asks first if a request is unclear or someone else may
> have spoken. Contacting other people always needs your approval. Existing
> recordings stay as they are.

Persist the answer through
`PATCH /recordings/review-settings`. Answering later never starts old clips.
Calls, discarded recordings and uploads with `auto_transcribe: false` or
`X-Recording-Auto-Transcribe: false` stay audio only.

The default is `send_clear`. Switch to `always_ask` to review each suggestion. With `send_clear` the model must
judge that the request is clear and that someone else could not have made it.
Requests involving another person still wait. Only the owner's app can
confirm. The approval covers delivery to one Pod agent. The receiving agent
must ask separately before contacting anyone, with the exact recipients and
message. The janitor has no external delivery operation.

An empty `backend` follows Deep. An override must come from
`GET /janitors/defaults` field `deep_backends`. In `GET /modules/recordings`,
look up the `after_recording` janitor. Use `current_config.prompt` and
`default_config.prompt` for the two versions. Show **Yours** when
`prompt_customized` is true. Mention a newer version when
`new_default_available` is true. Save only changed fields through
`PATCH /modules/recordings/janitors/after_recording`. **Use Pod’s
instructions** sends `{"prompt":null}`, retaining model and effort.
The module switch can pause the worker independently of the upgrade answer.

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
- `ready` adds `mended` and the frozen `requests`. Show each request’s
  `text`, destination `session`, `status` and `sent_at_ms` when present.
  When `live_session` is present, load that session's Live Agent timeline
  for activity. The review never hands off those requests.
- For `ask`, send an empty POST to
  `/recordings/{id}/review/requests/{request_id}/confirm` or
  `/recordings/{id}/review/requests/{request_id}/dismiss`. On conflict,
  refresh. A `pending` request is awaiting admission, `sent` means the
  mailbox accepted it, `dismissed` ends it and `held` requires inspection.
  Never send a second copy on a lost response.

Deleting a recording removes its review. A message already handed to an
agent remains in its conversation. No extra storage account is required.
