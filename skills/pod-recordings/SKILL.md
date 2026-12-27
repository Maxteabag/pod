---
name: pod-recordings
description: Find Peter's saved Pod recordings, get the exact Host audio path for playback or analysis, and manage titles, notes and tags.
---

# Pod Recordings

Use on the recording's Host with contract 280 or later and the `recordings`
feature enabled in Modules. The full preset includes it. All Pod agents on
that Host share this library. Record audio in a supported
client. Clips appear here after automatic sync to the Host.

## Find and open a clip

For “the recording I just made”, start with `pod-recordings latest --json`.
Check the title, source_device and recorded_at_ms. Keep its id for the rest
of the task so another upload cannot change which recording you use.

```sh
pod-recordings list --search "warm up" --tag singing --limit 10 --json
pod-recordings get "$id" --json
pod-recordings path "$id"
```

List returns newest first. Search matches title, notes, tags and filename.
JSON lists contain `recordings` and `total`. Use `pod-recordings latest --path`
to print the absolute local filename of the newest clip.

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
removes the library's audio file and metadata. `pod-admin recording delete "$id"`
(Host contract 319) does the same.

A take the user discarded in an app is not in this library and cannot be brought back. From contract 315
(`recording_session_discard`) what was already streamed of it is deleted on the Host as well. A take that
was only cut off is not discarded: the user recovers it in the app's Recordings.
