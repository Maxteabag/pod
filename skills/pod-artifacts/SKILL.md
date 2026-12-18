---
name: pod-artifacts
description: Shared low-level transport for Pod artifact skills. Use a type-specific artifact skill instead.
---

# Pod Artifact Runtime

This core skill supplies the common authenticated helper and lifecycle rules.
Do not select an artifact type from this file. Use the independently managed
type skill installed on this computer. Images and galleries use `pod-media`
and must never be created as artifacts; plans use `pod-goal`.

Create an artifact only for a durable deliverable the user may reopen, inspect,
download, share, or act on. Do not publish routine replies, logs, intermediate
scratch files, or every tool call.

Use the installed helper:

```bash
pod-agent-artifacts \
  create "$CLAUDE_PWA_SESSION" research "Title" "Summary" '{"content":"..."}'
```

Supported types: `document`, `research`, `code_change`, `data`, `audio`,
`video`, `file`, `release`, `directory`, and
`workflow_run`. Plans are created by the task skill automatically.

For `native_ui` on Host 247 and compatible Desktop or iOS builds, use
`pod-native-artifacts`. It covers fleeting layouts, live data and shared types.

When the user's explicit authorization is required, create a decision instead of
asking Yes/No only in prose:

```bash
pod-agent-artifacts \
  decision "$CLAUDE_PWA_SESSION" "Send email" "Send this draft to Anna?" \
  Yes No '{"linked_type":"email_draft"}'
```

Stop before the protected action. A decision resolution is delivered back to
the same agent as a durable Pod message. Revalidate recipients, content,
permissions, cost, and external state after approval, then act once. Rejection
does not authorize a modified action; revise and create a new decision.

## Pod Desktop Canvas

Desktop Canvas previews Host-backed video and audio attachments, including
`file` artifacts with matching MIME types, using the installed web engine's media
decoders. It also previews PDF, images, and supported text files. Provide
`mime_type` and a filename with an extension when publishing a file. For
interactive HTML use an `html_form`; an attached HTML file is a read-only
document preview. Canvas offers the original Host file under **Download original**
and **Open externally** where the file has an associated application. Linux
embedded previews use X11 or XWayland.
