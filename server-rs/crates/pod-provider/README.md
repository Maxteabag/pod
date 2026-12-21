# Local Pod Provider

This standalone service uses the Phase 1 manifest and hosting contracts. It does
not change the Host contract. Docker is a local development runtime. Its image,
operator and checkpoint program must be trusted. It supplies no hardware proof.
Clients retain their own attestation policy and device keys. Never enroll a key
or a trust root from discovery.

Run `pod-provider /private/config` on Linux with a private, writable directory
(mode 0700, short enough for Unix sockets), local Docker, a preloaded pinned
image and a TLS reverse proxy to 127.0.0.1:8090. Use one directory and independent
secrets for each provider. The process locks the directory. Keep it outside
source control. The following files live there.

## provider.toml

```toml
version = 1
provider_id = "local-1"
display_name = "Local development"
control_plane_url = "https://provider.example.org"
connector_catalog_url = "https://provider.example.org/v1/connectors/catalog"
billing = "user_payg"
[auth]
methods = ["passkey"]
[attestation]
mode = "amd_sev_snp"
```

GET `/.well-known/pod-provider.json` serves the validated v1 document.
For `org_managed_seat`, configure each member's org and monthly quota and
omit payment adapters. Both `user_payg` and `in_app_purchase` use verified
payment adapters. Discovery advertises client sign-in methods. In this local
phase a trusted enrollment service supplies member bearers separately.

## connectors.toml

```toml
prune = false
[[connectors]]
id = "documents"
name = "Documents"
url = "https://documents.example.org/mcp"
client_id = "public-client"
issuer = "https://identity.example.org"
scopes = ["read"]
read_only_tools = ["list"]
require_approval_for_writes = true
```

GET `/v1/connectors/catalog` returns the Apply object. A connectors.json file
with that shape also works when connectors.toml is absent.

## runtime.toml

```toml
# Replace with the local Docker image ID without its sha256 prefix.
image_sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
checkpoint = ["/usr/local/bin/drain-and-checkpoint"]
# Optional command array overrides the image command.
stripe_secret_env = "PAYMENT_WEBHOOK_SECRET"
stripe_live = false

[[members]]
user = "25815c57-6c48-4c57-9460-96f9362a9860"
pod = "local-1"
bearer_env = "MEMBER_ONE"
# org = "team"
# monthly_micros = 5000000

[storekit]
bundle_id = "org.example.app"
signing_key = "REPLACE_WITH_BASE64URL_UNPADDED_SEC1_PUBLIC_KEY"
[storekit.products]
small = 1000000
```

Use separate random values of at least 32 bytes for POD_ADMIN_TOKEN,
POD_SIGNING_KEY and each member bearer. Omit unused payment sections. Keep test
and live payments in separate installations. Use stable unique member and Pod
IDs. Do not reassign them.

- GET `/v1/billing/balance` with member bearer returns spendable micros and
  the latest 50 receipts.
- POST `/v1/billing/stripe/webhook` accepts the exact signed event body for
  a successful USD PaymentIntent, using trusted checkout metadata.user_id
  and amount_received in cents. Signatures must be within five minutes.
- POST `/v1/billing/storekit2/verify` with member bearer takes raw compact
  ES256 JWS. appAccountToken must match the enrolled user. A sandbox signing
  key alone admits Sandbox only. Production also requires storekit.apple_root
  (standard base64 DER), the three-entry x5c chain and an independently pinned
  StoreKit signing leaf key. Rotate the pin with the signer. No online revocation
  checking or refund processing is included. Validate against current signed
  production fixtures before enabling paid traffic.
- POST `/v1/billing/org-seat/allocate` with admin bearer and
  `{"user_id":"..."}` grants the configured quota once per UTC calendar
  month. Unspent quota stays in that month's account.
- Member bearer on POST `/v1/pods` provisions the enrolled Pod. POST
  `/v1/pods/{id}/wake` starts it and issues a five-minute gateway token,
  renewed every four minutes. Call wake again after restarting the provider.
  GET `/v1/pods/{id}/status` reads Docker state. POST `/v1/pods/{id}/sleep`
  drains active calls, runs the configured command with POD_DRAIN_GRACE
  in seconds and commits its stdout with vault CAS before stopping. The
  command must quiesce writers, emit only a sealed PODVAULT v1 blob and
  exit successfully. The provider checks framing only. The workload verifies
  encryption, integrity and generation on restore. DELETE `/v1/pods/{id}`
  removes compute and its network. Vault deletion is separate. Disable
  enrollment separately to prevent reprovisioning.

A separate internal bridge with isolated gateway mode blocks external routes.
No ports are published. The read-only /run/pod mount contains checkpoint
(empty on first wake), token and gateway.sock. Read the current token for
each request. The socket injects the enrolled Pod ID. Restrict the TCP
`/v1/gateway/` routes to trusted infrastructure that supplies X-Pod-Id.
Keep gateway traffic off the public reverse proxy.

## gateway.toml

Each table names a POST endpoint under `/v1/gateway/`. Available tables
are `chat/completions`, `messages`, `audio/speech`, `audio/transcriptions`
and `realtime/sessions`.

```toml
["chat/completions"]
driver = "loopback"
fixture = { input_tokens = 2, output_tokens = 1 }
limits = { input_tokens = 100, output_tokens = 50 }
rates = { input_tokens = 1, output_tokens = 2 }
margin_bps = 1000
budget_micros = 220

["realtime/sessions"]
driver = "realtime_broker"
endpoint = "https://broker.example.org/lease"
key_env = "BROKER_KEY"
model = "voice"
limits = { realtime_seconds = 60 }
rates = { realtime_seconds = 20 }
margin_bps = 0
budget_micros = 1200
```

Rates are integer USD micros per unit. Round up once after applying the
basis-point margin. The configured budget must equal the price of the
limits. Reserve the maximum before dispatch, then release unused funds
atomically. Insufficient spendable funds return 402. Ambiguous transport
failures, crashes and invalid metering leave a durable hold for operator
reconciliation. Never retry an uncertain dispatch as a fresh free request.

For HTTPS replace loopback and fixture with driver, endpoint, key_env and
the intended model. The endpoint is a complete operation URL. The HTTP
drivers select bearer auth (openai, vertex), api-key (azure_openai),
x-api-key (anthropic), xi-api-key (elevenlabs) or Token (deepgram).
Use compatible nonstreaming endpoints with server-enforced model and unit
limits. Native APIs with different payloads or missing counters need a
normalizing upstream. LLM responses need token counts in usage or
usageMetadata. Speech needs x-tts-chars, character-cost or usage.tts_chars.
Transcription forwards the raw body and needs integer usage.stt_seconds,
usage.seconds, metadata.duration or duration. No estimation is performed.

Only use a trusted realtime_broker that enforces both maximum duration and
spend on a prepaid ephemeral lease. It receives model, max_duration_seconds
and budget_micros from config alone. Its response must include the ephemeral
session (client_secret.value and a future Unix client_secret.expires_at),
max_duration_seconds equal to usage.realtime_seconds and budget_micros
equal to the charged price. Accounting is for granted seconds. An ordinary
uncapped session endpoint cannot implement this contract.

The two ignored Docker tests require local alpine:3.22 on the test VM.
They use synthetic checkpoint payloads and loopback usage. Run them with
`cargo test --locked -p pod-provider -- --ignored` where Docker and the
test process share the filesystem.
