---
name: pod-audio
description: Publish an existing playable audio file or audiobook as a durable deliverable.
---

# Audio

Upload with `pod-media-publish --session "$CLAUDE_PWA_SESSION" --json FILE`.
Set the audio payload's `url`, `mime_type`, and `file_name` from the returned asset.
You can also set `duration_ms`.

```sh
pod-agent-artifacts create "$CLAUDE_PWA_SESSION" audio "$TITLE" "$SUMMARY" "$PAYLOAD"
```

Append `--library <library_id>` to publish into an existing named artifact library
(Host contract 268 or later).

## Audiobooks

On a Rust Host advertising `audio_chapters` (contract 269), add an optional
`author` and a `thumbnail_url` pointing to a published cover image. Pod iOS
with client contract 132 and Desktop Canvas with chapter support display
the chapter list. Desktop streams published audio and cover media from
the artifact's Host.

- **Cover art (required for audiobooks / long-form audio).** Always attach
  high-resolution square cover art (`thumbnail_url`, at least `1024×1024`
  JPEG/PNG) when publishing audiobooks or long-form audio so the Lock Screen
  and player never fall back to a placeholder. Prefer real cover artwork
  extracted from the source/workbook PDF when available; otherwise generate
  clean, high-resolution square cover art and publish it via
  `pod-media-publish`.
- **One file.** Publish the recording as usual. Add `chapters` with a
  `title` and `start_ms` for each chapter, plus optional `end_ms` or
  `duration_ms`. Each timestamp is relative to the recording. When
  `chapters` is omitted, the Host can read embedded chapters from M4A, M4B,
  and MP3 using ffprobe if installed. Use an empty array to skip extraction.
- **Multiple tracks.** Publish each audio file using the same session. Use
  the first track's asset for the artifact's required top-level media fields.
  Each chapter includes its own published `url`, `title`, and `start_ms`
  (usually 0 for a separate file). Optional `mime_type` and `file_name`
  must match the track's asset. Include `end_ms` or `duration_ms` for every
  chapter to let the Host compute the total duration when omitted.
- The Host accepts up to 500 chapters in playback order and assigns the
  zero-based `index`. Titles are limited to 240 characters.

## Where the user is

On a Host advertising `audio_playback_progress` (contract 300) the Host keeps the user's
place in every `audio` artifact, podcasts included, and Desktop goes on from it. The place
belongs to the artifact's id: correct a published audiobook by updating that artifact,
not by publishing a new one, and keep the order of its `chapters`. To see how far the user
has come, read `playback_progress` on the artifact (`position_sec` into the file that was playing,
`chapter_index` from zero, `finished`); it is absent when they have not started.
Only the user's own devices write it.

For how much of it they have heard, chapter by chapter, and when they played it, run
`pod-app audio history` (feature `audio_playback_history`; see the `pod-app` skill).
