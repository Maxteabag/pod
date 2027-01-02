---
name: pod-transcription
description: Inspect, remove, test, select, or diagnose Pod server transcription models and custom adapters, and show or set the language and engines one agent is heard with. Use pod-transcription-model-installation for managed model recommendations and installation.
---

# Pod Transcription

Use the supported model manager:

```bash
pod-admin transcription list
pod-admin transcription use faster-whisper:small.en
pod-admin transcription test
```

## How one agent is heard

On the Rust Host (`clarp-host`), an agent's own hearing language and engines are
shown and set with `pod-admin transcription agent`, for yourself or, with
`--session`, for another agent of the same Host. Change another agent's hearing
only when the owner asks for it: a wrong language garbles what he says to that
agent, and nothing tells him why.

```bash
pod-admin transcription agent                       # show your own
pod-admin transcription agent --language no         # one code, or up to three: no,en
pod-admin transcription agent --session SESSION --engines elevenlabs:scribe_v2,google:chirp_3
pod-admin transcription agent --language default --engines default   # heard like every agent
```

A janitor can be named too (feature `transcribe_for_janitor`, contract 366). It has a
recording heard with `POST /transcribe` and its own session in
`X-Transcription-Session`: by the engine the owner chose, in the janitor's languages,
and never as words said to an agent. Cut a long recording at pauses first; some
engines have only 30 seconds to answer, and the answer is text without times.

A recording of your own goes the same way, with your session and with your turn in
`X-Clarp-Turn` (`$pod_turn`, as below). It is heard in your languages and by your
engines, never by those of the chat that is open, and the Host keeps nothing of it.
Without the turn it is refused (`verified_turn_required`) where an agent works for an
organization or is kept off cloud speech.

Engines are tried in the order given; a set of languages needs Google Chirp,
ElevenLabs Scribe or an OpenRouter engine. It holds from the next clip. The
Python Host has no such command: there the owner sets it in the app's
transcription settings.

## Default and call engine lists

On Hosts with `transcription_fallbacks`, read the current choices and the
last observed problem for each engine before changing any route. Only send
audio to engines chosen by the owner. Keep the order they specify.

```bash
pod-admin transcription settings
pod-admin transcription settings --add google:gemini-transcribe-1
pod-admin transcription settings --move google:gemini-transcribe-1 --to 2
pod-admin transcription settings --problem google:gemini-transcribe-1
pod-admin transcription settings --remove google:gemini-transcribe-1
pod-admin transcription settings --engines elevenlabs:scribe_v3,google:gemini-transcribe-1
pod-admin transcription settings --call-engines google:chirp_3 --call-languages no,en
```

An empty call list removes its override. `--language` sets the Host language.
A local backup is identified by `stt.local_fallback` and `stt.effective_engine`.

## Hosted engines

A Rust Host at contract 302 or later (features `transcription_scribe_v3` and
`transcription_openrouter` in `GET /server-info`) also hears with:

- `elevenlabs:scribe_v3`: ElevenLabs Scribe v3, with the ElevenLabs key.
  `elevenlabs:scribe_v2` stays available for agents already set to it.
- `openrouter:microsoft/mai-transcribe-2.5` (best on Norwegian in the owner's
  benchmark), `openrouter:elevenlabs/scribe-v3` and
  `openrouter:mistralai/voxtral-mini-transcribe-3-1`: through OpenRouter, with
  `[openrouter].api_key` in the owner's config, `OPENROUTER_API_KEY`, or the
  OpenRouter key the Host's OpenCode agents already use. These engines detect
  the language themselves and are never told one, so they hear an agent with a
  language set such as `no,en`.

`GET /transcription-providers` lists which of them this Host can use
(`available`). Never set an engine its row marks unavailable, and never one an
older Host does not list.

## Live streaming engine

A Rust Host at contract 305 or later (feature `live_transcription_scribe_v3`
in `GET /server-info`) streams live dictation (`WS /transcribe/live`, used by
the Desktop app's live transcript) to one of two engines:

- `google:gemini-transcribe-live-1`: Gemini Transcribe Live 1, with the
  Gemini key. The default when that key is there; best on English.
- `elevenlabs:scribe_v3_live`: ElevenLabs Scribe v3 Live, with the
  ElevenLabs key. Fastest first words, as good on Norwegian, cheaper. It is
  given the chat's words as up to 100 keyterms (1,000 characters in all).

When the first engine cannot open a stream (refused key, quota, closed during
setup), the Host opens it with the other one that has a key, so a Gemini quota
outage does not stop dictation. Older Hosts stream to Gemini only.

`GET /transcription-providers` shows `live_streaming_engine` (where a stream
goes first), `live_streaming_engine_choice` (the owner's choice, empty for the
default) and `live_streaming_engines` (each with `available`). No app has a
picker for it yet. Change it only when the owner asks, and only to an engine
its row marks available:

```bash
pod_turn="${CLARP_PROVIDER_TURN:-$(cat "${CLARP_PROVIDER_TURN_FILE:-/dev/null}")}"
curl -s -H "Authorization: Bearer $CLARP_AUTH_TOKEN" -H "X-Clarp-Turn: $pod_turn" -H 'Content-Type: application/json' \
  -d '{"live_streaming_engine":"elevenlabs:scribe_v3_live"}' \
  "$CLARP_SERVER_URL/transcription-settings"
```

`""` (or `"auto"`) goes back to the default. This picks the live engine only;
recordings sent to `/transcribe` keep the engine set with
`pod-admin transcription use`.

For managed model recommendations and downloads, use the
`pod-transcription-model-installation` skill.

Only validated local artifacts are advertised as installed. Never download a
model implicitly during transcription.

Custom speech-to-text adapters use the same supported manager:

```bash
pod-admin transcription adapters list
pod-admin transcription adapters validate /path/to/adapter
pod-admin transcription adapters install /path/to/adapter
pod-admin transcription adapters test custom.example
pod-admin transcription use custom.example:model-id
```

Adapters are trusted executable code. Inspect their source, validate before
installation, and test both model discovery and transcription afterward.
Installing, replacing, selecting, or removing one requires explicit user
authorization. Never remove the active adapter; select another model first.
Credentials belong in adapter-owned configuration, never its manifest.

Read [references/custom-adapter-protocol.md](references/custom-adapter-protocol.md)
when authoring or diagnosing a custom adapter.

## Dictation vocabulary (contract 387)

Use `pod-admin vocab packs`, `terms PACK`, `profiles`, `profile PROFILE`
and `assignments` to find existing IDs. Commands below use the same
`pod-admin vocab` prefix. Packs and profiles can affect several chats.

- Create a pack with `new-pack NAME`. Use `add PACK "Name" --json '{"say_as":"pronunciation"}'`, `edit TERM --json '{"text":"new name"}'` and `remove TERM`.
- Use `edit-pack PACK --json '{"name":"Names"}'` or `drop-pack PACK`.
- Use `new-profile NAME`, `attach PROFILE PACK [--position NUMBER]`,
  `detach PROFILE PACK`, `workspace PROFILE on|off` or `drop-profile PROFILE`.
- Use `assign SESSION PROFILE` and `unassign SESSION` for a chat. Verify with
  `preview SESSION MODEL`. Inspect past results with `runs [SESSION] [--limit COUNT]`
  and `run TRACE`. Keep private recordings and their vocabulary in their own chat.
