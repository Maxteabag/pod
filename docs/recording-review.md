# After recording

Host contract 358 advertises `recording_janitor` with the Recordings module.
Older clients keep their audio library, playback and manual sharing. Check
for this capability before showing review controls.

## Setup

`GET /recordings/review-settings` returns the owner's `enabled`, `handoff`
and `backend`. A new library starts enabled. For an existing audio library
`enabled: null` means the app should ask once whether to review future saves.
Show the returned `upgrade_question` in the app's language. By default it reads

> Review new recordings? Pod uses your speech service and Deep model to save
> the original and corrected text. Pod sends clear requests to your agents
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

## Playback and review

Fetch `GET /recordings/{id}/review` on open and after
`recording.review_updated` for that ID. Keep playback available in every state.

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
