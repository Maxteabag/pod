---
name: pod-audio
description: Publish an existing playable audio file or audiobook as a durable deliverable.
---

# Audio

## A new version of something you have published

It goes into the **same** artifact (feature `artifact_history`, Host contract 349):

```sh
pod-agent-artifacts publish-version ARTIFACT_ID --file FILE --version-label "v2"
```

Links, shares and the user's place in the chat then stay right, and the user can go back to any
earlier version. Use `create` only for something new. Do not put "v2" or "final" into the title. If
you do not know the ID, list the artifacts and look: `pod-agent-artifacts list "$CLAUDE_PWA_SESSION"`.

- `--file` is a file on this computer; it needs no upload first. `--cover FILE`, `--title`, `--summary`
  and `--chapters chapters.json` go into the same version. What you do not name stays as it was.
- The chapters of the version before are kept only where they fit the new recording; the answer then says
  `chapters_kept`. Give the new ones with `--chapters` when they moved. Where each chapter has a file of
  its own, upload the new files (below) and name them in `--chapters`.
- A `transcript` in the payload goes with its recording (`transcript_dropped`). Give the new one with
  `pod-agent-artifacts update ARTIFACT_ID ready '{"transcript": "..."}'`.
- `pod-agent-artifacts history ARTIFACT_ID` lists the versions, and `restore ARTIFACT_ID --revision N`
  brings one back with its files, as the next one.

## Something new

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
- The Host takes the chapters in playback order and assigns the zero-based
  `index`. A Host without the feature `limits_lifted` (contract 330) takes at
  most 500, with titles of up to 240 characters.

### Parts, chapters and sub-chapters

On a Host advertising `nested_audio_chapters` (contract 316) chapters can have up to three layers:
part, chapter, sub-chapter. Split the book as its content asks; a short book needs no layers. Apps
that do not draw layers yet show and play the same chapters as one flat list, without the headings.

Give a chapter `children`:

```json
{"chapters": [
  {"title": "Part II: Life Principles", "start_ms": 0, "duration_ms": 3000, "children": [
    {"title": "1. Embrace Reality", "start_ms": 3000, "duration_ms": 125000, "children": [
      {"title": "Principle 1.1: Be a Hyperrealist", "start_ms": 128000, "duration_ms": 192000}]}]},
  {"title": "Act I", "children": [
    {"title": "Scene 1", "start_ms": 320000, "duration_ms": 38000}]}]}
```

- A part with audio of its own is a chapter like any other: give it its `start_ms` and its own length,
  or its own `url`.
- A part that is only a heading ("Act I") needs just a `title` and `children`. The Host keeps it in
  `chapter_sections`, not in `chapters`, so `chapter_index` counts only what plays.
- Instead of a tree you can send one list where each row has a `level` (0, 1 or 2), and headings say
  `"is_section": true`.
- The 500 limit counts chapters and headings together. A fourth layer or a skipped level is refused.

### Pictures on parts and chapters

On a Host advertising `audio_chapter_thumbnails` (contract 317) any chapter and any heading can have
its own `thumbnail_url`, in every form above. Use it when one audio artifact is a library of distinct
packs or categories; an ordinary book needs only its cover. Keep the pack in one artifact instead of
publishing several.

```json
{"chapters": [
  {"title": "Sleep", "thumbnail_url": "/media/asset_1", "children": [
    {"title": "Deep rest", "start_ms": 0, "duration_ms": 600000, "thumbnail_url": "/media/asset_2"}]}]}
```

- Publish the image first with `pod-media-publish`, in the same session as the audio, and use the `url`
  it returns. An `https` image URL works too. Anything else is refused with the row named.
- The artifact's own `thumbnail_url` is still the cover; set it as well. An app that does not draw
  these pictures yet shows the cover and the titles, so a title must say what the pack is by itself.
- To change or remove one, send the whole list again (below) with that `thumbnail_url` changed or left out.

To set or regroup the chapters of a published audiobook, write them to a file and run:

```sh
pod-agent-artifacts chapters <artifact_id> chapters.json
```

The file holds the list, or an object with `chapters` (and `chapter_sections`) as the artifact's
`payload` shows them. It replaces all chapters and headings and leaves the recording alone. Use it
for a long book's chapters too: publish the book first, since they may not fit in one argument. Keep
each chapter's `url` when it has one. The user can regroup the same chapters in an app that offers it,
so read the current ones before you change them. Headings and levels can change freely, but putting
playable chapters in another order moves the user's saved place to another chapter.

## Where the user is

On a Host advertising `audio_playback_progress` (contract 300) the Host keeps the user's
place in every `audio` artifact, podcasts included, and Desktop goes on from it. The place
belongs to the artifact's id: correct a published audiobook by publishing a new version of that artifact
(above), and keep the order of its `chapters` (grouping them under headings is fine). To see how far the user
has come, read `playback_progress` on the artifact (`position_sec` into the file that was playing,
`chapter_index` from zero, `finished`); it is absent when they have not started.
Only the user's own devices write it.

For how much of it they have heard, chapter by chapter, and when they played it, run
`pod-app audio history` (feature `audio_playback_history`; see the `pod-app` skill).
