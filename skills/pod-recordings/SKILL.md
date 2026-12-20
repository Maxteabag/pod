---
name: pod-recordings
description: Find Peter's saved Pod recordings, read transcripts, get the exact Host audio path for playback or analysis, and manage titles, notes and tags.
---

# Pod Recordings

Use on the recording's Host with contract 277 or later and the `recordings`
feature enabled in Modules. The full preset includes it. All Pod agents on
that Host share this library. Clips still waiting to upload on a phone or
desktop only appear after sync.

## Find and read a clip

For “the recording I just made”, start with `pod-recordings latest --json`.
Check the title, source_device and recorded_at_ms. Keep its id for the rest
of the task so another upload cannot change which recording you use.

```sh
pod-recordings list --search "warm up" --tag singing --limit 10 --json
pod-recordings get "$id" --json
pod-recordings transcript "$id"
pod-recordings path "$id"
```

List returns newest first. Search includes title, notes, tags, filename
and transcript. JSON lists contain `recordings` and `total`. Shortcuts
`pod-recordings latest --transcript` and `pod-recordings latest --path`
print just the text or absolute local filename.

Transcription starts automatically by default. Check `transcript_status`
with get. Allow pending or running work to finish. For failed or unavailable
results inspect `transcript_error`. Run `pod-recordings transcribe "$id"` to
request another pass when appropriate. Managed speech can require a full
device bearer. A transcript may omit sounds or mishear words.

## Use the original audio

```sh
audio=$(pod-recordings path "$id") || exit 1
ffprobe -v error -show_format -show_streams "$audio"
```

Use the quoted path directly with a local audio analyzer or player on the
Host. For playback in Pod, use the recording in the client's Recordings
library where supported. The authenticated `audio_url` supports byte ranges.
Keep private audio on the Host unless the user has authorized sharing it.

## Manage a recording

```sh
pod-recordings rename "$id" "Warm-up take 2"
pod-recordings notes "$id" "Second verse starts at 0:45"
pod-recordings tag "$id" "singing,practice"
```

Notes and tags replace the previous values. Only use
`pod-recordings delete "$id"` for an explicitly requested deletion. It
removes the library's audio file and metadata, including the transcript.
