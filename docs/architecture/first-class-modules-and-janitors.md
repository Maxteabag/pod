# First-class modules and janitors

Host contract 257 exposes an owner catalogue at `GET /modules` and `GET /modules/{id}`. Disabled packages retain their surface descriptions, instructions, and janitor specifications. The Host tokenizes the shipped `SKILL.md` bytes with `cl100k_base`. Each file reports its content token count or an unknown count if its release file is unavailable. Skills are available on demand. Intentions links no skill and adds no instructions to the ordinary agent turn.

`POST /modules/{id}/enable` and `POST /modules/{id}/disable` persist the desired installation in `modules.db`. The response shows the current composition separately. An operator restart applies the selection to routes, workers, server capabilities, and the managed skill shelf. A new store leaves Intentions off unless an explicit preset, opt-in, or verified Organization policy enables it. Existing stores retain the upgrade default. Disabled modules keep their stored data. The Janitors module includes the agent-janitor template catalogue even while its existing configuration routes are unavailable.

The organization and group policy documents accept a `modules` map keyed by module ID. The effective map is included in the Ed25519-signed member bundle. Blocked takes precedence over required, required over default, and default over user managed. Applicable tier allowlists are intersected and locked fields are combined. A required module refuses disable and a blocked module refuses enable. A configured Organization Host with no verified policy refuses module changes and janitor dispatch. The Host uses the signed defaults beneath local overrides.

`PATCH /modules/{id}/janitors/{janitor_id}` changes typed settings. `POST /modules/{id}/janitors/{janitor_id}/reset` removes the override, exposing the current effective defaults immediately. A janitor whose row has `editable_fields` takes only those, and only what differs from the defaults is saved for it, so a new built-in prompt reaches an owner who changed another setting. Module run receipts report actual usage when supplied by the provider, zero for Rust skips, and unknown when no usage receipt arrived. The estimates assume the displayed typical context and call frequency.

The Intentions observer follows committed transcript events. It filters acknowledgements before inference, batches bursts for four seconds by default, and runs one evaluator per chat. Different chats can evaluate concurrently. The evaluator checks chat identity and configuration again before applying a validated action. Intention writes share the store lock with manual writes. Completion requires a concrete receipt quoted from a settled reply. An independent Rust timer wakes the hygiene janitor when an open intention's agent, helpers and workers have gone quiet, once for each time the work stops. The timer changes no intention: how long it has been quiet is a fact the janitor is given, and whether the intention was dropped is its judgment.

Several Janitors read the same finished turn, each for a reason of its own. `janitors/reading.rs` is the one way they read it: who said a row, what it says, and what the user was already brought from that chat (cards with how they stand, questions about a goal, Stories). The Decision Catcher is given the chat's cards, the Goal keeper, the Storyteller and Second Thought everything the user was brought. It is a fact in their prompt; no rule holds one back because another spoke. Two that judge the same turn at the same moment do not see each other's answer yet.

Managed calls use `POD_ORG_GATEWAY_URL` and `POD_ORG_GATEWAY_TOKEN`. Model profiles and gateway adapters can declare `residency` as `local`, `eu`, or `global`. Legacy `local_only` profiles resolve to local and unlabeled remote profiles resolve to global. The Host selects a profile at or below the chat ceiling and the gateway verifies the declared tier against the adapter and current signed policy before forwarding. The gateway writes module and janitor attribution with authoritative usage. A missing eligible profile records a zero-token skip. Personal inference uses an explicitly selected loopback service (`POD_JANITOR_LOCAL_URL`, `POD_JANITOR_LOCAL_MODEL`), an explicitly configured API endpoint (`POD_JANITOR_API_URL`, `POD_JANITOR_API_TOKEN`, `POD_JANITOR_API_MODEL`), or the configured Codex subscription home (`POD_JANITOR_CODEX_SUBSCRIPTION_HOME`). When that override is unset, the Host uses its signed-in Codex home (`CODEX_HOME` or `~/.codex`) if its `auth.json` uses ChatGPT authentication.


## Goal keeper

Contract 261 lists `goal_keeper` in the Goals manifest. Goals seeds the built-in
`clarp-goal-keeper` and starts its worker at boot. Disabling Goals at boot also
removes the managed `pod-goal` link. Previous keeper settings and runs remain
available through the legacy Janitors routes on Hosts that enable Janitors.

Goals' module editor uses the same janitor record as `pod-admin janitor`.
PATCH or PUT can change the enabled switch, model, check interval, and activity
debounce. Reset restores the factory or organization defaults for those
settings. The legacy editor also owns the backend, scope, and trigger attachments.
The keeper reads structured goal activity using the configured backend and
its fixed evidence rules. The module reports Global residency for this lane
and suppresses dispatch when organization policy requires a stricter tier.
Usage is unknown when the backend supplies no authoritative token count.
