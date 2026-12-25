# Contract

Machine-checkable core client contract. `docs/protocol.md` is the prose;
these files are the parts a computer can verify.

- `schemas/` — hand-written JSON Schema (draft 2020-12) for the nine core
  endpoints, `sse.json` for the eleven core event types, and
  `clips-recoverable.json` for the voice-recovery extension. Every schema
  allows additional properties: the core is additive-only and clients must
  ignore what they do not know.
- `fixtures/` — golden sync/delivery/audio scenarios: JSON steps plus the
  expected end state, seeded from bugs both clients already hit. The vitest
  runner (`tests/contract/fixtures.test.js`) feeds them through the pure
  modules (`static/lib/conversation-sync.js`, `delivery.js`, `protocol.js`).
  The PWA's conversation store (`web/src/stores/conversations.svelte.js`)
  is an adapter over the same reducer, so the fixtures test what ships.
  The desktop drives its own engine and conversation through them
  (`desktop-rs/engine/src/contract_fixture_tests.rs`).
  The Host's protocol tests (`server-rs/crates/clarp-protocol/tests`) read
  them too.
- `fixtures/voice-display.json` — the written text left once `<vox>` fillers
  are hidden: cases from real replies with the expected display string. The
  web (`tests/state/voice-markup.test.js`), desktop
  (`desktop-rs/core/tests/voice_display.rs`) and iOS (`VoiceDisplayFixtureTests`)
  run it.
- `fixtures/goal-ledger.json` with `schemas/goal-ledger.json` — the goal
  ledger payloads (contract 52, `goal_ledger`): a plan with its subgoals and
  ledger summary, a `GET /goal-ledger` page and `GET /goal-ledger/delegations`,
  produced by the real Host from one pinned scenario. Change it only
  additively, and tell the native clients.
- `live/` — recorded `live` SSE streams plus the state a client must reach
  (docs/live-items.md). Desktop, web and iOS replay them through their own
  reducers (`tests/contract/live-fixtures.test.js` for the web).
  Steps are `{"snapshot": <GET /live body>}` or `{"event": <live event>}`;
  `expect` lists the effects (`fetch_live`), the final `lseq`, `activity`,
  `turn` and the items in order (expected fields are a subset of the item).
- `ios/` — `sync-fixtures.sh` copies the fixtures into the clarp-ios
  CoreBehaviorTests target (separate repo, separate PR).
  `--check DEST` compares content hashes and provenance. Fixtures may declare
  `clients` plus a `client_scope_reason` for platform-specific UI policy; other
  fixtures are shared. Native consumers must reject unsupported expectations,
  not count an ignored scenario as verified.
- `reference-client/` — `clarp-client.mjs`, a minimal working client
  (under 250 lines, no dependencies beyond global fetch). If it cannot stay
  small, the contract is too complex.

## Native UI artifacts

[The pod_ui_v1 schema](schemas/pod-ui-v1.json) describes fleeting, named
and bound layouts. [Pod Labs Command](fixtures/pod-labs-command.json)
is an example with both a mobile and desktop layout. The
[portable gallery](fixtures/pod-ui-gallery.json) covers every native block
and action in a reusable definition without programs or instance data.
Host, Org and Desktop contract tests read the same file. See
[Host operations and client rules](../docs/native-artifacts.md).

The pure [pod-ui-v1 crate](pod-ui-v1/) is compiled by the Host and Org.
It binds only layout values. It has no command runner, networking, storage
or client dependency. The optional catalog layer verifies the allowed
display fields before publication and again on receipt.

Use `uv run contract/verify-native-ui.py` for the examples and rejection
cases. Pass the isolated lab's `wire.json` as an argument to check both
flat previews, the full viewer payload before and after the edit, two
typed instances, the shared definition and the
[`artifact_updated` event](schemas/sse.json#/$defs/artifact_updated).
An Android client can decode the same wire samples. Display only the
preview in chat, fetch detail before enabling interaction, and treat
`desktop_only` as a notice to open the artifact on a computer.
