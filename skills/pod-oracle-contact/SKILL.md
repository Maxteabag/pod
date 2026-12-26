---
name: pod-oracle-contact
description: Put the user's live Oracle voice call through to a Pod agent (they then talk to that agent hands-free in its own voice), or hand them back to Oracle. Use when the user, in an Oracle call, asks to talk to an agent directly, or asks to go back to Oracle.
---

# Putting an Oracle call through

> **Availability:** Oracle endpoints and `pod-admin oracle` commands are available when `GET /server-info`'s `modules` lists `oracle`.

In an Oracle voice call the user may ask to talk to an agent directly: "put
me through to Mike", "let me talk to Lena myself". You decide whether that is
what they mean; nothing on the Host guesses from their words. Asking an agent
to *do* something ("ask Mike to check the deploy") is ordinary work, not a
put-through.

```bash
pod-admin oracle connect <session-or-name>   # put the user through
pod-admin oracle connect oracle              # hand them back to Oracle
```

Resolve who they mean first (`pod-admin sessions`, or the roster you
already have). A session id always works. A persona name only matches the
contacts the app shows; a name that is unknown or matches more than one
contact returns an error, so use the session id when in doubt.

What happens: the phone leaves Oracle and starts hands-free with that agent.
The user's speech arrives in that agent's session as ordinary user messages,
and its replies are spoken in its own voice. The command waits for the phone
(up to about a minute) and prints the handoff record.

- `"ok": true`, `"state": "active"`: they are through; the conversation now
  continues in that agent's session.
- An error (`no live Oracle call`, `unknown agent`, `ambiguous agent`,
  `handoff_unsupported` for an app that cannot take a handoff, or a handoff
  that `failed` or `broke`): nothing changed, or the record says what did.
  Tell the user plainly in your own words.

When you are the agent the user was put through to and they want Oracle back,
run `pod-admin oracle connect oracle`. The user can also go back on their
own by opening Oracle in the app.

The wire contract is `docs/oracle-handoff.md` in the Pod repository.

Oracle Live calls on a Host advertising `oracle_eleven_realtime` can use Eleven
Realtime v1 Mini or v1 Max. The user selects the model in Oracle settings on a
supporting app. The Host offers it when its owner enables `eleven_realtime_enabled`
under `[oracle]` and the existing ElevenLabs key is present. The choice applies
to the next call and uses the existing Oracle contact and routing.

When the Host advertises `oracle_eleven_norwegian_transcription` (or `oracle_eleven_realtime`), an app with an explicit spoken-language selection can add `transcription_language=<lang>` (any ISO 639-1 / BCP-47 language code, e.g. `no`, `en`, `es`, `de`) to that call’s `/oracle/v2` socket URL. Omit it for automatic language detection.

On a Host advertising `oracle_openai_live_model` (contract 264), the personal
OpenAI picker reports the owner's GPT-Live model in
`GET /oracle/voice-provider?provider_models=1` as `openai.model`. The default
is `gpt-live-1.2`. The owner can choose `gpt-live-1` or `gpt-live-1.1` with
`[openai] live_model`. Use `/oracle/v2` or `/oracle/realtime` for OpenAI audio.
GPT-Live reports `session.video: false` on both. The Rust Host's Oracle video
path uses supported Gemini Live models.

With `oracle_openai_live_video` (contract 265), a personal Host using
GPT-Live 1.2 advertises `webrtc: true` and `video: true` in the Oracle v2
capability. A compatible iOS client can negotiate microphone audio and a
send-only H.264 camera track in its initial WebRTC offer. Camera sharing
requires a video-capable client and a receiving SDP answer. The Oracle
WebSocket remains available for audio calls.

On a Host advertising `oracle_openai_realtime` (contract 252), a personal
OpenAI call on the Oracle v2 socket can use GPT-Realtime 2.1 when its owner
sets `openai_model = "gpt-realtime-2.1"` in `[oracle]`. This is opt-in and
can incur API charges. Check `/oracle/status` for `v2.available` and
`v2.model`, then check the model in the socket's `session.started` before
attributing results. A provider name alone is insufficient. The older
top-level status model may still be present while its transport is disabled.
Leave the owner's choice in place unless they ask to change it. Updated iOS
clients can signal an explicit Done with `oracle_v2.input_ended`. That event
cannot confirm that speech became a task or that anyone heard a reply.
The optional `oracle_v2.interrupt_ack` identifies a matching local interrupt
for playback replay only. It cannot acknowledge any task or spoken output.

On a Host advertising `oracle_managed_model_receipt` (contract 252), the
managed picker reports the Gemini family. For a confirmed managed call,
read `session.started.session.model` to identify the gateway’s configured
model. A value of `gemini` means the exact version is unknown. Never infer
a version from the provider name or change the billing source to test it.

On a Host advertising `oracle_gemini_playback_drain` (contract 252), Gemini
completion can release short buffered replies on iOS. Never use a quiet hint
as proof of delivery, handoff or task completion. Check the actual receipt.
For contact voices on `tts_google_chirp_locales` Hosts, the built-in Google
catalogue lists English and Norwegian Chirp IDs separately. Keep the exact
locale and ID returned by the chosen Host. Older catalogues may omit a saved
English ID, so preserve it unless the user explicitly chooses a replacement.

With `oracle_handoff_resume_receipt` (contract 252), `inherited_pause`
on a failed offer means that a previous handoff already paused the same
call. Only the phone that owns that pause can confirm capture recovery.
Never send that acknowledgement for it or infer recovery from a failed
offer. The iOS handoff integration remains disabled.

On Hosts advertising `oracle_gemini_models` (contract 260), personal Gemini
calls can use Gemini 4 Live, Gemini Live 1, or Gemini Live Duplex 1 (Beta).
`GET /oracle/voice-provider?provider_models=1` lists the available choices.
The Desktop Oracle call voice picker can set the Host's choice for new calls.
`PUT /oracle/voice-provider` accepts `{"provider":"gemini","model":"gemini-live-1"}`
or another model listed under `gemini.models`. Omitting `model` preserves the
saved Gemini choice. Managed Gemini keeps the model set by its gateway.

With `oracle_live_video` (contract 260), a compatible Oracle caller may send
`session.input_video.append` on `/oracle/v2` (also `/oracle/realtime`) after
`session.started.session.video` is true. Send a base64 JPEG in `image` at up
to one frame per second. `mime_type` defaults to `image/jpeg`. Duplex calls
also advertise `session.started.session.duplex` and can hear the user while
speaking. Desktop provides the picker. Camera input requires an Oracle
calling client that captures and sends frames.

On Hosts advertising `oracle_transcript_history` (contract 308), `GET
/oracle/transcript` returns the saved Oracle conversations of the device that
asks, with `thread_id` for one of them. A device sees only its own threads, so
an agent's token does not read the user's phone conversations.

On Hosts advertising `oracle_muse_voice` (contract 262), personal Oracle calls
can use Muse Realtime Voice. The Host owner supplies a Meta Model API key under
`[muse] api_key` in the Host's config.toml or through `META_API_KEY` in its
environment. Meta’s `MODEL_API_KEY` is also accepted. The Desktop action
**Set Meta API key from clipboard** is available on personal Hosts with a
speech configuration file. Oracle keeps its existing OpenAI routing key requirement. The
Desktop Oracle call voice picker selects Muse for new calls and has a separate
Muse voice picker. Use `GET /oracle/voice-provider?provider_models=1` and read
`muse.model`, `muse.models`, `muse.voice`, and `muse.voices` when the Host
offers `muse` in `available`. Select with
`PUT /oracle/voice-provider?provider_models=1` and
`{"provider":"muse","model":"muse-realtime-voice-1.0","voice":"jade"}`.
Omitting the voice preserves its saved selection. The choice applies to the
next call. Check `session.started.session.model` and `session.started.session.voice`
for the active call. Muse uses speech input and does not advertise a typed turn
or video capability. Meta lists 11 supported languages, including English and
German. Billing is per connected second at USD 0.02 per minute.

With `oracle_openai_live_1_2_pack` (Host contract 266), iOS client
contract 130 can prepare and refresh a WebRTC ticket, attach its Oracle
sideband after connection, or fork a finalized stored call. Read
`GET /oracle/v2/capability` before choosing those paths. The negotiated
data channel ID goes in `dcid` on the offer. Standby is opt-in. The client
can observe `session.paused` and `session.resumed` through call status.

The modern voice picker lists the OpenAI voices, speech eagerness, standby
timeout and threshold, and whether OpenAI session storage is enabled.
Leave those preferences unchanged unless the user asks. Storage is off by
default. When enabled, the capability can report a finalized recording for
the authenticated owner. If the recording is unavailable, the client can
open a fresh call. Older iOS clients can keep using the existing call paths.
