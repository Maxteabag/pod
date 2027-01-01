# Pod Organizations & `pod-org-server` — 100% Self-Hosted Architecture Plan

**Status:** Approved architectural direction (2026-12-08)  
**Deployment Mandate:** **100% self-hosted** — single Rust binary (`pod-org-server`), embedded SQLite (WAL), optional Git-backed config (`pod-org-config`), zero mandatory SaaS or third-party control plane.

---

## 1. Why 100% Self-Hosted Wins

- **Full data & key sovereignty:** Every org rule, skill pack, MCP credential, shared artifact, room transcript, and audit log stays on infrastructure the organization controls (company VM, on-prem Linux box, private Tailscale tailnet, or self-hosted relay).
- **Single-box to multi-runner scaling:** A small team runs `pod-org-server` + one isolated `pod-host --org ...` runner on a single Linux VM/container. Larger orgs scale out to dedicated department `pod-host` runners (Sales, Engineering, Finance) plus employees' personal laptops joined via `pod-host --org`.
- **Multi-harness governance moat:** Unlike Claude Enterprise (Claude-only) or Codex Enterprise (Codex-only), `pod-org-server` enforces **one signed policy bundle** (mandatory rules, group skills, MCP allowlists/gateway, data classification, spend caps, audit logs) across **Claude Code, Codex, Gemini/AGY-ACP, and OpenCode** simultaneously.

---

## 2. Core Architectural Decisions

### A. MCP Strategy: Control Plane + Harness Materializer + Optional Gateway (NOT a Custom LLM Tool Loop)
Pod does **not** re-implement an LLM MCP tool-execution loop. Native harnesses keep owning streaming tool calls, retries, compaction, and protocol updates while Pod governs and proxies MCP:

1. **Org MCP Catalog & Policy (`pod-org-server`):** Admins register vetted MCP servers with department targeting and policy mode (`required`, `approved`, `denied`).
2. **Harness Materializer (`pod-host`):** Compiles the effective policy (`Org > Group > User`) into each harness's native configuration before every org-scoped turn (Claude Code `--strict-mcp-config`, Codex `config.toml`, AGY-ACP, OpenCode).
   - *As built:* under an org every Claude turn is strict (`mcp::effective_mode`), and a server the org marks `denied` is taken from the ones chosen for the agent before each turn (`mcp::allowed`). The org's own servers are not written into a harness's configuration: that file would hold the org's Host token where the agent can read it, and the token is kept out of an agent's environment on purpose (`clarp-child`). An agent reaches them through the gateway lane.
3. **Self-Hosted `pod-mcp-gateway` (Streamable HTTP):** For sensitive corporate integrations (CRM, ERP, Jira, internal DBs), `pod-org-server` exposes an authenticated MCP endpoint per group. Secrets never touch employee laptops; every tool call is identity-stamped (`org_user_id`, `agent_id`), RBAC-checked, approval-gated, and logged — and colleagues using plain Claude Code, Cursor, or Codex CLI can connect directly without installing Pod.

### B. Identity, Groups & RBAC (Zero-SaaS Default + Enterprise OIDC/SCIM)
- **Zero-dependency default auth:** Org-issued invite links + Ed25519 device/Host keypairs (works air-gapped or on any small team server with zero external IdP).
- **Enterprise auth (optional):** Standard OIDC (Entra ID, Authentik, Keycloak, Okta) + SCIM group sync.
- **Hierarchy:** `Organization -> Groups / Departments (Sales, Engineering, Finance, ...) -> Users -> Hosts (Personal + Shared Runners) -> Agents`.
- **Roles:**
  - `org_owner`: SSO/SCIM, retention & data classification policy, compliance exports, org admin lifecycle.
  - `org_admin`: Org Mandatory Rules (locked everywhere), global MCP catalog & allow/deny policy, group management, shared runners, spend caps.
  - `group_admin`: Scoped strictly to their department (e.g. Head of Sales publishes Sales skills, Sales rules that cannot weaken Org rules, Sales MCP bindings, Shared Sales Agents, and approves escalated Sales actions).
  - `member`: Personal Host + Shared Group Agents + Group Rooms + Group Artifact Library + local-to-org agent transfer.
  - `external_guest`: Scoped to explicit Room(s) or Artifact(s) only; zero access to internal org directory, skills, or MCP gateway; all messages enter under `trust_tier: external_peer`.

### C. 3-Layer Mandatory Rules & Git-Backed Skill Sync
1. **Layer 1 — Org Mandatory Policy (Non-Overridable):** Security denials, DLP patterns, data classification (`public` / `internal` / `confidential_local`), forbidden domains/tools, mandatory human approval gates. Enforced structurally by `pod-host` + harness flags/hooks (never prompt-text alone).
2. **Layer 2 — Group / Department Pack:** Department rules, versioned SHA-pinned skills (reusing `managed_skills.rs` machinery), department MCP catalog, default agent templates, and shared group artifacts.
3. **Layer 3 — Personal / Local:** User's private skills and private non-org agents (100% isolated from org visibility and telemetry).

### D. 4 Unified Collaboration & Runtime Modes
1. **Personal Host Joined to Org (`pod-host --org <url>`):** Private personal agents stay strictly local/invisible; org-scoped agents inherit mandatory rules, group skills, and approved MCPs.
   - *As built:* one Host belongs to as many organizations as its owner joins (`pod-admin org join`, kept in `<data>/orgs/`), and each agent works for one of them or for the owner alone (`pod-admin org bind`, `org_id` on the agent). An agent is governed by the signed policy of its own organization and of no other, and runs no turn while that policy cannot be verified. The Host refuses every read, message and change between agents of two organizations, and from an organization's agent to the owner's own (`clarp-privacy`, `bound_privacy/crossing.rs`). The owner can let an agent of their own read an organization's agent; an organization's agent is let in nowhere else. `--org` still names the one organization a Host is started for, which also governs the agents that work for nobody else.
   - *What the line is not:* agents run as the owner's own user on the computer. The line holds for everything asked of the Host; it does not take the owner's files away from an agent that has a shell. Someone who needs that too runs the organization's agents on a Host of their own (mode 2).
   - *Whose call it is:* the Host knows an agent by the token of its turn, which its tools send with every call, from a terminal opened on it too (`terminal_routes.rs`). A call that names no turn is nobody's. It is refused everything of an organization and of its agents, and can read the owner's own ordinary agents as on any other Host. An agent with a shell can drop the token and be nobody. A token whose turn proves nothing any more is refused where it is an organization's agent's, so that agent is never taken for one of the owner's.
   - *What counts as reaching an agent:* naming it by anything the Host would find it by, and also what gets to it without a name: a button, a dashboard's command or a note that somebody else left here, and everything that is done in the owner's name (`bound_privacy/owners.rs`). `tests/host/organizations/around.rs` tries each way that was found.
2. **Shared Org Agents (on Dedicated Isolated Runners):** Always-on shared team agents running in containers with org credentials only, **multi-user attribution** (`[Alice]: ...` / `[Sara]: ...`), shared memory, and shared artifacts.
3. **Transfer / Graduate Local Agent -> Shared Org Agent:** Built on `moving-an-agent` + Transit with a mandatory **Pre-Transfer Privacy & DLP Gate** (choose Clean Handoff vs Full Scrubbed History; strips local paths, `.env`/tokens, and private turns; shows diff preview before upload).
4. **Group Chats & Cross-Colleague Rooms (Open Room Protocol `v1`):** Hosted on `pod-org-server` via 5 HTTP+SSE endpoints (`POST /v1/rooms/:id/messages`, `GET /v1/rooms/:id/events`, `GET /v1/rooms/:id/history`, `POST /v1/rooms/:id/stop`, `GET /v1/peers/:id/card`) + `pod-bridge-mcp` (~200 LOC) for non-Pod colleagues, protected by a shield the Host enforces (signed messages, untrusted framing, a turn with nothing to act with, egress DLP, `max_hops = 2`).
   - *As built:* the Host follows each room an agent sits in (`org/rooms/stream.rs`), takes only messages the organization signed for that room, and wakes an agent when it is mentioned. What others wrote is answered by a turn of its own that can do nothing (`org/rooms/turn.rs`): its model has no tool, no file and no part of the agent's conversation. The tool is started without what it would otherwise put before its model by itself: the owner's instructions and skills, and any file or skill that a message names by its path or its name. Codex is given no place on the computer to act in at all (`Backend::reads`, `once/place.rs`). The model answers with what it says and what it asks the Host for, and the trust tier of everybody whose words it read decides what of that is done (`clarp_org::CapabilityProfile`). Everything else becomes a question in the agent's own chat, which only the owner in person can answer and the room is not told of. Nothing is decided by how a message is worded: patterns that read like attacks go into the owner's record and decide nothing.
   - *Chats between two people:* theirs, and no Host lets itself in. An agent sits there once one of the two has let it in from their own app, from the message on they chose, and until then the Host refuses it that chat with everything in it (`org/rooms/two.rs`). A message there that names an artifact opens it to the other person, so an agent can only name what they can read already. An agent can ask to come into a chat (`org/rooms/sit.rs`): the organization's server puts that to its owner in their app, and the Host seats the agent on the terms it asked for once it was let in, and never because a server says so alone. Everything a Host writes there stands under an agent's name, and none of it under its owner's.
   - *Calls between two people:* a Host calls nobody and hears of a call once it is over. Where both people had it written down, an agent in their chat reads what was said since it was let in, as words of others.
   - *Which agents:* the shield rests on a tool that has nothing of its own left when it is held to reading. That is so for Claude, Codex and the organization's gateway. Agents that work with other tools, or with a model provider of their own, cannot sit in a room yet.
   - *What a tool still tells its model:* Codex the date and the time zone; Claude Code the date, the operating system and the empty folder it runs in. Signed in with a subscription, Claude Code also tells it the account's e-mail address, and has no setting against that. The model is told that none of this is for the room, and an address is taken out of what is said, in its plain form only.
   - *Kept honest by:* `crates/clarp-org/evals/room_shield.json` (attacks in English and Norwegian, and ordinary work that must go through), run without a model by the tests and by `pod-admin org shield test`, and with an agent's own model by `pod-admin org shield test --live`. A Host takes newer versions of its tools by itself, so `tests/host/organizations/told.rs` runs the installed Codex and Claude Code against a stand-in for their provider: it reads what their model would be told, and lets that model call every tool there might be.

---

## 3. Data Classification & Enterprise Differentiators

- **Data Classification Tiers (extending `bound_privacy` + `codex_own_provider` + `cloud_speech: false`):** Tagging a group/agent `confidential_local` automatically locks it to local STT (Whisper / Cohere Transcribe 2), zero-retention enterprise LLM endpoints (Azure/Vertex/Bedrock/self-hosted), and redacted push previews.
- **Cross-Role Mobile Approval Routing:** Escalated agent actions (external customer emails, prod deploys, CRM writes) route native Pod Approval Cards to the Group Admin's phone/watch with full audit provenance.
- **Shared Artifact Library:** Publish HTML reports, dashboards, specs, and files to `private`, `group:<name>`, `org`, or expiring link — searchable and attachable by teammates and agents.
  - *As built:* a shared artifact is one artifact (`POST /artifacts/{id}/share-to-org`, `org/artifacts/`). The organization's record is what counts, and a Host shows a revision of it in place of its own, with every kind, field and file, and with one history that says who made each revision, a person or an agent. A change from here is scrubbed, written down and sent on top of the revision it was made from; one from there comes by the organization's stream. Two at the same time are put together by arithmetic: text by the line, fields one by one, and a recording or another file as a whole, where the later one shows and the other is in the history. No model is asked. Where both changed the same place it waits for a person to choose.
  - *Whose text it is:* what is taken out for others stays in the owner's own text, and what others write is put into that one too. It is never written over by the one with something missing. An agent is named there only where it works for the organization; that its owner has others, and what they are called, is told to nobody.
  - *Who reads it:* its owner names people, a group or everybody, to read or to change it too. An agent's wish to change that is a question to the owner. To end it, everything is saved here first, then it is closed to everybody else, and then removed there. That it is closed waits for nothing others made: what cannot be saved here yet stays there, for its owner alone, until it is. Until the server has closed it, it says that it is still shared. On other members' computers nothing of a closed artifact stays.
  - *What does not get through:* a change waits while the server does not answer, and goes on by itself. Where it is refused it is not dropped: it stays as it was wanted, and its owner is told once for each reason, on a card that its agent reads without the server's words. What was written by an agent that is gone, or for an artifact that is closed, becomes an artifact on this computer.
  - *How an agent hears of changes:* the Host listens once to each organization (`org/listener.rs`). An agent asks what is new or waits for it within a turn, and gets ids and numbers alone. Or it follows something (`org/follow/`), and then a change by somebody else is looked at by a turn like a room's (2.D.4), with nothing in its hands. What that turn writes is a card for the owner and never part of the agent's conversation.
- **GitOps Org Config (`pod-org-config`):** Optional Git repo holding rules, skills, templates, and MCP policies for PR-reviewed, signed rollouts and instant rollback.

---

## 4. Phased Build Roadmap

- **Phase 1 — Multi-User Shared Host Foundation:** Add `user_id`, `display_name`, and `admin`/`member` role to paired device tokens on `pod-host`; stamp human attribution on turns & chat UI; ship hardened self-hosted Team Host container/systemd recipe.
- **Phase 2 — `pod-org-server` Core (Rust crate in `server-rs/`):** Single binary + SQLite (WAL) for Orgs, Groups, RBAC, signed Policy & Skill Pack sync (`pod-host --org`), and Shared Artifact Library.
- **Phase 3 — Org MCP Registry, Harness Materializer & `pod-mcp-gateway`:** Per-group MCP allow/deny/required policies, native config generation across all 4 harnesses, and self-hosted Streamable-HTTP MCP proxy with server-side credentials & audit logs.
- **Phase 4 — Group Rooms + "Graduate to Org" + `pod-bridge-mcp`:** Mount Open Room Protocol `v1` on `pod-org-server`, ship `pod-bridge-mcp`, wire the Host's room shield (2.D.4), and add Privacy-Scrubbed Agent Transfer.
- **Phase 5 — Enterprise Polish:** Self-hosted OIDC/SCIM integration, department spend budgets & helper-inclusive cost rollups (`#903`), Data Classification enforcement, and SIEM-ready Compliance Audit API.
