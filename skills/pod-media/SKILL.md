---
name: pod-media
description: Publish local images into Pod chat and agent galleries. Use when an agent needs to show the user an image or gallery in Pod.
---

# Pod Media
Desktop on Host contract 254 (`upload_image`) previews the user’s uploaded chat images directly. These session files stay separate from the media library. Keep using the publisher below for images you send.

Run the installed publisher and include its returned Markdown exactly:

```bash
pod-media-publish FILE \
  --session "$CLAUDE_PWA_SESSION" --caption "Description"
```

Use `--gallery` with multiple images. Include the returned Markdown in the chat
reply so a single image renders inline and a gallery uses the established
swipeable gallery. Do not create an `image` or `image_gallery` artifact: images
are media, not artifacts. Do not copy files into Pod storage or write media
database rows directly; the server owns storage. Preserve profile-gallery,
preview, swipe, zoom, and native sharing behavior.

## Delete a picture

`pod-admin picture delete ASSET_ID` (Host contract 319) removes a published picture; `ASSET_ID` is the
part after `/media/`. It cannot be undone and the chat then shows that the picture was removed, so do it
only when the user asked, or for one you published by mistake.

## Receiving chat attachments

On Host contract 276 with `chunked_uploads`, Desktop sends attachments over
16 MiB in 8 MiB pieces. The Host streams ordinary `POST /upload` requests
with Content-Length to disk too. Both return the saved path, name, session
and size. Large files can arrive as paths even when a model cannot take
the bytes inline. Use the saved path directly.

For an authenticated client, POST JSON to `/upload/chunked/start` with
`filename` and optional `session`, `upload_id`, `content_type`, `total_size`.
PUT raw bytes to `/upload/chunked/{chunk_upload_id}` with `X-Chunk-Offset`
starting at zero for a new upload. On contract 278 with `chunked_upload_resume`,
repeat start after an interruption with the same session, upload_id, filename
and total_size. Use the returned token and start at `received_bytes` (zero for
a fresh upload, `resumed: true` for an existing one). A 409 chunk offset
mismatch includes the committed offset in `received_bytes`. Only continue
with the same source file and supply its SHA-256 at finish.
Check `received_bytes` after each piece (32 MiB maximum).
Retry the same bytes at the same offset. POST JSON with optional `sha256`
to the same URL plus `/finish`, or DELETE the staging URL to abort.
Incomplete uploads expire after 24 hours of inactivity. Keep using the
media publisher for files you send to users.
