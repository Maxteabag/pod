# Gemini Live gateway

Org defaults to `gemini-4-live` in `europe-west4` to preserve the existing
enterprise location. Before enabling Live or changing either setting, confirm
that the project can use the exact model and location on Vertex, review the
data processing requirements, and supply the corresponding USD and NOK rates.
The [Gemini API model listing](https://ai.google.dev/gemini-api/docs/models/gemini-4-live)
does not establish [Vertex availability](https://docs.cloud.google.com/gemini/platform/resources/locations).
Leave Live disabled until these checks are complete.

## Connection

Native apps use `GET /v1/live/gemini/ws` over WSS with one organization
`Authorization: Bearer …` header. Terminate TLS at a trusted edge that preserves
Upgrade and Origin. Browser origins (including null), query strings, guests and
runners are denied. Active member device and user-bound host credentials use
the same token, expiry and revocation checks as other organization routes.

The authenticated WebSocket upgrade returns the configured Gemini model
ID in `x-pod-live-model`. The value omits the project and location. A
Host can use it to label the call after setup succeeds. This header has
no effect on the selected model, account or usage charges.

Send `{"setup":{}}` first and wait for `setupComplete`. In generic sessions the gateway discards
client-supplied model and tool fields. It creates a new
[Vertex v1 WebSocket session](https://docs.cloud.google.com/gemini/platform/models/live-api/start-manage-session)
at `wss://HOST/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent`
with model `projects/PROJECT/locations/LOCATION/publishers/google/models/MODEL`,
AUDIO response, and `contextWindowCompression` with a 16,384 token trigger
and an 8,192 token sliding-window target. There is no redirect, location
fallback, client-selected project or session resumption.

Send JSON in text or UTF-8 binary messages. Use `realtimeInput.audio` for
base64 mono 16-bit little-endian 16 kHz PCM with MIME `audio/pcm;rate=16000`.
Also accepted are PCM `mediaChunks`, `audioStreamEnd`, realtime text, and
`clientContent` user text turns. Receive JSON text including model audio at
24 kHz. Generic sessions exclude tools. Video, additional setups and provider context updates are
unsupported. Both frame and reassembled message limits are 1 MiB per direction.
The initial setup and dial have ten seconds together. The upstream setup
acknowledgment has ten seconds. The overall timer starts at client upgrade,
covers idle time and backpressure, and never resets on activity. Either peer
disconnecting, error, denial, malformed usage or expiry ends the session.
Close handshakes have a 250 ms grace period.

### Oracle sessions

A Host can opt into Oracle with a first frame resembling this one.

```json
{"setup":{"podOracle":{"version":1,"instructions":"Speak briefly."}}}
```

The instructions carry the Host's approved session context, up to 32,768 UTF-8 bytes.
This sends that context to the configured Vertex model. The proxy enables input
and output transcription and supplies only the `delegate_to_agent` function.
The Host must see `podOracleReady: 1` alongside `setupComplete` before
using that function. The proxy permits one reply per outstanding call ID,
at most 16 outstanding requests and 65,536 UTF-8 bytes of result text per reply.
Cancellation removes the outstanding ID. The proxy never invokes a tool itself.
The Host remains responsible for authorization and approval of any action.
Context, tool messages and audio use the same metered session.

## Operator configuration

The gateway requires valid `POD_ORG_LIVE_GEMINI` JSON at router construction
and permission from the organization usage service. Set the following optional
environment variables on the Org server, outside the JSON.

- `POD_LIVE_GEMINI_MODEL` overrides `VERTEX_LIVE_MODEL`. If both are absent,
  the model is `gemini-4-live`. Supply a bare Gemini model ID.
- `POD_LIVE_VERTEX_LOCATION` overrides `VERTEX_LOCATION`. If both are absent,
  the location is `europe-west4`. For an EU deployment, set the Live variable
  explicitly to `europe-west4` or `eu` so a general Vertex setting cannot
  change the destination. Choose `global` only where global routing is allowed.

The [Vertex location](https://docs.cloud.google.com/gemini/platform/resources/locations)
determines both the model resource and the WebSocket host. The global host is
`aiplatform.googleapis.com`. A region such as `europe-west4` uses
`europe-west4-aiplatform.googleapis.com`. Multi-regions `eu` and `us` use
`aiplatform.eu.rep.googleapis.com` and `aiplatform.us.rep.googleapis.com`.
Empty or malformed settings disable Live. No URL override, model fallback
or retry in another location is permitted.

The `POD_ORG_LIVE_GEMINI` object requires these keys.

- `project` is the Google Cloud project ID, 6–30 lowercase ASCII letters,
  digits or hyphens, first character a letter, last character alphanumeric.
- `max_seconds` is a positive integer session limit.
- `token_file` is an absolute path to a private regular file containing only
  a short-lived OAuth access token, optionally newline terminated, up to 8 KiB.
  Provision a least-privilege identity with Vertex prediction access. Refresh
  atomically in an operator-controlled directory, mode 0600 or 0400 on Unix.
  Each upgrade rereads the file. Rotate before expiry. The gateway never mints
  credentials. Disable HTTP header, frame, body and protocol trace logging on
  all intermediaries and in the process.
- `prices` contains separate objects `usd` and `nok`. Each must specify all
  six unsigned integer rates `input_text`, `input_audio`, `output_text`,
  `output_audio`, `cached_text`, `cached_audio`, in **millionths of the named
  currency per million tokens**. Only explicit cached rates may be zero.
  Supply the contracted rates and approved currency conversion independently.
  There is no price lookup, exchange-rate default or client cost override.

## Accounting boundaries

Google's [Live reference](https://docs.cloud.google.com/gemini-enterprise-agent-platform/reference/models/live-api)
describes session usage. Its [billing guidance](https://docs.cloud.google.com/gemini/platform/models/live-api/best-practices)
and [pricing details](https://cloud.google.com/gemini-enterprise-agent-platform/generative-ai/pricing)
charge the active context again on each turn. The gateway reads top-level
`usageMetadata` or `usage_metadata` on every provider data message, including
standalone reports. Within a turn each cumulative counter advances only above
its previous high. A new model turn or input transcription after turn completion
starts new counters. A distinct subsequent complete report also starts a turn.
Consecutive identical final reports with no intervening turn evidence are
indistinguishable from replays and count once.

Input units include cached units. Cached tokens replace corresponding ordinary
input in the cost calculation. AUDIO and TEXT are priced separately, including
response or candidates details. Explicit thought tokens use the text output
rate. Missing modality splits, ambiguous mixed cache, retrospective cache
reclassification, integer overflow and unsupported modalities fail closed.
Microcurrency is rounded upward once across the session with fractional credit
carried forward. Each positive unit delta gets a server session UUID and sequence
number as its idempotency key.

The ledger checks before upgrade and dial, before setup and application sends,
and periodically during idle sessions. It records reported usage before
forwarding, including the event that reaches or crosses a hard cap. Before
dial, the relay [reserves the hard balance](usage.md#provider-reservations-and-settlement)
for the session. A competing session closes before dial. A single provider
increment can still exceed the remaining balance.
Disconnects before metadata arrives, missing reports and failed ledger writes
cannot be reconciled from this socket. Reconcile against provider billing.
The loopback tests exercise a simulated Vertex peer. They do not establish
provider availability, invoice accuracy, data residency or device behavior.

## Verify a paired Host with the real proxy

The additional Linux test `signed_host_oracle_round_trip` needs a matching
Rust Host and shim. It is separate from the portable test suite. Build
`org-server` as a library test with `test --locked -p org-server --lib --no-run`
on the build VM and take the executable path from the result. Place
`clarp-shim` beside `clarp-host`. Supply a local, trusted Linux image with
`/usr/bin/python3`, `/usr/bin/env` and a compatible libc. From the repository
root on that VM, run the following with the three values set.

```sh
server-rs/tools/tests/run-managed-oracle-pair "$ORG_TEST_BIN" "$HOST_BIN" "$LAB_IMAGE"
```

The container has only loopback networking. It creates a fresh Org, configures
a managed profile, enrolls an individual Host and checks the signed policy.
A temporary paired device sends 24 kHz PCM through Oracle. The simulated
Vertex peer checks the 16 kHz input, configured model, tool and compression
settings. The device must receive 2,880 matching samples and both transcripts.
The test then checks the member's modality charges and proves a hard limit
prevents another upstream connection. Only the test binary can substitute
the Vertex peer. No paid session is started.
