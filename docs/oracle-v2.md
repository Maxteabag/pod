# Oracle v2 beta

The Rust Host advertises the personal Oracle call in the `v2` object of
`/oracle/status`. The classic top-level call is unavailable on this Host,
even though its model and voice names are present. Check `v2.available`
and connect to `/oracle/v2` with full-device authentication. Existing
apps can use the same socket and 24 kHz mono PCM16 frames.

Personal Oracle calls require an OpenAI key on the Host. With the OpenAI
provider, the default is the Host's configured GPT-Live model
(`[openai] live_model`, default `gpt-live-1.2`, with `gpt-live-1.1` and
`gpt-live-1` available as owner overrides) and Marin. The owner can opt in to
a separate Realtime protocol below. See the [OpenAI audio client contract](protocol.md#oracle-openai-gpt-live-audio)
for model discovery, session capabilities, and WebRTC availability.
The Host owns the router. A phone can send bounded audio, interruption,
preferences and close. It cannot change the model, tools or instructions through
the call socket or submit arbitrary tool results.

The Host groups actual input/output transcript fragments into readable context,
checks for newer user speech before applying a backend answer, and dispatches
through existing owner-scoped Oracle work records. Only work admitted by this
voice session is automatically considered for announcements. Stop ends voice,
not already admitted agent work. Explicit cancellation uses the existing agent
stop path. Keys remain on the Host.

The new native audio path uses the existing audio capture/playback adapter.
`oracle_v2.quiet` asks the client to drain buffered playback. The native
client waits for its queue to drain before changing its speaking state.
The hint cannot establish that a task finished or anyone heard the reply.
No durable delivery acknowledgement is manufactured from that event.

This is an explicit comparison beta. Lab runs found ambiguous identifiers,
unwanted narration and a remaining window in which a correction can arrive
before backend delegation and an older finding can be announced. The conservative
input/output quiet gate reduces timing pressure but is not a proven complete
solution. Provider/controlled-audio tests are separate from microphone,
Bluetooth, vehicle and physical playback verification.

## An agent behind the voice

With `oracle_agent_mind` (contract 311), a call can name
`delegation_strategy: "agent_mind"` and one of the user's agents as
`oracle_session`. It is an opt-in trial: a call that names `operator`,
`direct_contact` or nothing is held as before. It needs the personal OpenAI
GPT-Live 1.2 voice and an agent whose words may go to a cloud voice. Any other
call of this kind is refused, never held another way. `v2` of
`GET /oracle/status` carries `agent_mind: true` and `voice_usd_per_minute`
where it can be made. The voice bills the owner's OpenAI key by the minute for
as long as the call is open; what the agent uses comes on top, on its own plan.

GPT-Live answers at once and keeps the user company. The agent is the same one
the user writes with: its own conversation, model, tools and files.

- About 0.8 seconds after the last word of the transcript, the user's words go
  to the agent as a message of theirs, which their chat shows. Text typed into
  the call goes the same way. The message takes over a turn that runs, as in a
  [fluid call](protocol.md#fluid-calls-call_mode-and-heard_playback-feature-fluid_call_mode-rust-host-contract-310).
- With them the agent's tool alone is told what the voice said since the
  user's last words, where the user spoke over it, what the agent wrote and
  gave to the voice, whether its work was stopped there, and earlier words it
  had not begun to answer.
- Every finished text of the agent goes to the voice at once and whole, as
  commentary. The exact text `SILENT` is the agent's way to say nothing more,
  and is not passed on. What the agent writes in turns nobody spoke for (a
  background job that ended) goes to the voice too; what it writes to other
  agents does not.
- The voice is told when the agent is done, failed, or never got the words.

What to say, repeat, drop or look up is left to the two models. The Host asks
no router, relays nothing in parts and holds nothing back for a quiet moment;
it does not announce other agents' decisions or results in such a call. The
[voice timeline](voice-tracing.md#an-agent-behind-the-voice) keeps what the
agent was asked and what it wrote.

## Managed Gemini model reporting

With `oracle_managed_model_receipt` (contract 252), the managed picker
identifies the `gemini` family. The gateway selects the model for each
connection. After successful setup, `session.started.session.model`
reports the configured ID from the authenticated gateway upgrade.
An older gateway or an ambiguous label leaves the value at `gemini`.
A missing model label cannot cause another dial or switch the account.
Personal Gemini calls still use the owner’s selected model.

## Personal OpenAI Realtime

On a Host with `oracle_openai_realtime` (contract 252), setting
`openai_model = "gpt-realtime-2.1"` in `[oracle]` opts the personal OpenAI
provider into the [Realtime API](https://developers.openai.com/api/docs/guides/realtime-conversations)
for the next Oracle v2 call. API fees apply when connected. Leave that field
absent for GPT-Live. This setting does not change the Live model for agent
calls, enable the classic endpoint or override a managed provider.

The Host dials the Realtime WebSocket using its key. A full setup exchange
with confirmed model and voice precedes `session.started`. The personal
adapter speaks 24 kHz PCM, uses semantic voice activity detection and sends
the existing relay events to the phone. A refused setup cannot start a second
call on another model. A person speaking over the reply can interrupt it.
The phone clears pending output and the adapter discards the cancelled tail.
For this opt-in connection the Host asks [GPT-Transcribe](https://developers.openai.com/api/docs/guides/realtime-transcription)
to transcribe committed audio. A configured language hint is sent as
a one-element [languages list](https://developers.openai.com/api/docs/guides/speech-to-text).
Automatic language detection leaves the list unset. The provider may
return more than one language code with the transcript. Routing matches
the committed item ID, independent of language and transcript arrival order.

The current phone contract does not report a sample-accurate played
duration. An interrupt cannot reconstruct exactly what the listener heard.

A tap-to-talk client may send `{"type":"oracle_v2.input_ended"}` on an
explicit Done press on that socket. The Host consumes this hint for personal
OpenAI Realtime only. It requires a provider speech start, at least 100 ms of
pending PCM and no observed speech stop before asking for a commit. This
lets a speaker close the microphone immediately after the last word.
An ordinary mute, a route change and a gap in packet delivery do not signal
Done. The Host still waits for the provider's committed item and final
transcript before considering any handoff. A press cannot inject an item ID,
instruction or tool. Older phones rely on the provider detecting silence.

When the user hangs up, or the phone is lost, what they were saying is kept
with the talk. The Host commits an utterance that is still open and waits for
the transcripts of what was committed, for 3 s at most. Where the provider has
not said that it heard anybody in the last sound, it is given 0.6 s to. Then
`session.closed` follows. With nothing due it follows at once. Such words are
history: no answer is asked for and nothing is routed from them.

An accepted user transcript and its routing request must belong to the same
committed speech item. Another onset or a hold retires the previous item
before the new transcript arrives. An old result may remain in history but
cannot issue more work. If a transcript fails or an earlier clause is
missing, both operator and direct calls ask the speaker to restate the
whole request. The repeat question runs without tools. A completed
response must have supplied audible PCM to the relay. A silent completed or incomplete question
gets one tool-free retry before the adapter reports failure. An audible
fragment of a question cannot settle the request. This check cannot
establish that the listener heard the question. A new utterance cannot
undo work that was already handed off.
A new socket retains earlier Realtime words as history only. The function
output distinguishes admission of a request from completion of that work.

Handoff discards the pending microphone input. A rollback waits for all
outstanding buffer clears and a fresh microphone onset. If an earlier Done
is still unresolved, a reassigned item ID could belong to either turn.
Only an attributable receipt can release the new request. An ambiguous
receipt can mean losing the turn and reconnecting when the original
commit wait expires. Even a first onset with no committed ID can delay
an automatic result behind a cue. The Host waits for the answer, any tool
continuation and cancellation to settle before writing that result. A
speech stop crossing Done can also produce a late second receipt when
the first receipt arrived before the hold.

A blocked provider transition, such as an unacknowledged clear or
cancellation, has the same 20 s timeout as setup. Idle listening has
no such timer. An active answer has a separate 20 s inactivity budget
renewed by accepted audio or transcript output from that answer. The Host closes a stalled socket without repeating commands. Repeated
audio events carrying the same provider event ID play only once per response.
Two packets with equal samples and different IDs both play.

When replaying a reply on this transport, a phone can add an optional
UUID `interrupt_id` to `oracle_v2.interrupt`. The Host emits playback flush
and quiet before returning the same ID in `oracle_v2.interrupt_ack`. Only
that receipt identifies which interrupt completed. It does not acknowledge
that any words were heard. The tag stays on the phone-to-Host connection.
Untagged interrupts keep their original behavior.

The model on the active connection is the one named in `session.started`.
The top-level legacy model in `/oracle/status` and a generic OpenAI selection
do not identify the active protocol. The replay tests use a loopback provider
with synthetic microphone frames and scripted acknowledgements. They do
not exercise an external account, verify live model access or measure fees.

## OpenAI WebRTC and camera

With `oracle_openai_live_video` (contract 265), a personal Host with GPT-Live
1.2 selected and an OpenAI key advertises WebRTC and H.264 camera support in
`/oracle/v2/capability` and the v2 profiles in `/oracle/status`. The phone
exchanges SDP with the Host and sends its media directly to OpenAI. The Host's
sideband handles the same Oracle conversation, thread history, work and
delegation flow as its WebSocket. Authenticated status polls keep the call alive.
On close, the Host waits briefly for final usage and releases the sideband.
See [the WebRTC wire contract](protocol.md#oracle-openai-gpt-live-webrtc).

## Historical WebRTC standby

The retired Python Host supported standby on API-key WebRTC calls
(`POST /oracle/v2/calls`). This historical standby configuration was specific to that Host.
On the Python Host, `[openai] live_idle_timeout_s = 0` was the default.
A value from 5 to 60 sent `session.wake_policy {type: speech}` and `session.idle_timeout_s`; the
provider then pauses the session after that many idle seconds and the app gets
`oracle_v2.standby {active: true}` (and `{active: false}` on waking, see
docs/protocol.md). The Host's own idle close is unchanged: 180 s after the last
audible input, output or transcript it closes the session (`oracle_v2.idle`). So
standby pays the standby rate ($0.02 a minute) from the timeout to 180 s, then
the Host closes. No WebSocket path and no agent Live call sends standby.
`oracle_v2.standby` and the usage's `active_seconds`/`paused_seconds` came with
Host contract 110.

Measured on real calls (gpt-live-1.1, wake on speech, idle 20 s; issue 473,
https://github.com/Maxteabag/clarp/issues/473#issuecomment-7043365799):

- Before any speech the session sleeps: nothing is spoken and no event comes.
- The first wake sends no `session.resumed`, so the app gets no
  `oracle_v2.standby {active: false}` for it. It got no `{active: true}` before
  it either, so its state stays right.
- After the idle time `session.paused` arrives. A later wake by speech sends
  `session.resumed`.
- A result the Host appends while the session is paused
  (`session.commentary.append`, `session.instructions.append`) does not wake it,
  is not acknowledged and is not spoken. It is spoken at the user's next speech.
  So with standby on, an agent result is not heard at once: it waits for the
  user to speak.
- The provider refuses standby on a WebSocket `session.start`:
  `invalid_request_error`, code `unknown_parameter`, param `session.wake_policy`
  ("Unknown parameter: 'session.wake_policy'."). Nothing was billed.
- Usage at close reports both parts: 73 s active and 15 s paused, 88 s in all,
  priced by the Host as active and standby time.

Cost and limits of the WebRTC path: the provider bills a WebRTC create for at
least 15 seconds, credited against the duration once the session runs, so a call
shorter than that, or a create whose sideband never attaches, costs 15 s that
the Host's usage estimate does not show. The provider cuts a connected call at
2 hours, and one still ringing at 3 minutes.

## Connection lifecycle

The phone owns the session's lifetime; the Host owns one session per device
credential. Both sides are built so that a dropped socket is a short gap, not a
dead session that needs a tap:

- **Reconnect is automatic.** When the socket fails, the Host reports the
  upstream gone, or the upstream session ends, the native client reconnects
  with backoff (0.5 s doubling to 10 s) and keeps the microphone running. Only
  conditions a person must change end the session: credentials (401/403),
  Oracle not configured on the Host (503), microphone permission, or Stop.
- **Same-device reconnects supersede a stale session.** `/oracle/v2` claims
  ownership with a per-session token. A second connection from the same device
  while a live v2 session still holds the claim means the first is stale (a
  dead cellular path, a suspended app), so the Host tells that session to stop
  and waits up to three seconds for its release instead of answering 409. A
  release only frees the claim its own token made, so a late teardown can never
  clear a newer session. A classic-proxy session has no stop hook and is left
  alone.
- **Dead clients are noticed in seconds.** After the upgrade the client socket
  has a 30 s timeout on reads and writes. The phone streams microphone audio
  continuously and sends WebSocket pings every 5 s while its audio is paused,
  so a silent client is gone and its claim is released, and a blocked write to
  a dead peer cannot pin the session until TCP gives up.
- **System audio interruptions pause, not stop.** A call, Siri or another
  app's speech pauses the phone's audio engine; the socket stays open and the
  session resumes when the interruption ends. Route changes (Bluetooth
  connect/disconnect, CarPlay) rebuild the audio engine in place.

On personal Gemini connections the phone waits for `session.started` before
sending PCM. The Host ignores early microphone packets until the provider
confirms [setup](https://aistudio.google.com/api-reference/live).
When a personal Gemini microphone feed pauses for more than a second, the
Host sends one `audioStreamEnd` to flush the last syllable through automatic
activity detection. The next audio packet reopens the stream. This measures
a gap in incoming packets, so a network stall can also close a stream.
The managed transport keeps its existing explicit input-end handling.

On a personal Gemini call, a new acoustic start or an audible packet
returning after a quiet gap during a pending function can mean a correction.
The Host observes 16 kHz evidence on a copy of the admitted samples and
forwards the original 24 kHz signal. It keeps the stream-end timer running
through a pending action. It gives a late syllable two quiet intervals for
the final words to arrive, up to 20 seconds if activity continues. If no
words arrive, the Host requests the full statement again. It cannot infer
who spoke from the signal or guarantee the order of provider transcripts.
A partial transcript accounts for samples already observed. Later voiced
frames in the same burst renew the wait even without a second onset. A
receipt from a superseded request cannot consume the new request's wait.

Interruption retires queued words and proposed work on the input side.
Quiet pre-roll still reaches the provider. After a cut, silent packets and
an end marker alone cannot restore transcript authority. The Host waits
for audible PCM or, on the managed path, explicit new text. Road noise
can also be audible. This check cannot identify a delayed, unlabelled
transcript once new audio has arrived.

The managed gateway also fences queued text, audio and explicit end markers
on a handoff. It ends an open audio stream at the cut and clears the
resampler history. When the call stays open, an interrupted or held
function can still occupy a pending slot on the gateway. After checking
for cancellations the Host answers those IDs with an empty result. A
retired ID cannot authorize another request or credit a result as read.
The Host rechecks the managed lease and the cloud speech permissions of
the contact and each result author, including after a blocked phone cue.
A managed call can resume a thread that previously used a personal provider.
If a linked result is no longer allowed or has no verifiable owner, the
managed setup omits that result and any assistant history that could quote
it. The local transcript and permitted work stay available. A withheld
result does not advance the read cursor. A later permission change cannot
recall material already handed to the provider.

A handoff hold retires input authority. The old reply can still play.
On rollback after microphone audio has reached a personal Gemini socket,
the Host keeps the phone connection and the same call. It establishes
a fresh provider connection with the configured model and voice before
forwarding new microphone audio. The provider documents that
[input transcription can arrive out of order](https://aistudio.google.com/api-reference/live).
A silent packet or a turn-complete signal cannot associate old words
with the new microphone. Already readable playback and usage are processed
while input remains held. The fresh setup excludes the previous resumption
handle and carries a bounded excerpt of this call as reference data.
Private model state is lost. Reconnection can add setup time and normal
provider charges. If setup fails the connection ends without replaying
microphone bytes. A hold before any audio needs no extra connection.

Output audio is forwarded while audible and for up to 1.2 seconds afterward.
Normally the Host sends `oracle_v2.quiet` on the first tick after 1.5 seconds of
silence. With `oracle_gemini_playback_drain` (contract 252), Gemini generation
completion or a final turn boundary drains pending audio earlier, once per
batch. An interruption discards queued playback. Routing keeps its own silence
timer. The iOS 24 kHz player can start a completed short reply below its usual
240 ms pre-roll.

A readout advances the saved position only when the Host successfully
writes the frame containing the result text. A phone cue, a buffered
function result and a neutral function closure leave it pending. A hold,
interruption or correction can cancel the pending read while the cue
is queued. A failure of a later frame, such as the request to speak,
does not undo a successful text write. This checkpoint cannot confirm
provider acceptance or what the listener heard. A failed write after
bytes leave the Host or a failed save can leave delivery uncertain.

The Rust protocol tests cover authentication, overlapping transcripts,
late cancellation, queueing, deadlines, call replacement and recovery.
The Host socket tests use local stand-ins for external services. The
offline lab under `server-rs/tools/voice-lab` also exercises PCM through
the protocol adapter. Paid provider verification remains separate.

## Saved contact and conversation ownership

Choosing a contact saves both the exact session and the agent that owns
it. Another agent can use the same display name without changing that
choice. If the session has changed hands, a reconnect cannot send new
speech to the replacement or pass on the previous conversation. Reading
the contact returns the stale session once and clears the obsolete choice.
Select the intended agent before trying that contact again. A new choice
can begin with a separate history. An older choice saved without an agent
identifier may need reselection when the Host has a deletion record for
that session.

A direct call retains the selected identity from setup through delivery.
When an acknowledgement falls inside a spoken correction, the Host keeps
the pending words together or asks for the request again if it cannot
establish which words belong to it. Closing the call retires queued
actions even while the provider is still acknowledging the close.
Work an agent has already received can continue.

## Talking to an agent directly

Putting the user through to an agent is a Host capability, not something the
Host infers from speech. `POST /oracle/connect`, or `clarp-admin oracle
connect <agent|oracle>` (managed skill `clarp-oracle-contact`), hands the
call to always-on hands-free with that agent's own Clarp session and TTS
voice; the agent, or the user opening Oracle again, brings them back. Any
Clarp agent decides for itself when to do it; in direct-to-primary mode the
request simply reaches the primary like any other turn. The wire contract,
with its phases, acknowledgements and fencing, is
[oracle-handoff.md](oracle-handoff.md).

The Host never pattern-matches what the user or Oracle said, and never tells
Oracle what to say. GPT-Live handles turn-taking, interruptions, repetition,
language and tone. Where the Host must tell Oracle a fact (a handoff failed,
the user is back from an agent), it sends one neutral data item and Oracle
phrases it.

### Sound cues (earcons)

The Host plays short cues on the phone (`server/lib/oracle_earcons.py`):
24 kHz mono PCM16 sine tones, 120–400 ms, peaking near −18 dBFS, generated in
Python and cached, no audio files. Every cue is fired by a Host event, never
by text.

| Cue | Sound | When |
|---|---|---|
| `connected` | bright chime pitched per agent | a handoff to that agent was offered |
| `back_to_oracle` | falling two-note chime | the user is back with Oracle after a handoff |
| `switch_failed` | low double tone | a handoff did not happen |
| `handed_off` | very soft tick | work was admitted by an agent |
| `result` | soft bell | an agent's result is about to be relayed |

Each cue goes down as `oracle_v2.cue {name, agent?}` followed by its audio as
a `session.output_audio.delta`, which every client already plays; a future
client can render or replace the cue and drop that audio. A cue waits until
Oracle's audio has been silent for 0.6 s, so it never lands inside a reply,
and is followed by `oracle_v2.quiet` when no speech drain is pending. `[oracle]
earcons = false` in config.toml turns them off for the Host;
`oracle_v2.preferences {earcons: true|false}` turns them off for one call and
the receipt carries the applied `earcons`. Old clients ignore `oracle_v2.cue`
but do hear the cue.
