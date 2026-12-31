---
name: pod-files
description: Publish a previewable and downloadable file, or deliver a report, findings, audit or write-up as a read-only HTML report.
---
# Files

## A new version of something you have published

It goes into the **same** artifact (feature `artifact_history`, Host contract 349):

```sh
pod-agent-artifacts publish-version ARTIFACT_ID --file FILE --version-label "v2"
```

Links, shares and the user's place in the chat then stay right, and the user can go back to any
earlier version. Use `create` only for something new. Do not put "v2" or "final" into the title. If
you do not know the ID, list the artifacts and look: `pod-agent-artifacts list "$CLAUDE_PWA_SESSION"`.

This is the same for a report, a document or a picture. `--file` is a file on this computer; it needs no
upload first. `--title` and `--summary` go into the same version, and what you do not name stays as it was.
`history ARTIFACT_ID` lists the versions, and `restore ARTIFACT_ID --revision N` brings one back, as the
next one.

## Something new

Publish with `pod-agent-artifacts create "$CLAUDE_PWA_SESSION" file TITLE SUMMARY JSON_PAYLOAD`.
For a report, findings, audit or write-up, publish self-contained HTML with
`pod-agent-artifacts create-report "$CLAUDE_PWA_SESSION" TITLE report.html --summary S`
instead of a file. Use a file only for data or when the user asks for a specific
format. Never rename a file to get it past the upload filter; `.md` is accepted.
Make the HTML self-contained: inline CSS and scripts, data-URL images, no external
requests. Keep it readable on a phone in light and dark mode (`prefers-color-scheme`).

Upload with `pod-media-publish --session "$CLAUDE_PWA_SESSION" --json FILE`, then create type `file` with the returned `asset.url`, `mime_type`, `file_name`, and optional `size_bytes`.

## Files attached to chats

On Rust Hosts advertising `uploads_library` (contract 281), use the Host API with your signed turn header to browse your own session. `GET /uploads` accepts `session`, `kind`, `q`, `limit` and `offset`. Totals and session summaries cover all matches. Read a record at `GET /uploads/{id}` and stream its `url` with an optional byte range. For older chat paths use `GET /upload-file/{session}/{stored_name}`. Only delete an attachment when authorized. `DELETE /uploads/{id}` removes the disk file too.

`POST /upload` accepts `X-Upload-Source` and `X-Idempotency-Key` or equivalent `source` and `idempotency_key` query or multipart fields. Chunked start accepts those JSON fields and can return a completed receipt immediately. Reuse a key only for retries in the same session. The completed receipt includes `upload` and the original backend `path`. This API does not require a directory screen in the app. Keep using the publishing flow above for files you deliver to the user.

On Hosts advertising `upload_original_upgrade` (contract 341), an app may send a picture small first and its full-resolution original later. The original replaces the file at the same path, so read the path again when you need more detail; `upgraded_to_original` in `GET /uploads/{id}` says whether it is there. A `false` does not mean that an original will come. The app sends it with `PUT /uploads/{id}/original` (raw bytes, `X-Upload-Sha256`); you normally have no reason to.

## File Explorer

On Rust Hosts advertising `file_explorer_edit` in `/server-info` (contract 282), a paired full-access client can save UTF-8 text up to 2 MiB with `POST /agent-file` and create one folder with `POST /agent-files/mkdir`. Both take `session`, optional `root` (default agent workspace, also `@home`, `@workspace` or an absolute directory), and a relative `path` under an existing parent. A save takes `content`. Set `create: true` to allow a missing file, which still replaces an existing file. These routes require a paired device. Agent tools cannot call them with a turn token. Use the publishing flow above to deliver files in chat.
