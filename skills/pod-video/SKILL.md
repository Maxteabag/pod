---
name: pod-video
description: Publish an existing video with inline playback and a thumbnail.
---
# Video
> **Availability:** `video` artifacts are part of core Chats/Artifacts; the `pod-story` highlight path is available when `GET /server-info`'s `modules` lists `stories`.

## A new version of something you have published

It goes into the **same** artifact (feature `artifact_history`, Host contract 349):

```sh
pod-agent-artifacts publish-version ARTIFACT_ID --file FILE --version-label "v2"
```

Links, shares and the user's place in the chat then stay right, and the user can go back to any
earlier version. Use `create` only for something new. Do not put "v2" or "final" into the title. If
you do not know the ID, list the artifacts and look: `pod-agent-artifacts list "$CLAUDE_PWA_SESSION"`.

`--file` is a file on this computer; it needs no upload first. `--cover FILE` gives it a new thumbnail,
`--title` and `--summary` go into the same version, and what you do not name stays as it was. So give a
new `--cover` when the old one shows something that is no longer in the film. `history ARTIFACT_ID` lists
the versions, and `restore ARTIFACT_ID --revision N` brings one back, as the next one.

## Something new

Publish with `pod-agent-artifacts create "$CLAUDE_PWA_SESSION" video TITLE SUMMARY JSON_PAYLOAD`.
Upload with `pod-media-publish --session "$CLAUDE_PWA_SESSION" --json FILE`, then create type `video` with the returned `asset.url`, `mime_type`, `file_name`, and optional `thumbnail_url` and `duration_ms`.
Use `pod-video` for full-length videos and walkthroughs in Chat/Artifacts (videos longer than 90 seconds are not shown in Stories). For quick visual highlights in the Story strip, record or trim a clip up to 90 seconds and publish it with `pod-story`.
