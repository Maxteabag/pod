# Unified Pod Provider Blueprint (Phase 2–5)

Official Pod (`cloud.pod.app`), ACME Pod (`pod.acme.example`), and any future
organization or private cloud run **the exact same open-closed entity**: a
**Pod Provider** (`pod-provider`). Neither `clarp-e2e`, `clarp-host`, nor the
iOS and Desktop apps contain brand-specific branches (`if acme` / `if official`).
All provider differences are declarative configuration.

See [cloud-agnostic-e2e.md](cloud-agnostic-e2e.md) for the Phase 1
cryptographic primitives (`AttestationProofBundle`, `AttestationPolicy`,
`DeviceWrappedVaultKey`, `PodProviderManifest`, `PodRuntime`, and `VaultStore`).

---

## 1. Discovery Contract (`/.well-known/pod-provider.json`)

Every Provider serves a validated `PodProviderManifest` (v1) declaring:

- `provider_id` & `display_name`: opaque canonical identity (never a brand enum).
- `control_plane_url`: strict HTTPS origin for provisioning, wake/sleep, ledger,
  and gateway endpoints.
- `auth`: generic authentication descriptor (Apple / Google / Passkey or OIDC
  SSO with paired `issuer` and public `client_id`).
- `billing`: `user_payg`, `in_app_purchase`, or `org_managed_seat`. Clients
  automatically hide paywalls and top-up controls when `org_managed_seat` is
  active.
- `attestation`: advertised attestation mode and optional transparency log URL.
  **Discovery metadata only** — never a trust anchor. Clients independently pin
  and verify hardware attestation roots via `AttestationPolicy`.
- `connector_catalog_url`: optional HTTPS URL serving declarative
  `connectors.toml` defaults for the Provider.

Users may run multiple Provider Pods side by side in the same app (e.g.,
personal Official Pod + ACME work Pod) with strict cryptographic separation of
Host IDs, vault aliases, and `DeviceWrappedVaultKey` roots.

---

## 2. Confidential Gateway (`gateway.toml`)

Master AI, Voice, and Realtime API keys live **only** inside the Provider's
Confidential Gateway — never inside user Pods. Each running Pod receives a
short-lived, per-user, budget-capped Gateway bearer token.

### Fixed Internal API (Closed for Modification)
- LLM inference: OpenAI-compatible (`/v1/chat/completions`, `/v1/responses`) and
  Anthropic-compatible (`/v1/messages`) routes.
- Voice: TTS (`/v1/audio/speech`) and STT (`/v1/audio/transcriptions`).
- Oracle Realtime: ephemeral session minting (`/v1/realtime/sessions`) with hard
  duration and dollar ceilings.

### Pluggable Upstream Drivers (Open by Config)
`gateway.toml` maps logical model/voice tiers (`pod-fast`, `pod-pro`, `tts`,
`stt`, `oracle-realtime`) to upstream drivers (`vertex`, `azure_openai`,
`openai`, `anthropic`, `elevenlabs`, `deepgram`, `cartesia`, or self-hosted
open-weight audio) backed by Provider-local secrets:

- **Official Pod:** routes to commercial Vertex AI / OpenAI / voice pools and
  debits the user's PAYG credit ledger.
- **ACME Pod:** routes to ACME's Azure OpenAI / Vertex EU / Azure Speech tenant
  and meters against org seat budgets.

### Stateless Metering & Margin Guarantee
- The Gateway reads exact upstream usage metadata (`input_tokens`,
  `output_tokens`, `tts_chars`, `stt_seconds`, `realtime_seconds`), applies the
  Provider's configured markup, atomically debits the user/org ledger, rejects
  calls immediately at zero balance (HTTP `402`), and discards request/response
  bodies without prompt logging.

---

## 3. Billing & Credit Ledger (Open-Closed Adapters)

A single append-only `CreditLedger` (`user_id` / `org_id` -> `balance_micros`)
accepts verified credits from pluggable `BillingAdapter` implementations:

- **Apple StoreKit 2 (`storekit2`):** Verifies signed Apple JWS transactions
  from iOS consumable/subscription IAP (Sandbox in E2E; 15% Small Business cut
  accounted in pack pricing).
- **Stripe (`stripe`):** Verifies signed Stripe webhooks for Pod Desktop and Web
  top-ups (~2.9% + $0.30). Credits sync immediately to the user's iOS app.
- **Organization Seat (`org_managed_seat`):** Allocates monthly org seat quotas
  directly from enterprise provisioning with zero consumer IAP UI.

---

## 4. Declarative Connectors (`connectors.toml` + `pod-oauth`)

`pod-oauth` already models connectors declaratively (`id`, `name`, Remote MCP
`url`, `client_id`, `issuer`, `scopes`, `read_only_tools`,
`require_approval_for_writes`) synced via atomic `Apply { connectors, prune }`:

- **Enterprise / ACME:** IT publishes an internal `connectors.toml` (Microsoft
  365 / Outlook / Teams / GitHub / Jira / internal Remote MCP servers) at
  `connector_catalog_url`. New employee Pods sync automatically on boot; users
  tap **Connect** once (OAuth2 PKCE) with Host-enforced write approvals and zero
  raw OAuth tokens exposed to agents.
- **Official Pod:** Publishes Official Pod's `connectors.toml` pointing at
  vendor-hosted Remote MCP servers (zero connector code) plus stateless external
  MCP adapters (e.g., Gmail) hosted outside `clarp-host`.
- **Confidential-Client OAuth Broker:** For providers requiring a
  `client_secret`, a stateless Provider exchange endpoint swaps the auth code
  once and hands the resulting token directly into the user's encrypted Pod
  vault without persisting user tokens centrally.

---

## 5. Persistent User Customization Layer inside `PODVAULT`

Base container images are immutable and reset cleanly on every sleep/upgrade so
caches, build clutter, and broken system packages never accumulate. Inside the
hardware-encrypted `PODVAULT`, every user retains full agency via three
persisted user directories:

- `~/.pod/bin` (prepended to `PATH`): custom user/agent-built CLIs, scripts, and
  `uv` tools that survive sleep, cold wake, and OS upgrades.
- `~/.pod/skills`: custom user skills preserved across restarts.
- `~/.pod/state` (and `~/.config` symlinked into vault): encrypted cookies,
  browser profiles, and personal CLI tokens (e.g., Nettlønn People, DNB, custom
  APIs), mathematically unreadable to the Provider or cloud operator.

For browser-only logins without official OAuth connectors, users authenticate
either via the Desktop local bridge or a short-lived **"Sign in to site"**
remote browser running inside their own enclave streamed over `/e2e/tunnel`.

---

## 6. Optional Pod Desktop Local Computer Bridge

Pod Desktop acts as a lightweight receiver — never requiring a second local
`clarp-host` database — controlled by **one binary toggle**:

- **Switch:** `"Let my Pod use this computer"` (no tiers or comfort levels).
- **Off:** Zero access to the local machine.
- **On:** Full local access by default (files, shell, local CLIs, builds) over
  an outbound E2E-encrypted tunnel whenever the computer is awake, with one-tap
  disconnect.

---

## 7. Security & Abuse Perimeter (Without Breaking E2E Privacy)

Managed consumer Pods enforce strict perimeter controls outside the enclave so
users retain full Linux/CLI freedom without risking operator cloud accounts:

- **Paid accounts only** (eliminates free-tier mining/spam abuse).
- **Zero public inbound ports** (only authenticated `/e2e/tunnel` ingress).
- **Outbound egress firewall:** blocks raw SMTP (`25/465/587`), cloud metadata
  (`169.254.169.254`), known botnet/malware destinations, and enforces
  connection/bandwidth rate limits while keeping standard HTTPS (`443`) and
  Git/SSH (`22`) open.
- **30-day metadata-only egress NAT logs + `abuse@` kill switch**
  (`PodRuntime::destroy` + account suspension) without inspecting encrypted
  content, backed by clear ToS/AUP/DPA prior to public consumer launch.

---

## 8. Rollout & Verification Order

1. **Local Docker First (`DockerRuntime`):** Full unified `pod-provider`,
   Confidential Gateway, Billing/Quota Ledger, red-team suite (key exfil,
   budget bypass, vault CAS rollback, tampered attestation, egress blocks), and
   wake/sleep concurrency stress tests.
2. **Host Managed Mode & Desktop Bridge:** `/e2e/device-key` over attested
   `/e2e/tunnel`, persistent `~/.pod/{bin,skills,state}`, `connectors.toml`
   sync, and Pod Desktop single binary bridge.
3. **iOS & Desktop E2E on Physical iPhone 17 (`turbotap`):** Provider discovery
   (`user_payg` vs `org_managed_seat`), StoreKit 2 Sandbox IAP credit top-up &
   live usage decrement, real OAuth2 PKCE Connector flow with write approval,
   and **Verify Privacy** hardware attestation sheet.
4. **ACME Dev Azure Confidential ACI:** Tracked via Fjell CTO Development board
   issue first; real AMD SEV-SNP Confidential ACI + Azure Blob `VaultStore`
   end-to-end attestation and lifecycle verification.
