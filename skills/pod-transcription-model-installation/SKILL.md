---
name: pod-transcription-model-installation
description: Recommend and install a managed Pod server transcription model. Use when a user wants model options, a model download, better language coverage, or help enabling Host transcription. Do not use for custom adapter installation.
---

# Pod Transcription Model Installation

Start by inspecting the Host's live catalog:

```bash
pod-admin transcription list
```

When the user wants recommendations, offer two or three models marked `download` or `installed`, prioritizing the
catalog's recommendation. Explain language coverage, download size, and weight
in plain language. Never suggest a model marked `unsupported`.

Note on Cohere Transcribe 2 (`cohere-transcribe:2.0-nano`, `cohere-transcribe:2.0`):
these ONNX models support 14 languages (`ar`, `de`, `el`, `en`, `es`, `fr`, `it`,
`ja`, `ko`, `nl`, `pl`, `pt`, `vi`, `zh`). They do **not** support Norwegian
(`no`/`nb`/`nn`); recommend a multilingual `faster-whisper` model instead when
Norwegian is needed. Unsupported language tags fall back to automatic detection.

An explicit request to install a specific supported model authorizes its
download. Proceed without a second confirmation. If the model is unclear,
ask which one to install. Skip the download if it is already installed.

Leave the Host default unchanged unless the user also requests a default
change. An explicit request to install and use the named model covers both.
Record the previous default so you can restore it with `pod-admin transcription use`
if the user asks to undo the switch. Removing a download needs its own request.

Install the approved model:

```bash
pod-admin transcription install <model-id>
```

If the user also approved making it the default:

```bash
pod-admin transcription use <model-id>
```

Only a default change needs a restart. After that restart, or directly after
an install alone, verify the live catalog and test the active model.

```bash
pod-admin transcription test
```

Report the installed model ID, whether it became the default, and the test
result. Do not claim success from downloaded files alone; the live capability
response must advertise the model.

Use `pod-transcription` for removal, diagnostics, or custom adapters.
