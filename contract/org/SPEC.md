# `pod-org-host` Canonical Wire & Behavior Specification (`v1`)

**Status:** Normative contract for 100% self-hosted `pod-org-host` + Tier 2 `pod-host --org` integration.  
**Portability:** Every endpoint, status code, JSON field, SSE event, and security invariant below MUST pass black-box HTTP/SSE verification identically.

---

## 1. CLI & Runtime Contract

Binary name: `pod-org-host`

Required subcommands / flags:
- `pod-org-host serve --data <DIR> --listen <HOST:PORT> [--org-name <NAME>] [--bootstrap-token <TOKEN>]`
  - Starts HTTP/1.1+SSE server backed by embedded SQLite (`<DIR>/org.db`, WAL mode, `busy_timeout=5000`, `foreign_keys=ON`).
  - Ends a connection on which the other side has taken nothing of what there is for it for five minutes (on Linux).
  - Holds at most a quarter of the memory for connections that stand still: with an answer that is not taken, or a request whose end does not come. What the kernel has for them counts as well. Where it would be more, the one that has stood still longest is cut off, and then the next. One that has got on since is not among them.
  - Generates and persists an Ed25519 org signing keypair in `<DIR>/org.key` (0600) on first boot; prints bootstrap owner token on stdout/log if no owner exists yet (or uses `--bootstrap-token` when supplied for deterministic tests/provisioning).
  - Binds and serves `GET /healthz` returning `200 {"ok":true,"org_id":"...","org_name":"...","public_key":"<base64>","version":"1"}`. Where calls are recorded it also has [`transcription`](#consent-to-being-recorded).
  - Reads `POD_ORG_DATA`, `POD_ORG_LISTEN`, `POD_ORG_NAME` and `POD_ORG_BOOTSTRAP_TOKEN` for flags left out. A flag wins.
  - `POD_ORG_PUBLIC_URL` is the HTTPS address at which the members find the server, such as `https://org.example.com`, without a path. [Invitations](#invitation-links) say it. The server never takes its address from a request, because whoever sends one writes what is in it. With a value that is no such address it does not start.
  - `POD_ORG_MAX_FILE_MIB` is how large a [file](#files) may be, in MiB, and 1024 where it is missing. With anything but a whole number above 0 it does not start.
  - `POD_ORG_UNSHOWN_FILES=delete` deletes [files](#files) that nothing has shown for seven days. With `keep`, or where it is missing, they stay, and with another value the server does not start. When it starts, and then once a day, it writes into its log how many there are, and nothing else about them.
  - `POD_ORG_PERSONAL=true` says that a person runs the organization for themselves. Each start then sets every rule that [the owner of a Host may be left](#what-is-left-to-the-owner-of-a-host), and that nobody has decided, to `owner_decides`. What an owner has decided stays. It works the same for an organization that has been there for a while. Unset, or `false`, it is a company's and nothing is set. With another value the server does not start.
- `pod-org-host doctor calls [--data <DIR>]`
  - Checks what [calls](#calls) need while the server runs: the settings, the media server, a way in for two people, and that word comes back from the media server. Prints `{"ok":true,"parts":[{"part":"settings","ok":true}, ...]}`, and for the first part that fails `"ok":false` with `why`. Exits 0 if all is well, 1 if not and 2 for a wrong command line.
- `pod-org-host --version` -> prints version and exits 0.

---

## 2. Authentication — Tier 1 (Zero-IdP) & Tier 2 (Enterprise OIDC/PKCE + SCIM)

### Tier 1 — Zero-IdP Bootstrap, Invites & Device Code Flow
1. **Bootstrap Owner:** `POST /v1/auth/bootstrap`
   - Body: `{"bootstrap_token":"...","display_name":"...","email":"...","device_name":"...","device_public_key":"<b64?>"}`
   - First-time only (returns `409 already_bootstrapped` once an `org_owner` exists; `401` on bad token).
   - Returns `200 {"user":{...},"device_id":"...","access_token":"...","refresh_token":"..."}`.
   - This, `/v1/auth/join` and `/v1/auth/oidc/callback` also take `transcription_text_version`, which makes joining [the yes to being recorded](#consent-to-being-recorded).
2. **Invites (Admin/Owner only):**
   - `POST /v1/invites` -> `{"email":"...","display_name":"...","role":"member|group_admin|org_admin|external_guest","groups":["sales"],"room_ids":["..."],"ttl_seconds":3600}` -> `201 {"invite_id":"...","code":"...","join_url":"pod://org-join?...","join_page_url":"https://.../join#..."}`. See [invitation links](#invitation-links).
   - `POST /v1/auth/join` -> `{"code":"...","device_name":"...","device_public_key":"<b64?>"}` -> single-use exchange (`409` on replay, `410` on expired), returns `200 {"user":{...},"device_id":"...","access_token":"...","refresh_token":"..."}`.
   - Whoever is a member already needs no invitation for [their next device](#the-next-device).
3. **Token Refresh & Device Revocation:**
   - `POST /v1/auth/refresh` -> `{"refresh_token":"..."}` -> rotates and returns fresh `{"device_id":"...","access_token":"...","refresh_token":"..."}` (`401` on reused/revoked refresh token). A device that did not get the answer sends the same token again and gets others, as long as nobody has used what was given last and the old one has not run out. What was given before is good for nothing then, but a device that kept such an answer may send the refresh token from it in the same way. Once one of the last tokens has been used, every refresh token from before is `refresh_token_reused`, and the device is [signed out](#devices). Somebody who was taken out of the organization hears `user_inactive`, whatever became of the token.
   - `DELETE /v1/devices/:device_id` (self or admin) -> `200 {"ok":true}`; revoked device's `access_token` IMMEDIATELY returns `401` on subsequent requests.
4. **Personal `pod-host` Device Code Flow (`pod-host org join`):**
   - `POST /v1/auth/device/start` -> `{"host_name":"...","host_public_key":"<b64?>","mode":"personal|runner"}` -> `200 {"device_code":"...","user_code":"XXXX-XXXX","expires_in":300,"interval":2}`. The name has at most 200 characters and the key 1000 (`400 invalid_host_name`, `invalid_host_public_key`).
   - `POST /v1/auth/device/approve` (authenticated human) -> `{"user_code":"XXXX-XXXX"}` -> `200 {"ok":true,"host_id":"..."}`
   - `POST /v1/auth/device/poll` -> `{"device_code":"..."}` -> `202 {"status":"authorization_pending"}` until approved, then `200 {"status":"approved","host_id":"...","host_token":"...","org_id":"...","org_public_key":"...","user_id":"..."}`.
5. **Dedicated Shared Org Runner Enrollment (Org Admin/Owner only):**
   - `POST /v1/runners` -> `{"name":"...","groups":["engineering"]}` -> `201 {"runner_id":"...","enrollment_token":"..."}`
   - `POST /v1/runners/enroll` -> `{"enrollment_token":"...","host_public_key":"<b64?>"}` -> `200 {"runner_id":"...","host_token":"..."}` (single-use).

### Invitation links

- `join_url` is `pod://org-join?org_id=ORG&code=CODE&url=SERVER`, and opens the app. `SERVER` is the percent-encoded address of this server.
- `join_page_url` is `https://SERVER/join#org_id=ORG&code=CODE`, for mail programs that take `pod://` links away. Both are single-use secrets.
- A server that does not know its address (`POD_ORG_PUBLIC_URL`) leaves out `url` and `join_page_url`. An app that makes such a link itself uses the address at which it reaches the server.
- The code stands behind the `#`. A browser does not send that part, so the code is in no log on the way. A code in the query is ignored, and no client may take one from there.
- `GET /join` is a fixed page that needs no session. It takes the code out of the address bar and offers "Open in Pod" and "Copy invitation", which copies the `pod://` link. It opens nothing by itself, uses no invitation, names neither the organization nor anybody in it, and loads nothing else. Without a script it says how to paste the invitation into the app. Where calls are recorded, [what that means](#consent-to-being-recorded) stands above the button.
- The page has `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff` and `Content-Security-Policy: default-src 'none'; script-src 'sha256-...'; style-src 'sha256-...'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`.

### Member offboarding

A signed-in owner or administrator sends `POST /v1/users/{id}/offboard`
with no body or an empty JSON object. The same transaction runs for
`PATCH /v1/users/{id}` with `{"active":false}` and SCIM deactivation.
It revokes the user's credentials and invitations, suspends personal
assignments and appends an immutable `user_offboarded` receipt. Removing
the last active owner returns 409. An administrator cannot retire an owner.

The member API returns 200 with `user`, `counts` and `pending_stops`.
Access ends before any stop callback. An inactive member's unexpired
access and Host credentials receive 403 for `/v1/me/host` and `/v1/bundle`.
See the [offboarding contract](../../org-rs/member-api.md#offboard-a-member)
for counts, retries and reactivation rules.

### Tier 2 — Enterprise OIDC/PKCE & SCIM 2.0
1. **OIDC Config (Org Owner only):**
   - `PUT /v1/auth/oidc/config` -> `{"enabled":true,"issuer_url":"...","client_id":"...","jwks_uri":"...","authorization_endpoint":"...","token_endpoint":"...","group_claim":"groups","group_role_map":{"Sales":"member","Platform-Admins":"org_admin"}}` -> `200 {"ok":true}`
   - `GET /v1/auth/oidc/config` -> returns config (redacting any client secret).
2. **OIDC PKCE Login & Callback:**
   - `POST /v1/auth/oidc/start` -> `{"redirect_uri":"...","code_challenge":"...","code_challenge_method":"S256","device_name":"..."}` -> `200 {"state":"...","authorization_url":"..."}`. At most 2000, 128 and 200 characters for the address, the challenge and the name (`400 invalid_redirect_uri`, `invalid_code_challenge`, `invalid_device_name`).
   - `POST /v1/auth/oidc/callback` -> `{"state":"...","code":"...","code_verifier":"..."}` -> exchanges code with configured `token_endpoint` (supports local/mock OIDC IdP in tests!), verifies JWT RS256/ES256 signature against `jwks_uri`, `iss`, `aud`, `exp`, and PKCE `code_verifier`, auto-provisions/updates user + group memberships from `group_claim`, and returns `200 {"user":{...},"device_id":"...","access_token":"...","refresh_token":"..."}`.
3. **SCIM 2.0 Provisioning (`/scim/v2/`, authenticated with Org Owner SCIM bearer token via `POST /v1/auth/scim/token`):**
   - `POST /scim/v2/Users` (create user), `GET /scim/v2/Users` (list), `PATCH /scim/v2/Users/:id` (update `active: false` -> **IMMEDIATELY revokes all active device tokens & host tokens for that user!**).
   - `POST /scim/v2/Groups` (create group with members), `PATCH /scim/v2/Groups/:id` (add/remove members -> updates group memberships immediately).

---

## 3. Groups, RBAC, Mandatory Rules & Skill Packs

### Roles & Enforcement
Roles: `org_owner`, `org_admin`, `group_admin`, `member`, `external_guest`.
- `GET /v1/me` -> returns caller's user profile, role, group memberships, and group_admin group IDs.
- `POST /v1/groups` (org_owner/org_admin) -> `{"slug":"sales","name":"Sales","data_classification":"public|internal|confidential_local"}` -> `201`.
- `POST /v1/groups/:slug/members` (org_owner/org_admin/group_admin of that group) -> `{"user_id":"...","is_group_admin":false}` -> `200`.
- **RBAC invariant:** `group_admin` of `sales` CAN publish rules/skills/MCP bindings for `sales`, CANNOT mutate `engineering` (`403`) or org-level mandatory rules (`403`). `member` CANNOT publish mandatory rules (`403`). `external_guest` CANNOT list org directory, skills, or MCP catalog (`403`) — only access explicitly assigned Room(s) and Artifact(s).

### 3-Layer Mandatory Rules & Signed Policy Bundle
- `PUT /v1/policies/org` (org_owner/org_admin): `{"rules":[{"id":"no-external-email","text":"...","enforcement":"approval_required|deny|instruction"}],"denied_tools":["..."],"denied_domains":["..."],"data_classification":"internal","require_local_stt":false,"call_transcription":"allowed|off","contact_details":"scrub|owner_decides","personal_agent_read":"never|owner_decides","device_codes":"never|owner_decides"}` -> increments monotonic `policy_revision` and returns `200`. [`call_transcription`](#consent-to-being-recorded) says whether calls are recorded, and is `allowed` where nobody has set it. The last three are [left to owners](#what-is-left-to-the-owner-of-a-host).
- `PUT /v1/groups/:slug/policy` (org_owner/org_admin/group_admin of `:slug`): group-level rules & skills list (cannot remove org denials or weaken `data_classification`!).
- `GET /v1/policies/org` (org_owner/org_admin) -> `{"policy":{...},"policy_revision":N}`: the stored organization policy in the shape `PUT` takes, without any group's limits.
- `GET /v1/groups/:slug/policy` (org_owner/org_admin/group_admin of `:slug`) -> `{"group_slug":"...","data_classification":"...","policy":{...},"policy_revision":N}`: that group's own policy, required skills included. `data_classification` beside it is the group's setting. Unknown group: 404.
  - Both reads are `no-store` and carry an `ETag`. A `PUT` replaces the whole policy (only an omitted `modules`, `call_transcription`, `contact_details`, `personal_agent_read` or `device_codes` is kept), so an editor starts from this read and sends its tag as `If-Match`; a change made meanwhile gives 412 `stale_revision`. Older servers answer these reads with 405.
- `POST /v1/skills` (org_owner/org_admin for `scope:"org"`, or group_admin for `scope:"group:<slug>"`): `{"name":"sales-rfp","version":"1.0.0","scope":"group:sales","content":"...","sha256":"<hex>"}` -> verifies SHA-256 matches `content` (`400` on mismatch!), stores versioned skill -> `201`.
- `GET /v1/bundle` (authenticated user or joined `pod-host`): returns the caller's effective merged **Ed25519-signed Policy & Skill Bundle**:
  - `{"org_id":"...","revision":N,"issued_at":MS,"user_id":"...","groups":[...],"effective_classification":"...","require_local_stt":bool,"contact_details":"scrub|owner_decides","personal_agent_read":"never|owner_decides","org_rules":[...],"group_rules":[...],"denied_tools":[...],"denied_domains":[...],"skills":[...],"mcp_servers":[...],"signature":"<base64-ed25519-over-canonical-payload>"}`
  - Supports `If-None-Match` / `ETag` (`304 Not Modified` when unchanged).

### What is left to the owner of a Host

Two rules say what a member may choose on their own Host. The strict value holds where nobody has decided, where a word is unknown, and on a server or in a bundle that does not have the rule. A third one says whether a member lets in their own devices. In an organization that a person runs for themselves (`POD_ORG_PERSONAL`) nothing is left undecided: all of them start as `owner_decides`.

| Rule | Strict | `owner_decides` |
|---|---|---|
| `contact_details` | `scrub`: a Host takes email addresses and phone numbers out of what its owner shares | The owner may turn that off |
| `personal_agent_read` | `never`: agents that work for the member alone read nothing of the organization | The owner may let them read what has the scope `org` or `group:<slug>`. Rooms, direct messages, calls and transcripts always need a seat |
| `device_codes` | `never`: a member needs an invitation, or the identity provider, for each device | They let in [the next one](#the-next-device) on a device that they use |

- Only an `org_owner` changes them, in an app of their own or by [an agent of theirs](#what-an-administrators-agent-does): `403 owner_required` for an administrator, `403 person_required` for a computer that is signed in as a device, `400 invalid_contact_details`, `invalid_personal_agent_read` or `invalid_device_codes` for another word. Whoever else saves the policy with them unchanged, or without them, changes none.
- Where nobody has decided about `device_codes`, it is `never` if an identity provider signs the members in, for then the organization counts on that one seeing each sign-in, and otherwise `owner_decides`. The server goes by it itself, and the bundle does not have it.
- The signed bundle always has the other two, so nobody on the way can loosen them. A change is in the audit log.
- A Host refuses its owner the choice while the rule is strict (`409 org_policy_forbids`), and goes back to strict as soon as the organization does.

### Opt-in skill proposals

The [sharing guide](../../org-rs/docs/team-sharing.md) describes the CLI and
redaction rules. These endpoints require a signed-in internal user's device.

- `POST /v1/skills/proposals` accepts `{"consent":true,"scope":"group:ops","name":"check-release","content":"Check the release log."}`, with optional `description` and `version`. A 201 returns the pending proposal with its `id`, rendered Markdown, `sha256`, scope, author and timestamps. Missing consent cannot enter the queue (`400 consent_required`), and neither can text that looks like it holds a key, a path or somebody's data (`400 redaction_required`). With [`before_sharing`](#settings) set to `keep` it can, and then `"checked":false` tells the reviewer that something was found in it and left there on purpose. Email addresses and phone numbers stay in only where [`contact_details`](#what-is-left-to-the-owner-of-a-host) is `owner_decides` as well, and characters that the reviewer could not see never do. `checked` is for whoever reviews the proposal. The approved skill does not have it, for the approval stands for that. Unknown fields, including transcript and session references, are refused.
- `GET /v1/skills/proposals` returns `{"proposals":[...]}` for the submitter and eligible reviewers only. A `personal` proposal is visible only to its submitter.
- `POST /v1/skills/proposals/{id}/withdraw` lets the submitter withdraw a pending candidate and clears the draft text in the queue. A completed review returns 409.
- `POST /v1/skills/proposals/{id}/approve` and `/reject` take an empty body or `{}`. Review requires an Org owner, Org administrator or the explicit administrator of that group. Only an owner may self-review a shared draft. Personal reviews require the proposer. Success returns `id`, `status`, `skill_id` and `policy_revision` (the latter two null for rejection). Replays and name conflicts return 409. Publication, review, revision and audit commit together.
- `PUT /v1/skills/subscriptions` takes `{"scope":"group:ops","enabled":true}` or the equivalent for `org`. `GET` returns `{"subscriptions":["group:ops"]}`. Shared promotions require both consent and current membership to enter the signed bundle. Personal approvals enter only that user's bundle.

### Team front desks

- `POST /v1/front-desk` registers `{"desk_id":"help","group_slug":"ops","owner_user_id":"usr_example","artifact_ids":["art_example"]}` (201). A group maintainer or Org administrator selects same-group standalone text publications. Omitting the owner designates the caller. Other owners must accept with `POST /v1/front-desk/{desk_id}/accept`. `GET /v1/front-desk` lists visible desks. `DELETE /v1/front-desk/{desk_id}` removes a desk and its requests.
- `POST /v1/front-desk/{desk_id}/ask` accepts `{"question":"Where is the release checklist?"}` from an active group member or enrolled member Host. Other authenticated callers receive 403. Only `question` and the optional `escalate` boolean are accepted. A question for the owner is refused with `400 redaction_required` as a skill is, and goes as it is with the same setting. False forbids handoff, true requests it, omission enables automatic routing.
- A 200 returns `desk_id` and `status`. An `answered` result has verbatim `answer` and `source` with `artifact_id`, `title` and `sha256`. A miss is `no_match`. A judgment with handoff disabled is `needs_review`. Otherwise `approval_required` carries `escalation` with `owner_user_id`, `approval_id` and `decision_card`. The card contains the exact question, `response_type: "approval"` and the two structured Yes and No actions.
- `GET /v1/front-desk/approvals` lists the owner's pending desk cards. They also appear on `GET /v1/approvals`. Only the designated owner can `POST /v1/approvals/{id}/resolve` with `{"decision":"approved"}` or `{"decision":"rejected"}`, and an agent approves only with [their own word](#what-waits-for-the-owners-own-word). A second resolution returns 409. The requester reads `pending`, `approved` or `rejected` from `GET /v1/front-desk/{desk_id}/requests/{id}`. Desk decisions cannot be consumed as tool approvals.

---

## 4. Org MCP Registry & Self-Hosted `pod-mcp-gateway`

1. **MCP Registry:**
   - `POST /v1/mcp/servers` (org_owner/org_admin/group_admin for group scope): `{"id":"hubspot","name":"HubSpot CRM","transport":"streamable_http|stdio","url":"...","command":"...","args":[...],"scope":"org|group:sales","policy":"required|approved|denied","requires_approval_tools":["send_email","delete_deal"],"upstream_headers":{"Authorization":"Bearer secret"}}` -> `201` (NOTE: `upstream_headers` secrets are NEVER returned in `GET /v1/mcp/servers` or `GET /v1/bundle`! Updating an existing server's `url` when stored `upstream_headers` exist requires resending `upstream_headers`, or returns `400 upstream_headers_required`, preventing secret redirection).
   - `GET /v1/mcp/servers` -> lists caller-visible catalog with secrets stripped.
2. **Self-Hosted `pod-mcp-gateway` (`POST /v1/mcp/gateway/:server_id`):**
   - JSON-RPC 2.0 Streamable-HTTP MCP proxy (`tools/list`, `tools/call`).
   - Enforces RBAC (caller must have access to `server_id`'s group/org; `denied` servers return `403`).
   - Injects server-side `upstream_headers` transparently when forwarding to the upstream MCP server (secrets never leave `pod-org-host`).
   - If `tools/call` targets a tool listed in `requires_approval_tools` without an approved `approval_id`, returns a structured `approval_required` JSON-RPC response and creates a pending **Approval Card** (`POST /v1/approvals/:id/resolve` by `group_admin`/`org_admin`)!
   - Records every `tools/call` in the immutable Audit Log with `user_id`, `agent_id`, `server_id`, `tool_name`, `decision`, `latency_ms`.

---

## 5. Shared Artifacts Library

The [guide](../../org-rs/docs/live-artifacts.md) shows how to use it, and every request, answer and refusal has an example in [`fixtures/artifact-refs-v1`](fixtures/README.md).
A server that has all of it names `artifact_refs` among the capabilities of its peer card, and says there in `limits.media_bytes` how large a file may be.

**There is one of each artifact.** To share it lets somebody read or change that one, and nothing is copied. So a new version reaches everybody under the same ID, and whoever is shut out has nothing left to read. Only what is in a direct message is shared [as a copy](#a-copy-for-others).

### Publish, find and change

- `POST /v1/artifacts` takes `title`, `scope` (`private`, `org`, `group:<slug>` or `room:<room_id>`) and at least one of `content`, `payload` and `media_id` (`400 missing_content`), and if wanted `summary`, `content_type`, `artifact_kind`, `version_label`, `scope_role`, `members`, `source_room_id`, `source_agent` and `updated_by_agent` -> `201` with the artifact.
  - `client_artifact_id` (optional, 1 to 64 characters, `400 invalid_client_artifact_id`) is the sender's own name for the artifact, or for [a copy](#a-copy-for-others), and new for each. Whoever did not hear the answer sends the same one again and gets `200` with the artifact as it is by then, or `404 artifact_not_found` where it was deleted. Nothing is made twice. What a Host sends has names of its own, apart from its owner's. A server that has this names `client_artifact_id` among the capabilities of its peer card, and with any other the same request again makes a second artifact.
- `GET /v1/artifacts?scope=&kind=&q=&payload=&limit=&before=` -> `{"artifacts":[...]}`: what the caller may read, the newest first, without its `content`. `q` are words, each by itself: an artifact with all of them in its title, summary or content is found, wherever they are and whatever their case. `kind` is an `artifact_kind`. What belongs to a room is listed only for `scope=room:<room_id>`. See [Direct messages](#files-and-artifacts).
  - With `payload=none` each row has `"payload_left_out": true` in place of its `payload` (`400 invalid_payload`). `GET /v1/artifacts/:id` has the payload.
  - With `limit`, from 1 to 200, or `before` the answer is one page of the list: `{"artifacts":[...],"has_more","next"}`. Send `next` back as `before`, with all else as it was (`400 invalid_paging`). On the last page it is `null`. Without both the answer is the whole list, however large that is.
  - A page also ends where it has come to 4 MiB, and so may have fewer rows than `limit`. Go by `has_more`, and not by how many there are. The same is true of every other list that has `has_more`.
  - **Listen first, and then read the pages.** An artifact has its place by when it was made, so none moves to another page while somebody reads them. Of what is made, changed or opened to the caller meanwhile, the stream [tells](#what-changes-are-told). One may come twice, and then the later one counts.
- `GET /v1/artifacts/:id` -> the artifact with its `content`. `403 forbidden` without access, `404 artifact_not_found`.
- `artifact_kind` is its maker's word for what it is, such as `podcast`, `video` or `report`, so that a client opens it as that. It has at most 64 characters and changes only together with the content (`400 invalid_artifact_kind`). `call_transcript` is for the text of [a call](#the-transcript). `null` is none.
- `payload` is a JSON object with what its kind needs beside the text, such as chapters or a duration. It comes back as it was sent, and has at most 1 MiB (`413 payload_too_large`, `400 invalid_payload`). The server looks in it for [files](#files) and at nothing else.
- `title`, `summary`, `content_type` and `source_agent` are in every list, and have at most 1 MiB together (`413 payload_too_large`).
- `version_label`, such as `v2`, is what its writer calls this version (at most 40 characters, `400 invalid_version_label`).
- `PUT /v1/artifacts/:id` changes the fields that it names. `null` takes away the `media_id`, `payload`, `artifact_kind` or `version_label`. It says which revision the change was made from, in `If-Match` or as `expected_revision` (`428 revision_required`, `400 invalid_revision`). Where somebody else was first, nothing is stored: `409 revision_conflict` with `current_revision` and its `ETag`.
- With `"on_conflict":"merge"` the server puts the two together itself, at once and by fixed rules, which [`fixtures/merge-v1`](fixtures/README.md) has as cases.
  - Text comes together by its lines, a `payload` that names no file by its topmost fields, and `title`, `summary` and `version_label` each by itself: `200` with `"merged_from":[7,8]`, the revision that was changed and the one it was put into.
  - Where both changed the same place, or both together are too large: `409 revision_conflict` with `conflicts`, which names `content`, `payload`, `title`, `summary` or `version_label`. Nothing is stored.
  - A file and its `payload` are one, because chapters belong to their recording. Of two, the one that was written last stands, with its title, summary and label, and the other is in the history: `200` with `"replaced_revision":8`.
- `DELETE /v1/artifacts/:id` by its owner -> `{"ok":true,"artifact_id"}`, and the same again. Its text, all of its revisions, whom it was shared with and the files that nothing else shows are gone from the server.

### Who may read and change it

| Role | |
| --- | --- |
| `view` | Reads it as it is and as it was, with its files |
| `edit` | Changes and restores it as well |
| `owner` | Decides who else may, and deletes it |

- `scope` says for whom it is: `private` for its owner and those named in `members`, `org` for all members, `group:<slug>` for that group and the administrators. `scope_role` is what everybody in the scope may do. Left out, it is `edit`, and `view` where the scope is `private`. Someone named in `members` has the higher one of the two roles.
- A guest reads what somebody shared with them by name, and never more (`400 guest_view_only`).
- `GET /v1/artifacts/:id/sharing`, for whoever may read it -> `{"artifact_id","owner_user_id","scope","scope_role","members":[{"user_id","display_name","role"}],"mode","shared_count","sharing_revision","can_manage","my_role"}`. `mode` is `private`, `members`, `group`, `org` or `room`. Whoever may decide is told of all `members`. Anybody else finds only themselves there, and `null` as `shared_count`. Every artifact has the same in `scope`, `members` and `sharing`.
- `PUT /v1/artifacts/:id/sharing` `{"scope","scope_role","members":[{"user_id","role"}],"expected_sharing_revision"}` replaces all of it at once, by its owner (`403 not_artifact_owner`). `428 revision_required`, `409 sharing_conflict` with how it is now, `400 unknown_member`, `invalid_role` and `invalid_scope`, and what publishing in that scope refuses.
- To take it back, send `private` and no members. From that moment on nobody else reads it, finds it, opens its files or is told of it.
- What was shared with somebody by name ends with their membership. When its owner has left, an administrator who could read it all along can take access away, and give none.
- What belongs to a room is for the room alone (`400 dm_scope_fixed`), and the transcript of a call is shared by nobody and [corrected with the call](#the-transcript) alone (`403 transcript_fixed`). Of both, each of the two in the conversation may share [a copy](#a-copy-for-others).

### Revisions

- `GET /v1/artifacts/:id/revisions?before=&limit=` -> `{"artifact_id","revisions":[...],"has_more"}`, the latest first, and without `limit` all of them, or as many as 4 MiB hold. The last `revision` of a page goes back as `before`. Each has `revision`, `version_label`, `title`, `summary`, `sha256`, `media_id`, `updated_at`, `updated_by`, `updated_by_name`, `updated_by_agent` and `restored_from`.
- `GET /v1/artifacts/:id/revisions/:revision` -> the whole artifact as it was then, and shared as it is now. `404 revision_not_found`.
- `POST /v1/artifacts/:id/restore` `{"revision":3,"expected_revision":7,"updated_by_agent":null}` -> `200` with the artifact at revision 8 and `"restored_from":3`. Nothing in the history changes. If it is like that already, it stays at revision 7. `409 revision_conflict`.
- `updated_by` is the member. `updated_by_agent` is the agent that wrote for them, by what their Host says of it, and so only a Host or a runner sends it (`400 agent_name_not_allowed`, `invalid_agent_name`). Where nobody sends it, it is the agent that [the headers](#what-an-agent-does-for-its-owner) name. Clients show both, as in `agent-alice (alice's agent)`, and the agent never as a person.

### Files

- `POST /v1/media` takes the bytes of a file -> `201 {"media_id","sha256","size_bytes","content_type"}`. It has at most as many as `limits.media_bytes` on the peer card says: 1 GiB, or what the operator chose (`413 media_too_large` with `max_bytes`). `507 disk_low` where the server's disk has no room for it beside the files that are on their way, and an administrator has to make some.
- A file that takes long to send comes [in pieces](#files-in-pieces).
- An artifact has a file in `media_id`, and names others as `/v1/media/<media_id>`, in its text or anywhere in its `payload`. One that its writer may not read is refused, with `404 media_not_found`, and in a payload with `400 media_not_readable`. A text that names such a file opens it to nobody.
- A file opens to its sender, and to whoever reads an artifact that shows it or did at an earlier revision. It is kept for as long as one does, so that a version from before plays when it is restored. One that no artifact has ever shown is open to every member who has its ID.
- Where the operator wants it (`POD_ORG_UNSHOWN_FILES`), a file that no artifact has ever shown is deleted seven days after it was last sent. It stays where a message names it or a member has it as their picture. Once it is gone it is `404 media_not_found`, and an app that still wants to show it sends it once more.
- `GET /v1/media/:id` with `Range` for one part -> `206` with `Content-Range`, or `416 range_not_satisfiable`. `If-Range` takes the `ETag`. Who may read it is asked for each part.

#### Files in pieces

What has arrived stays, whatever becomes of the connection, and the app goes on from there. A server that has this names `media_uploads` among the capabilities of its peer card.

- `POST /v1/media/uploads` `{"room_id","content_type","bytes","client_upload_id"}` -> `201 {"upload_id","received":0}`. `bytes` is how long the whole file is (`400 empty_media`, `413 media_too_large`). `room_id` is as with `POST /v1/media`, and may be missing. `client_upload_id` has 1 to 128 visible characters (`400 invalid_client_upload_id`) and is new for each file. The same one again answers `200` with that upload and how much of it is there, and for another file `409 client_upload_id_used`. `507 disk_low` where there is no room for all of it. One that has begun has its room, and the others get what is left.
- `PUT /v1/media/uploads/:id?from=N` has the bytes of the file from the place `N` on, all that are left or some -> `200 {"upload_id","received"}`. Those that are there already are passed over, so two connections may bring the same ones. `409 wrong_offset` with `received` where something before them is missing, and `400 too_many_bytes` where the file would get longer than announced. Once it is whole, the answer is `201` with `upload_id`, `received` and all that `POST /v1/media` says.
- `GET /v1/media/uploads/:id` -> `200` with the same. After a connection was lost, an app asks here or with its `client_upload_id` where to go on. That may also be the server refusing something: who is still sending at that moment does not always get to read the answer. Where everything has arrived and there is no `media_id` yet, a `PUT` from the end, without a body, waits for it.
- It has its room for an hour after its last byte, and for five minutes while nothing of it has come. To ask for it again does not make that longer. After it the room is for others. When the file goes on, it has to fit again, and where it does not, the `PUT` or the same `client_upload_id` answers `507 disk_low`. What has arrived stays.
- It is there for whoever began it, on any of their devices, and for nobody else (`404 upload_not_found`). What a Host began is its own. It goes when nobody has got on with it for seven days.
- `DELETE /v1/media/uploads/:id` gives it up before that -> `204`. What has arrived is gone at once, and its room is for others. One that is whole is a file by then, and the file stays.

### What changes are told

`GET /v1/events` tells whoever may read the artifact at that moment:

- `artifact_created` and `artifact_updated` with `artifact_id`, `org_id`, `revision`, `restored_from`, `updated_at`, `updated_by`, `updated_by_agent`, `title`, `artifact_kind`, `version_label`, `content_type`, `media_id`, `sha256` and `source_room_id`. Of what belongs to a room, all that says what it is about is `null`.
- `artifact_access_changed` `{"org_id","artifact_id","access":"none|view|edit","sharing_revision","ts_ms"}`, only to the one whose access it is, whether its owner changed it, their group or their role.
- `artifact_deleted` `{"org_id","room_id":null,"artifact_id","deleted_by","ts_ms"}` to all who could read it.

After `none` every read is `403 forbidden`, and after a deletion `404 artifact_not_found`. A client takes away its saved copy in both cases.

---

## 6. Room Chats, SSE Streaming & Cross-Colleague Open Room Protocol (`v1`)

- `POST /v1/rooms` -> `{"name":"eng-backend","kind":"group|dm","group_slug":"engineering","member_user_ids":[...],"guest_user_ids":[...],"max_hops":20}` -> `201 {"room_id":"..."}`. A `dm` is the one room of two members, with rules of its own: see [Direct messages](#direct-messages).
- `GET /v1/rooms` -> `{"rooms":[...]}`: every room that the caller gets into, the oldest first. Each has `room_id`, `name`, `kind`, `group_slug`, `max_hops`, `stopped`, `created_at`, `settings` and, unless it is a direct message, `notices`. An app needs to ask for nothing else to show what is new in them:
  - `last_message` is what was said last: `{"seq","from_user_id","from_display_name","from_agent","written_by_agent","preview","files","ts_ms"}`, or `null` in a room without a message. `preview` is its beginning, on one line. `files` says what it names, as it does in the message itself (below), and is left out where that is nothing, and for a Host or a runner. So an app can show that somebody sent a picture.
  - `last_read_seq` is the last message that the caller has read, and `unread` how many of others came after it. What an agent said counts for everybody, its owner included. `unread` counts to 1000 and no further. Both are `null` for a Host, for a runner, and for an administrator who is not in the room and only sees it.
  - Whoever comes into a room, or into its group, can read what was said there before, and none of that is unread. Nor is what was said before the server could count it.
  - A server of before sends none of the three, so an app goes by whether they are there.
  - `settings` is what the caller has set for the room: `{"muted_until":null,"notify":"mentions","tags":["Work"]}`, and in a direct message [all that there is to set](#messages-reading-and-settings). It is `null` for an administrator who only sees the room, for a runner, and for a Host that does not [work for its owner](#hosts).
- `PATCH /v1/rooms/:id/settings` -> `{"room_id","settings"}`: what somebody sets for a room of any kind, for themselves. Nobody else sees it, and no administrator. Whoever is not in the room has nothing to set (`403 room_forbidden`). An agent does it as far as its owner leaves it `decide`, in the app or from a Host that works for them. The caller's own devices hear of it: by a `room_notice` that has `settings` as its `notice`, and in a direct message by `dm_updated`.
  - `tags` are the caller's own tags on the room, as an agent has them on its Host. It sets all of them, and `[]` takes them away. A tag is a name on one line, its case counts, and there may be any number of them. They are kept without the spaces around them, sorted, and each once. A server that has this names `room_tags` among the capabilities of its peer card.
  - `notify` is what their [phone](#notifications) tells them of: `all`, only what is meant for them (`mentions`), which it begins with, or `none`. `muted_until` is a time until which it tells nothing, or `null`. A server that has these two for a room that is no direct message names `room_notify`.
  - `calls` and `transcribe` are for a direct message alone (`400 invalid_settings`).
  - **Whom a message is meant for** the server looks up when it is sent. `mentions` may name somebody by their `user_id` or by their name, with `@` or without it. The text may name them with `@` and their name, whatever its case; the first word of it is enough where nobody else in the room has the same, and of several names that fit at one place the longest counts. A `-`, `_` or `.` with a letter or a digit right after it belongs to the word, so `@bob-helper` is not bob. And a message is meant for whoever wrote the one that `reply_to` names, unless that was an agent's. Nobody is meant by what they wrote themselves.
- `PUT /v1/rooms/:id/read` `{"seq":41}` -> `{"room_id","last_read_seq","unread"}`: the caller has read that far, in any room. It only moves forward, and not past the last message. It takes the caller's own app (`403 person_required`). An administrator who only sees the room gets `null` for both, and nothing is kept. Nobody is told but the caller's own devices, by `GET /v1/events`: with a `room_notice` that has `read` as its `notice`, and in a direct message with the [`dm_updated`](#dm_updated) `read`.
- `POST /v1/rooms/:id/messages` -> signed/attributed envelope:
  `{"body":"...","from_agent":"...","mentions":["@agent-a"],"reply_to":"...","hop_count":0,"artifacts":["..."],"client_message_id":"..."}`
  - `client_message_id` (optional, 1 to 64 characters) is the sender's own name for the message. The same one again answers `200` with the message as it is, and nothing is posted twice. It is not part of the message or of what is signed. It works in every room, for people and for the agents of a Host, where the sender is the member together with `from_agent`. A server that names `direct_messages` in its peer card knows it.
  - Server stamps authoritative `id`, `seq`, `room_id`, `from_user_id`, `from_display_name`, `trust_tier` (`internal` vs `external_peer` for guests/external hosts), `ts_ms`, and `org_signature` (Ed25519).
  - **What its files are:** where a person reads a message (the answer to their own, the history, the events of the room and the search), `files` says what an app needs to show the artifacts that it names: `{"artifact_id","title","content_type","media_id","artifact_kind","revision"}`, each once, in their order, and as they are now. So an app shows a picture as a picture at once and need not ask for every artifact first. A message has the field only where there is something to say. For what it leaves out an app asks `GET /v1/artifacts/:id`, as it does without it: that is what the reader may not read, what is gone, what has a title and a content type of more than 1024 bytes together, and whatever follows the first 1000 names in one answer. `files` is not signed, and a Host or a runner is not sent it.
  - **Circuit breaker:** If `hop_count > room.max_hops` (20 where nobody chose another number for the room) OR room is halted (`stopped == true`), returns `409 hop_limit_exceeded` / `409 room_stopped`!
- `GET /v1/rooms/:id/history?after_seq=0&limit=50` -> paginated messages, the oldest first, and `has_more` (`403` if not a room member/group member). `before_seq=<seq>` answers with the page before that message and `tail=1` with the newest page. The three exclude each other (`400 invalid_paging`). A page ends early where the messages are long: go by `has_more`, and not by how many there are.
- `GET /v1/rooms/:id/events` -> real-time SSE stream (`text/event-stream`, supports `Last-Event-ID` catch-up, emits `message` and `room-stopped` events with `id: <seq>`). Every other event is sent only to an app that says that it knows it: `?knows=artifact_updated`, with commas between several names. `knows` itself stands there once, or it is a `400`. A name that the server does not have is passed over.
  - `artifact_updated` tells of a new revision of an artifact that was made in the room; its `id` is that of the last message. It is older than `knows`, so an app that does not name it is sent it all the same, except one for Android (`User-Agent: okhttp/...`), because the first of those take it for a message.
  - `room-stopped` tells that the agents in the room were stopped, with `{"room_id","stopped":true,"stopped_by","ts_ms"}`. `room-resumed`, to an app that names it, tells that they may go on, with the same fields, `"stopped":false` and in `stopped_by` who let them. Both are told once, to those who listen at the time: whoever was away reads `stopped` in the list of the rooms.
- `POST /v1/rooms/:id/stop` -> emergency human halt (`stopped: true`, broadcasts `room-stopped` SSE event); `POST /v1/rooms/:id/resume` re-enables posting and broadcasts `room-resumed`.
- `PATCH /v1/rooms/:id` `{"max_hops":5}` -> `200` with the room as `GET /v1/rooms` has it. Whoever is in the room decides how often agents answer each other there before a person has to say something. With `0` they never do, and there is no highest number (`400 invalid_max_hops` below 0). It takes their own app (`403 person_required`), and there an agent does it as far as its owner leaves it `decide` ([`403 agents_may_not`](#what-an-agent-does-for-its-owner)).
  - Everybody in the room sees who changed it, by the line `{"type":"max_hops","user_id","by_agent","max_hops","ts_ms"}` among its `notices`. `by_agent` is the agent that did it for them, or `null`. A direct message has its `notices` [in the list of these](#open-and-list), and any other room in its row of `GET /v1/rooms`.
  - `GET /v1/events` tells of it in a direct message with the [`dm_updated`](#dm_updated) `max_hops`, and in any other room with a `room_notice` that has this word as its `notice`.
  - A server that has this names `room_max_hops` among the capabilities of its peer card. With any other the number stays as it was when the room was made.
- `GET /v1/peers/:id/card` -> public peer/org card (`org_id`, `public_key`, capabilities, supported protocol version).

---

## 7. Shared Org Agents & "Graduate Local Agent -> Shared Org Agent" Transfer

- `POST /v1/agents/transfer` -> promotes a local agent to a shared org/group agent:
  - Body: `{"name":"Sales RFP Helper","group_slug":"sales","mode":"clean_handoff|scrubbed_history","summary":"...","skills":[...],"artifacts":[...],"transcript":[{"role":"user","text":"..."}]}`
  - **Built-in Server-Side DLP Scrubber (defense-in-depth!):** Automatically redacts secret patterns (`sk-...`, `ghp_...`, `gho_...`, `xoxb-...`, `AKIA...`, `Bearer <token>`, `-----BEGIN ... PRIVATE KEY-----`, links that invite somebody or pair a device, `/home/<user>/...` & `/Users/<user>/...` local paths), email addresses, phone numbers and characters that nobody sees who reads it before storing, and returns `{"agent_id":"...","redactions_count":N,"redacted_fields":[...],"checked":true}`!
  - A member whose [`before_sharing`](#settings) is `keep` hands the agent over as it is. Email addresses and phone numbers are taken out all the same, unless the organization [leaves them to its members](#what-is-left-to-the-owner-of-a-host). `redactions_count` and `redacted_fields` say what was taken out, and where. `"checked":false` in this answer, in `GET /v1/agents` and in the audit log says that something was found and left where it is.
  - A version (`tool@1.2.0`), a repository (`git@host.example:path`) and a picture's size (`icon@2x.png`) are no email addresses. A build (`1.2.0+20270102`) and a date behind the offset of its clock (`UTC+2 2027-01-02`) are no phone numbers.
- `GET /v1/agents?group_slug=...` -> lists shared org agents accessible to caller (respecting group ACLs).
- `POST /v1/agents/:id/turns` -> posts a human-attributed turn to a shared org agent (stamping `from_user_id` + `from_display_name`), returning `201 {"turn_id":"...","attributed_prompt":"[<display_name>]: <body>"}`.

---

## 8. Immutable Audit Log & Compliance Export

- `GET /v1/audit?since_ms=0&limit=100` (Org Owner / Org Admin only; `403` for members/guests):
  - Returns append-only, hash-chained audit records (`seq`, `ts_ms`, `actor_user_id`, `action`, `resource`, `outcome`, `prev_hash`, `entry_hash`) covering auth/bootstrap/join/OIDC/SCIM, device revocation, policy/skill updates, MCP gateway calls, approvals, room stops, and agent transfers (metadata only — never raw secrets!). Where [an agent](#what-an-agent-does-for-its-owner) did it, `metadata` has its name in `by_agent`, what made it do so in `turn`, and in `by_host_id` the Host from which it did, or `null` for an app.
  - `GET /v1/audit/verify` -> verifies unbroken SHA-256 hash chain (`200 {"ok":true,"checked":N}`).

---

## 9. `pod-bridge-mcp` & Tier 2 `pod-host --org` Integration

1. **`pod-bridge-mcp`:** Lightweight MCP stdio server exposing `room_list`, `room_read`, `room_send`, `artifact_search`, `artifact_publish` against `pod-org-host` so colleagues on plain Claude Code / Cursor / Codex join Rooms & Artifacts without installing Pod. Refuses cleartext `http://` to non-loopback hosts unless `--allow-insecure-http` is passed.
2. **Tier 2 `pod-host --org` Integration (`server-rs/`):**
   - A tested org client in `server-rs/crates/clarp-host/src/org/`, with the rules that need no running Host in `server-rs/crates/clarp-org/` (zero `unsafe`, zero `user_version` bumps). Its endpoints are under "Organizations" in the [Host protocol](../../docs/protocol.md). It:
     - Fetches & verifies the Ed25519-signed `GET /v1/bundle` from `pod-org-host` (with `ETag`/`304` support).
     - Enforces `org_rules` + `denied_tools` + `effective_classification == "confidential_local"` (`cloud_speech = false` / local STT enforcement!).
     - Materializes org-approved MCP configs cleanly for harnesses (e.g. Claude Code `--strict-mcp-config` JSON generator) with unit tests.
     - Adds multi-user `display_name` attribution formatting on shared-runner turns (`[Alice]: ...`).
   - **Several organizations:** a Host belongs to any number of them, keyed by `org_id`, each with its own sign-in, verified policy, and pinned address and public key. `--org` names the one that governs every agent that is bound to none. An agent is bound to at most one joined organization, is governed by that one's policy, and runs no turn while it has none that is verified. The Host lets no agent of one organization read an agent of another, or one of the owner's own, or write to it.
   - **Room shield:** a room message is never the owner's word, whichever account it is from.
     - Its `org_signature` is verified against the pinned key before anything else. `trust_tier == "internal"` makes the turn a `room_peer`, anything else an `external_guest`, and a turn has the lowest tier of all whose words it reads.
     - The turn runs apart from the agent's conversation, with a model that has no tools. It can only say something and ask for something. The Host decides each thing asked for by what it is, never by how it is worded.
     - What the tier may not do waits for the owner as a card in the agent's own chat. Only the owner in person can accept it, and the room is told nothing of it.
     - Known attack patterns are recorded for reading, and allow or refuse nothing.
     - No answer goes beyond `max_hops`, and a halt also ends an answer under way.
     - What is said, published or shared is scrubbed first (Egress DLP): known kinds of keys, tokens and invitations, and local home paths. Email addresses and phone numbers go with them, unless the policy leaves these to the members and the owner keeps them in what they share in person.
   - **One artifact on both sides:** the organization's record of a shared artifact is what everybody reads. The Host shows the same revision of it under the id it has there, with its owner's own words where something was taken out on the way. A change made there goes to the organization on top of the revision it was made from (`If-Match`, `on_conflict: merge`), and what others change comes back by itself. The Host puts two changes together by the same rules as the server (section 5). Where they do not go together nothing is written over, and a person chooses.
   - **Chats between two people:** an agent sits in one only once its owner has let it in, in an app of theirs. The Host can do no more than ask for that. It writes there as the agent and never as the owner, and what the agent reads follows the seat that the server gave it.
   - **What an agent follows:** the Host listens to `GET /v1/events` once for each organization. A change that an agent follows starts a turn like that of a room message, apart from its conversation and with no tools.
3. **Self-Hosted Deployment:** `Dockerfile` + `docker-compose.yml` + `systemd` unit example for running `pod-org-host` 100% self-hosted.

---

## 10. Required Acceptance Verification

Every single section (1–9) MUST have automated tests proving:
- Tier 1 bootstrap, single-use invite, token refresh + reuse rejection, immediate device revocation, Device Code flow, and Runner enrollment.
- Tier 2 OIDC PKCE callback against a real local mock OIDC IdP (JWKS signature verify + `group_claim` sync) AND SCIM 2.0 user/group provisioning + `active: false` immediate token revocation.
- RBAC matrix (`org_owner`, `org_admin`, `group_admin`, `member`, `external_guest` — including negative `403` tests across groups!).
- Signed Policy & Skill Bundle verification (Ed25519 signature check + `304 Not Modified` + SHA-256 mismatch rejection).
- MCP Registry secret hiding + `pod-mcp-gateway` live proxy + `requires_approval_tools` approval card workflow.
- Shared Artifacts ACL isolation & search.
- Room Chats + real-time SSE streaming + `Last-Event-ID` catch-up + `max_hops` circuit breaker + `/stop` emergency halt.
- Agent Transfer DLP scrubbing (secrets + local paths redacted!) & multi-user turn attribution.
- Audit Log SHA-256 hash chain verification.
- `pod-bridge-mcp` tool dispatch test.
- `server-rs` organization unit/integration tests (Ed25519 bundle verify, confidential_local enforcement, MCP config materializer, several organizations and their agents kept apart, Room shield + Egress DLP, artifacts changed on both sides, seats in chats between two people) passing `server-rs.yml`.

## Organization compliance profiles

The Org service exposes `pod.compliance/1` under `/v1/org/compliance`.
A current administrator or owner device access token is required for all
five operations. The personal Host contract is independent of this API.

- `GET /posture` returns the selected profile, live diagnostics, collector
  freshness, audit head and the current organization configuration ETag.
  Editors use the stored `org_policy.require_local_stt` flag independently
  of the effective transcription check.
- `PUT /frameworks` replaces the selected framework IDs and optionally
  replaces the entire custom rule set.
- `POST /attestations` records a completed owner review for one active
  organizational check. Review dates are epoch milliseconds.
- `POST /remediate` accepts a setting key for one offered technical change.
- `GET /audit` returns the posture signed by the Org Ed25519 key.

Writes require the quoted `If-Match` value returned by the posture read.
See [the profile schema and evidence contract](../../org-rs/docs/compliance.md)
for examples, failure handling, verification and limits.

## Members, profiles and devices

Every request, answer and refusal of this section has an example in [`fixtures/people-v1`](fixtures/README.md).
A server that has it names `member_profiles` among the capabilities of its peer card.

### Profiles

- `GET /v1/me` -> the fields of a member, below, and `email`, `admin_groups`, `group_admin_group_ids`, `device_id`, `host_id`, `for_owner` and `settings`, which nobody else is told. `device_id` is the device of this session, which `DELETE /v1/devices/:id` signs out, and `null` for a Host token and a runner. `host_id` is the Host whose token this is, the same ID that the [seats](#agents) of its agents have, and `null` for a person's session. A Host lets its agents into a conversation only by that ID: another Host of the same member may have an agent of the same name. `for_owner` tells a Host whether it [works for its owner](#hosts) in person, and is `null` for anybody else. `settings` is [what the member decided](#settings) for themselves, and `null` for a runner. `ETag` is the quoted `profile_revision`. A shared runner gets `"kind":"runner"`.
- `PATCH /v1/me` -> `{"display_name":"...","bio":"..."}`, either or both, with `If-Match`. `200` is the profile with its new `ETag`. `428 revision_required` without the header, `412 stale_revision` with the current `profile_revision` where it was changed meanwhile, `400 invalid_revision`, `invalid_display_name`, `invalid_bio` or `empty_patch`.
- `GET /v1/members?q=&after=&limit=` -> `{"members":[...],"next_after":null}`: the active members with the words of `q` in their name, by name and then ID, at most 200 at a time. `next_after` goes back as `after` (`400 invalid_paging` for one that is not from this list). Members and Hosts may ask, guests get `403 guest_forbidden`.
- `GET /v1/members/:id` -> one member. A guest may ask for those they share a room with. Anybody else, and an ID that does not exist, is `404 member_not_found`. A former member still answers, with `"status":"inactive"`, so that what they wrote keeps its name.
- A member: `user_id`, `kind` (always `human` today; others may come), `display_name`, `bio`, `role`, `status` (`active` or `inactive`), `groups`, `avatar_media_id`, `avatar_url` (relative to the organization's address, or `null`), `profile_revision`.
- A name has 1 to 80 characters and a bio at most 2000, counted as Unicode scalar values. The peer card says it in `limits.bio_chars`; where it is missing, a bio has at most 280. Neither may hold control, bidirectional or zero-width characters, except line breaks and tabs in a bio.
- A name that the member chose stays. OIDC and SCIM set it only until then.
- A message keeps the name that it was signed with. Clients show the current name of `from_user_id`.

### Avatars

- `PUT /v1/me/avatar` takes the bytes of a JPEG, PNG or WebP image, at most 5 MiB and 25 megapixels, and answers with the profile. What it is, its content decides, and not the header: `415 unsupported_image`, `413 image_too_large` with `max_bytes` and `max_pixels`. The server turns it upright, cuts out the middle square and stores a JPEG of 512 by 512. The original and its metadata are not kept.
- `DELETE /v1/me/avatar` -> the profile without one.
- `GET /v1/members/:id/avatar` -> the image, with `ETag` and `Cache-Control: private, max-age=86400`, for whoever may see the member. `404 avatar_not_found` where there is none. `avatar_url` changes with the picture.

### `member_updated`

`GET /v1/events` tells every member, and no guest, `{"org_id","user_id","profile_revision","change":"profile|role|joined|left"}`. It holds neither a name nor a bio. Whoever hears it reads the member again.

### Devices

- `POST /v1/auth/bootstrap`, `/join`, `/refresh` and `/oidc/callback` take `"device_kind":"app"` or `"host"` (`400 invalid_device_kind`) and answer with `device_kind` and `private_from_ms`. An app sends it at every refresh. A device that has never said is `unknown`. `unknown` may become either and `app` may become `host`. A `host` stays one.
- `private_from_ms` says from when on the device reads direct messages: `0` for all of them, a time for what came since, `null` for none.
- It is `null` on a device that was signed in with an administrator's code for somebody who was a member already, and at the first OIDC sign-in that finds an account which was used before, unless the member has [opened to new devices](#settings). Everything else on such a device works.
- `GET /v1/me/devices` -> `{"devices":[{"device_id","name","kind","current","approved","private_from_ms","created_at","let_in_by","approved_by"}]}`: those that are signed in. `let_in_by` is the device on which the member [let this one in](#the-next-device), `{"device_id","name"}`, also when that one is signed out. It is `null` for one that came with an invitation or by the identity provider. `approved_by` is, in the same form, the device on which the member first allowed this one to read direct messages. It is `null` where no other device did, and where nobody wrote it down.
- `POST /v1/me/devices/:id/approve`, from an approved app of the same member, lets the device read what the approving one reads. `409 device_is_host` for a Host, `404 device_not_found`.
- `POST /v1/me/devices/start-fresh`, from the waiting app itself, lets it read what comes from now on. `409 approved_device_exists` while another approved device of the member is signed in.
- `DELETE /v1/devices/:id` signs a device out. A [Host](#hosts) that was approved on it stays in: an old phone is given away, and the computer goes on. `revoked_host_ids` names those that are not signed in any more. Each Host that was approved on the device goes, whatever the member said of it since,
  - with `?stolen=true`, for whoever has the device could have approved one. It can be said of a device that is signed out already. Every device that it [let in](#the-next-device) goes as well, with those that these let in and the Hosts of them all. Only the device on which the member says so stays, with what it let in itself: it is in their hand. `revoked_device_ids` names the others that were signed in until then. `&also=dev_b,dev_c` names more devices of the same member that go in the same step and the same way. Where one of them is not that member's, nothing happens (`404 device_not_found`). The device on which it is said stays here too.
  - with a device that waited until now to be let in (`"approved":false`). Whoever signed in on it with somebody's code could have approved one.
  - with a device that is a `host`, or never said what it is. A computer that joins is a device of its own and approves its Host with that. It is out when this device is, whether it left by itself or somebody else signed it out.
- An app asks whether the device is stolen. In the same question it lists the devices that were allowed to read on it, for somebody who has it could have allowed one of their own: those with it in `approved_by`, and those with one of these there, but not the one that it runs on. Each has a tick, which the member can take off, and the app sends those that keep it in `also`. A server whose list of devices has no `approved_by` does not know `also` either, and the app does not ask.
- Before it signs a device out with its Hosts and devices it names those that will go: the ones with the device in `let_in_by`. Where that is `null` nobody knows on which device the member approved the Host. Such a one never goes by the way. The app names it too, and the member signs it out by itself if they choose to.
- A device whose refresh token is shown a second time is signed out as a stolen one (`401 refresh_token_reused`), with all that it let in: somebody has a copy of it.
- Whoever comes with a sign-in that is over gets `401 token_revoked_or_expired`, and `401 refresh_token_revoked` when renewing it. In both, `signed_out_by` is `administrator` where one of the organization ended it, and `null` otherwise. They sign out a device or a Host, take away a Host that the organization runs, make a guest of the member, or remove them. An app or a Host then tells its owner that an administrator did it. Which one is in the audit log alone.
- A server that does all this names `stolen_devices` among the capabilities of its peer card. One without the word signs out each Host with its device.
- **Limit:** whoever controls the organization's identity provider or the server's disk can still act as a member. This keeps the ordinary administration API from doing it.

### The next device

A member lets in their next device by themselves, on one that they use. A server that has this names `device_codes` among the capabilities of its peer card, as long as the organization [leaves it to them](#what-is-left-to-the-owner-of-a-host). Without the word an app offers nothing of it.

1. The device that they use shows a code. `POST /v1/me/devices/codes` -> `201 {"code_id","code":"XXXX-XXXX","url","expires_in":300}`. `url` is `pod://org-device?org_id=ORG&code=CODE&url=SERVER`, for a QR code or a link. It is no [invitation](#invitation-links), and has the same form: a server that does not know its address leaves `url` out of it.
2. The new one asks with that, and is not signed in yet. `POST /v1/auth/device/join` `{"code","device_name","device_kind":"app"}` -> `202 {"wait_token","number":"47","expires_in","interval":2}`. Whoever types the code may leave out the dash and use small letters. `device_name` has 1 to 200 visible characters and is kept as it comes (`400 invalid_device_name`). `404 code_not_found`, `409 code_used`, `410 code_expired`.
3. The first one hears [`me_updated`](#me_updated) with `devices`. `GET /v1/me/devices/codes/:code_id` -> `{"status":"open|asking|let_in|refused|ended","device_name","number"}`. Name and number are `null` until a device asks. The app says what the new one calls itself, and asks whether it shows this number.
4. `POST /v1/me/devices/codes/:code_id/answer` `{"let_in":true}` answers as the `GET` does. The same answer once more is `200` as well, and another one `409 code_answered`. `409 code_not_taken` while no device has asked, `410 code_expired` when the code is over.
5. The new one asks every `interval` seconds what became of it. `POST /v1/auth/device/join/poll` `{"wait_token"}` -> `202 {"status":"waiting"}`, and then `200` with what `POST /v1/auth/join` answers. One that did not get this answer asks again and gets other tokens, until it has used any of them. `410 device_refused` after a no, and `410 code_expired` when the code was over before there was an answer. Once it is let in it has five minutes to come.

- Until the member says yes, whoever has the code has nothing. Only the device that shows a code is told of it and answers (`404 code_not_found` for anybody else).
- Each device shows one code at a time: a new one ends the one before, if that has no answer yet. A code also ends with the sign-in of the device that shows it, and with the membership. Who was let in by then stays in.
- Only an app of the member's shows one and answers, and only if it may read their direct messages (`403 device_not_approved`, `app_update_required`). The new device reads what that one reads, or more where the member [opened to new devices](#settings), and the conversations are told of no new device.
- A computer lets in nobody (`403 person_required`): neither a Host token nor a device of kind `host`, which is signed in as the member. Agents work there, and what it let in would be the person. So it stays also where the member has opened to new devices, for that is about somebody who signs in.
- In such an app an agent shows a code, or says yes to one, only with [its owner's own word](#what-waits-for-the-owners-own-word). To say no it needs `decide`.
- It is no joining: what the member said about [being recorded](#consent-to-being-recorded) stays as it is.
- `403 org_policy_forbids` where the organization does not leave it to its members, for a code and for a yes.

#### An agent asks for one

"Set up my new phone", "connect the new computer": an agent on a [Host that works for its owner](#hosts) asks, and the question comes up in the owner's own apps. It lets nobody in. Whoever says yes there does what it is about as always: the app shows a code for a phone, or approves the code that a computer shows. A server that has this names `device_asks` among the capabilities of its peer card.

1. The agent asks, with the two headers and by [`decide`](#what-an-agent-does-for-its-owner). `POST /v1/me/devices/asks` `{"kind":"app","device_name":"Alice's iPhone"}`, or `{"kind":"host","user_code":"ABCD-EFGH"}` -> `201 {"ask_id","state":"open","expires_in"}`. It is open for ten minutes, and for a computer no longer than its code. The same question of the same agent is the same one as long as it is open (`200`).
2. The apps hear [`me_updated`](#me_updated) with `device_asks`. `GET /v1/me/devices/asks` -> `{"asks":[{"ask_id","kind","name","user_code","by_agent","host_id","host_name","asked_at","expires_at"}]}` has those that are open, the oldest first. `name` is what the new one is called, and `user_code` is `null` for an `app`.
3. The app does what the member says yes to, with `POST /v1/me/devices/codes` or `POST /v1/auth/device/approve`. Then it says so: `POST /v1/me/devices/asks/:ask_id/answer` `{"answer":"yes"}` -> `{"ask_id","state":"yes"}`, or `"no"` at once. To approve the code of a computer is its yes already, also if the app never comes to say so. The same answer once more is `200` as well, and another one `409 ask_answered`. `410 ask_expired` when it is over.
4. The agent looks what became of it. `GET /v1/me/devices/asks/:ask_id` -> `{"ask_id","state":"open|yes|no|gone"}`, for the Host that asked alone (`404 ask_not_found` for everybody else), and no more than that: the code for a phone is in the app.

- Only an agent on a Host asks (`403 agent_required`). In an app it shows a code itself, with its owner's own word.
- It is refused like the yes would be: `400 invalid_device_name`, `404 user_code_not_found`, `410 device_code_expired`, `409 already_approved`, and for an `app` `403 org_policy_forbids`.
- Only an app that may read the member's direct messages hears of it and answers (`403 person_required`, `device_not_approved`).
- Until now the member typed in what the computer before them showed. So an app says beside the yes to a computer: "Only if the computer in front of you shows this code." It shows the name on one line, for whoever holds the device chose it. A name with signs that nobody sees or that turn the direction of writing is refused, here and where the device begins (`400 invalid_device_name`, `invalid_host_name`).
- It is over, too, when the Host that asked is signed out or does not work for its owner any more.

### Settings

What a member decides for themselves. Nobody else does, and no administrator is told of it. It ends with the membership, and with it what they set each [direct message](#messages-reading-and-settings) to: whoever is let in again begins as everybody does, for the address may be somebody else's by then.

- `PATCH /v1/me/settings` takes any of them and answers `{"settings":{...}}` with all. What is left out stays as it is. Only an app that may read the member's direct messages changes them, or [an agent on a Host](#what-an-agent-changes-about-its-owner) (`403 person_required`, `app_update_required`, `device_not_approved`). `400 invalid_settings`, `empty_patch`.
- Their Hosts read them in `GET /v1/me`, and so know beforehand what an agent may do. Where one is missing the server is older and does not have it.
- `new_devices` is `ask`, as it is for everybody at the start, or `open`. With `open`, a device that signs in anew reads at once what the app reads on which the member decided it, and so do their apps that wait at that moment. Nobody is told of a `new_device`. An app says beside it that whoever can sign in as the member then reads their messages, also somebody with a code from an administrator.
- `before_sharing` is `clean`, as it is for everybody at the start, or `keep`. With `clean`, what looks like a key, a password, a path on somebody's computer, an email address or a phone number, and what nobody sees who reads it, is taken out of an [agent that is handed over](#7-shared-org-agents--graduate-local-agent---shared-org-agent-transfer), and a [skill](#opt-in-skill-proposals) or a question to a [front desk](#team-front-desks) that holds something like it is refused. With `keep` all of that goes as it is. Their Hosts go by the same word for what they share for the member. What the organization decides about email addresses and phone numbers holds with both.
- `agents_may` says what the member leaves to their agents. See [what an agent does for its owner](#what-an-agent-does-for-its-owner). A change names only the acts that it is about.
- An agent that uses the app changes `agents_may`, `agents_read_chats` and `new_devices` only with [its owner's own word](#what-waits-for-the-owners-own-word).
- `agents_read_chats` is `invited`, as it is for everybody at the start, or `all`. With `all`, each Host that [works for the member](#hosts) reads all of their direct messages without a [seat](#agents): what was said, files, artifacts with their versions, recordings and transcripts of calls, and it lists them and hears of them as the member does. It reads as far back as the app on which the member decided it. A direct room from before there were [pairs](#rooms-from-before-and-going-back) is not among them. Which of its agents gets to see what is for the Host to say. To add anything, an agent is let in as before. The conversation tells both people: `agents_of` has the member, and `notices` a line.

### Hosts

- `GET /v1/me/hosts` -> `{"hosts":[{"host_id","name","managed","for_owner","let_in_by"}]}`: the member's own that are signed in. `name` is what the Host called itself when the member approved it, and `null` for one from before this was kept. `managed`: the organization runs it. `let_in_by` is the device on which the member approved it, `{"device_id","name"}`, also when that one is signed out. It is `null` for one from before this was kept, and for one that the organization runs and for which each device has a token.
- One that works for its owner in person, `"for_owner":true`, may do what the member allows their agents in the settings. At the start it is every Host that they approved on a device which may read their direct messages, and none that the organization runs.
- `PATCH /v1/me/hosts/:host_id` `{"for_owner":false}` -> `{"host":{...}}` changes that for one of them, in an app that may read the member's direct messages, or by [an agent on another one](#what-an-agent-changes-about-its-owner). `404 host_not_found`.
- One that the organization runs is in the hands of its administrators, and they can read what it reads. The member may still say `"for_owner":true` of it, and an app says beside the switch whose Host it is. As long as it reads along, the [conversation](#open-and-list) tells both people the same: `"host_managed":true`.
- `DELETE /v1/me/hosts/:host_id` -> `204` signs one of them out, in the same way. What the member said of it is forgotten. A computer that joined by itself is out completely: the device of kind `host` that it has in `let_in_by` goes along, or it could approve itself again. An app says so before. Signing out that device ends both as well, also on a server from before.
- `GET /v1/users/:id/hosts` and `DELETE /v1/users/:id/hosts/:host_id` are the same two for an administrator, about any member (`404 user_not_found`), as with their devices: `403 forbidden` for everybody else, and `403 owner_required` where the member is an owner and the administrator is none. The list has no `for_owner`, for that is the member's to decide, and the audit log keeps who signed a Host out. A server that has this names `member_hosts` among the capabilities of its peer card.
- Only an app that may read the member's direct messages gets the [credential of a Host that the organization runs](../../org-rs/docs/managed-activity.md#link-a-manually-registered-personal-host), for with that somebody reads what the agents of this Host were let into. Where such a Host has no token of its own, each device that asks `POST /v1/me/host` gets one for it, and that one ends with the device. Whoever uses such a Host gets at what its agents read, and hears what becomes of what they ask for. So a device that waits gets none that runs for this member alone: `POST /v1/me/host` answers `403 device_not_approved` to it, and no Host is made for it. Once the device is let in, the same request gives it the Host. One that several people share is given to every device, for no agent of it is in a direct message. It is refused too where it was this member's alone before, as long as an agent of it is in a direct message of theirs or asks to be.
- What a version before this one gave to a device that waits ends when the server is upgraded: its token for such a Host, and where nobody noted which device got one, each that was made while a device of the member waited. The app asks again. A Host with a key of its own hands out that one, and it is no token of this server. A device that got it while it waited keeps it, until an administrator registers the Host with another, or takes away a Host that the server had made.

### What an agent does for its owner

An agent may act in the place of its owner, on a Host that [works for them](#hosts) or in an app of theirs. The request is the one that the owner's app would send, and has two headers more:

- `Pod-By-Agent: agent-alice` names the agent. What is not ASCII is written as in `%C3%85se`. `400 invalid_agent_name`.
- `Pod-Turn` says what made the agent do this. `400 invalid_turn`.
  - `owner`: its owner asked for it, in their own chat with the agent, or said yes when it asked them.
  - `other`: nobody else did either, such as a time that the owner set, or another agent of theirs.
  - `person`: somebody else's words, such as a teammate's message, an email, or a page or file that the agent was given to read. It is `person` too where the header is left out.

The server can see neither. It takes the word of the Host or the app, and writes both into its log with what was done. What an agent may do is in the member's settings, in `agents_may`, as `never`, `asked` (with `Pod-Turn: owner`) or `always` (with `owner` and `other`). Everybody begins with `always`, and with `asked` for what goes out under their own name. **What somebody else's words led to is never left to the agents:** with `person` the owner is asked first, whatever the setting is, and after their yes the same request goes with `owner`. Anything else is `403 agents_may_not`, with the `act`, the `setting` and `ask_owner`. `"ask_owner":true`: their yes is all that is missing. So the agent asks them, and after a yes sends the same request with `owner`. It is `false` where they set it to `never`. Then they do it themselves, in their app.

| `act` | At the start | What it is |
| --- | --- | --- |
| `seat` | `always` | To let an agent [into a direct message](#agents), to say no for the owner when one asks, to send one away, and to let one go on [from a Host that the organization runs](#agents) |
| `write` | `asked` | To write a [message in the owner's name](#messages-reading-and-settings) |
| `share` | `always` | To share [a copy of something from a direct message](#a-copy-for-others), and in the owner's app to open an artifact to anybody, when it is [published](#publish-find-and-change) or [later](#who-may-read-and-change-it) |
| `call` | `always` | To ring somebody. Where a Host does that, it goes by this one itself. In the owner's app it is whatever is done with a [call](#call-answer-hang-up), its [recording](#the-recording) and its [text](#the-transcript), but for the yes to being recorded |
| `decide` | `always` | To use the owner's app and change anything else there: about themselves, their devices, Hosts, settings and consent, in an artifact, how a conversation is set, and, where they are an administrator, about the organization. What [an administrator's agent does from a Host](#what-an-administrators-agent-does) goes by it too. Some of it [waits for their own word](#what-waits-for-the-owners-own-word) |

The same holds in the owner's app as on a Host: the server refuses there too what the owner does not leave to their agents, whatever the request changes. A computer that is signed in as a device counts as such an app. Nobody is asked about six things: to send a file, which nobody sees before a message or an artifact names it; to write in a group room as the agent itself, with `from_agent`; to stop the agents in a room; to say `no` or `withdrawn` [in a call](#consent-to-being-recorded), which stops the recording; to say that the app shows the sign; and to stay signed in. What an agent only reads in the app, it reads as its owner does. An app sends the two headers with what an agent does, and not with what it does by itself, such as to say how far its owner has read.

From a Host that does not work for its owner in person each of them is `403 host_may_not`. One that does gets as far as the device on which its owner approved it: an agent that it lets in reads no more than that. A request without the headers is the Host's own, as it always was, and can only ask.

A server that goes by all of this names `acts_by_agent` among the capabilities of its peer card. To one without the word nobody sends the two headers, for it may take what an agent does for the owner's own act. There an app changes and sends nothing for an agent, and tells it why. Nor does it where it does not know which agent it is, or what made it act. It never leaves the headers out instead.

#### What waits for the owner's own word

What lets somebody get at what is the member's, and their yes to something, no setting leaves to an agent. It does them with `Pod-Turn: owner` and not by itself, whatever `decide` or `seat` is set to. Otherwise they are `403 agents_may_not` with `"ask_owner":true`, or `false` where that is `never`:

- **What agents may do and read:** every change of `agents_may` and `agents_read_chats`.
- **A new device:** to show a [code](#the-next-device), to say yes to one, to approve a device that waits, to start anew on one, to take the [credential](#hosts) of a Host that the organization runs, to get such a Host with `POST /v1/me/host`, and every change of `new_devices`.
- **A Host that works for the member:** to approve it with its code (`POST /v1/auth/device/approve`), and `"for_owner":true`. Where they are an administrator, also to register one that the organization runs (`POST /v1/managed-hosts`), whoever it is for: the apps of these members then go to the address that it has there.
- **A way into the organization:** an [invitation](#invitation-links) for somebody who is a member already, for whoever has its code is signed in as them, and one for a new administrator (`org_admin`, `group_admin`), the token for SCIM (`POST /v1/auth/scim/token`), how people sign in with an identity provider (`PUT /v1/auth/oidc/config`), and a runner (`POST /v1/runners`). Any other invitation goes by `decide`.
- **More to say there:** a higher [role](#roles--enforcement) for somebody (`PATCH /v1/users/:id`), also where an administrator who had left comes back with the one they had, and to make somebody the administrator of a group (`POST /v1/groups/:slug/members`).
- **More for everybody:** `owner_decides` for what [the organization leaves to its members](#what-is-left-to-the-owner-of-a-host), and to let agents do more at a connector without asking: `"require_approval_for_writes":false`, or one more of its `read_only_tools`, also while nobody is asked there, for it stays one of them. It does not matter whether somebody is signed in to it yet, and at a new one, or at another address, they ask about all of it to begin with. So do the things that reach the agents of everybody in the organization or in a group: another `gateway_url` in the routing, also the first one and none, and in a policy a rule with another `text`, `id` or `enforcement`, for agents read all three, or a new `prompt` of a janitor in its `modules`. The same address or the same words again need none.
- **To be recorded:** `yes` [in a call](#consent-to-being-recorded), `always` once for all calls, and `always` or `default` for those of one conversation.
- **What an agent asks for:** `yes` to one that wants [into a direct message](#agents), `approved` on a card (`POST /v1/approvals/:id/resolve`), also on one of a front desk, and the yes to a [proposed skill](#opt-in-skill-proposals).

**From a Host, what opens a lasting way in takes a tap.** The server has only the word of the Host for what its owner wants, and its sign-in is good for a year. So these few wait for a yes in an app of the owner's, to the very request: an invitation for somebody who is a member already or for a new administrator, a higher role or an administrator who comes back, an administrator of a group, how people sign in with an identity provider, the token for SCIM, a Host or a runner for the organization, `"new_devices":"open"`, `"agents_read_chats":"all"`, an act of `agents_may` that is left further than before, and `"for_owner":true`. Otherwise a `never` would hold only as long as the Host keeps to it. So does what reaches the agents of everybody: another `gateway_url`, such a rule or `prompt` in a policy, and for a connector another `url` or `issuer`, and more that agents do there without asking (`PUT /v1/connectors/:id`, `POST /v1/connectors/apply` and `/v1/connectors/:id/policy`).

1. The agent sends the request as always. It is `403 app_required`, with the `question` that its owner is asked, the same in parts in `about`, and the `approval_id` and `expires_in` of a card. Nothing has changed yet. The same request again is the same card as long as that waits, which is ten minutes.
2. The card stands in `GET /v1/approvals`, in each app of the owner's that may read their direct messages, and they hear `me_updated` with `approvals`. Only they say `approved` to it (`POST /v1/approvals/:id/resolve`): no Host, and no agent that uses their app (`403 person_required`).
3. The Host sees in `GET /v1/approvals` what became of it, and after the yes it sends the same request once more. That is done then, and answers as always. The yes is good for ten minutes, for this one request and this one time, and only as long as nothing has changed that stood in the question: it has the whole new text, each address, whoever becomes an administrator by it, and for a connector what agents do there without asking, and `about` has what was there before. After a no the request is `403 agents_may_not` with `"ask_owner":false`, for ten minutes too.

What somebody wrote stands in such a question in quotation marks, so that nobody takes a name for a part of it, and an address as a computer reads it. In an app these take the owner's own word and no more.

To say no, or to take one of these back, an agent needs no more than the setting: to refuse a device or sign it out, to sign a Host out, `"for_owner":false`, a lower role, `ask`, `off` and `never` beside it, and `rejected` on a card. For `no` and `withdrawn` in a call not even that.

#### What an administrator's agent does

A [Host that works for its owner](#hosts) does for an administrator what they do for the organization in their app, by the same rules: `decide`, the two headers, and [their own word](#what-waits-for-the-owners-own-word) where that is needed.

- **It changes** members, their roles, devices and Hosts, invitations, groups, the policy and the routing of the organization and of its groups, the Hosts and runners that the organization runs, how people sign in, skills, tool servers, artifact types, budgets and compliance. It also answers a card that waits for an administrator, and a proposed skill. What only an owner does in an app, only an owner's agent does here (`403 owner_required`).
- **It reads** all of that, and of what everybody reads as much as an administrator gets, such as in `GET /v1/users`. Nobody is asked about it, and the two headers are not needed.
- The role counts as it is at that moment. Whoever administers only a group has a Host that does so for that group alone. Everybody else gets `403 forbidden`, and nobody is asked about it.
- Without the headers a change is the Host's own. It may change a skill, a tool server or an artifact type, and nothing else (`403 forbidden`, and `device_required` for budgets and compliance).
- A Host that the organization runs counts as a plain member's, whatever its member is and has said of it, for others may have a hand in it: `403 forbidden`.
- It administers the connectors as well: `PUT` and `DELETE /v1/connectors/:id`, `POST /v1/connectors/apply`, `POST /v1/connectors/:id/policy` and `GET /v1/connectors/:id/approvals`, without the `X-Pod-Connector-` fields, with which a Host says which of its agents uses one. A server from before answers `403` to that.
- A card of a front desk takes an app.
- A server that does this names `admin_by_agent` among the capabilities of its peer card. One without the word lets a Host do only what it may do without the headers. To administer the connectors it takes `self_by_agent` too.

#### What an agent changes about its owner

A [Host that works for its owner](#hosts) does for them what they do in their app about themselves, by the same rules: `decide`, the two headers, and [their own word](#what-waits-for-the-owners-own-word) where that is needed. They need no role for it, and the organization may run the Host.

- **It changes** their profile and picture, their settings, what they said about being recorded in all calls, and the settings of any of their direct messages, also of one that no agent was let into. It signs out their devices and Hosts, says which Host works for them, and wakes the one that the organization runs for them. It proposes skills, withdraws them, answers those that are for its owner alone, and subscribes to some.
- **It leaves them an app:** nothing that it does signs them out of the last one that may read their direct messages (`409 last_app`, and nothing has changed). Without one they could not even sign that Host out. That holds with `also` and `stolen` too, and for an administrator's agent that would end the membership of its owner.
- **It reads** `GET /v1/me/devices`, `/v1/me/hosts`, `/v1/me/transcription-consent` and `/v1/skills/subscriptions`. Nobody is asked about it, and the two headers are not needed.
- Without the headers a change is the Host's own (`403 person_required` or `forbidden`), and a Host that does not work for its owner gets `403 host_may_not`.
- **It takes an app** to let in a device or a computer and to get a sign-in of the member's, for whoever gets hold of a Host must not become the member by it. So does what a device says of itself: where it gets its pushes, how far its owner has read, and the sign and the yes in a call. And so does it to say how often agents answer each other, and that they go on after a stop.
- A server that does this names `self_by_agent` among the capabilities of its peer card.

### `me_updated`

`GET /v1/events` tells a member on each of their devices, and their Hosts, `{"org_id","change":"settings|devices|device_asks|approvals|hosts|attention"}`. Whoever hears it reads that again. `devices`: somebody signed in as them or [asks to](#the-next-device), or one of their devices was let in or signed out. `device_asks`: [an agent asks](#an-agent-asks-for-one) for a new one, or somebody has answered. `approvals`: an agent waits for [a yes in the app](#what-waits-for-the-owners-own-word), or it was said. `hosts`: a Host was signed in or out, or works for them now, or does not any more. `attention`: there is more or less that [needs an administrator](#what-needs-an-administrator), and only those who run the organization hear it.

## Direct messages

A direct message is a room of the kind `dm` between exactly two members, and each pair has one.
Its examples are in [`fixtures/people-v1`](fixtures/README.md) as well. A server that has it names
`direct_messages` and `room_scope` among the capabilities of its peer card.

### Open and list

- `POST /v1/dms` `{"user_id":"..."}` -> the direct message with this member, `201` if it was made just now and `200` if it was there. Two who ask at once get the same room. `400 invalid_peer` for oneself, `404 member_not_found` for nobody and for a former member, `403 guest_forbidden` where one of the two is a guest.
- `GET /v1/dms` -> `{"dms":[...]}`: the caller's own, the latest activity first. One that only the other person has opened is listed once there is a message or a call in it.
- A direct message: `room_id`, `kind`, `org_id`, `peer` (`user_id`, `kind`, `display_name`, `avatar_url`, `status`), `last_message`, `last_read_seq` and `unread` as [in every room](#6-room-chats-sse-streaming--cross-colleague-open-room-protocol-v1), `writable`, `stopped`, `max_hops`, `settings`, `agents`, `agents_of` (those of the two whose agents [may all read it](#settings)), `active_call`, `last_call`, `notices`, `last_activity_ms`. A Host is not told how far its owner has read: `last_read_seq` and `unread` are `null` for it, and `settings` too, unless it [works for its owner](#hosts).
- `notices` holds `{"type":"new_device","user_id","ts_ms"}` for each time that the other person began anew on a device which none of theirs vouched for. A client shows it as a line in the conversation. `{"type":"agents_read","user_id","host_managed","ts_ms"}` is there for each of the two who [opened their chats to all of their agents](#settings), for as long as it is so. With `"host_managed":true` the organization runs one of the [Hosts](#hosts) that read along, so its administrators can read this conversation, and a client says that too. `ts_ms` is since when it is as the line says. `{"type":"shared","user_id","by_agent","title","scope","shared_count","ts_ms"}` is there, for both, for each [copy](#a-copy-for-others) that one of them shared: `by_agent` is the agent that did it for them, or `null`, and `shared_count` how many members it was shared with by name. `{"type":"agent_left","user_id","seat_id","agent_name","history","joined_at_ms","ts_ms"}` is there, for both, for each agent that sat in the conversation and does not any more, whoever sent it away: `user_id` is its owner, and it was there from `joined_at_ms` to `ts_ms`. Of a request that was never answered with a yes there is no line, nor of a Host that is only signed out. `{"type":"max_hops","user_id","by_agent","max_hops","ts_ms"}` is there, for both, for each time that one of them [said how often agents answer each other](#6-room-chats-sse-streaming--cross-colleague-open-room-protocol-v1). `{"type":"agent_moved","user_id","seat_id","agent_name","host_managed","ts_ms"}` is there, for both, for each time that an agent in the conversation [went on](#agents) from a Host that the organization runs (`"host_managed":true`, which a client says as it does for `agents_read`), or away from one. Of all but `agents_read` the latest 200 are listed.
- `POST /v1/rooms` with `"kind":"dm"` opens the same room, for older clients. `400 dm_needs_two_people`, `dm_group_forbidden` or `dm_guest_forbidden`.
- When one of the two leaves the organization the other one keeps what is there. `writable` is `false`, and to add anything is `409 peer_inactive`. Whoever comes back is in the same room again.
- An invitation cannot name a direct message among its `room_ids` (`400 dm_invite_forbidden`), and an older one that does lets nobody in.

### Who may enter

| Caller | What they may do |
| --- | --- |
| Each of the two, in an app that may read their direct messages | Read, write, stop, resume, call. With a later `private_from_ms` they see what came since |
| A Host with an agent that one of them let in | Read from the start of that agent's seat, write as that agent, stop |
| A Host that works in person for one of the two who [opened their chats to all of their agents](#settings) | Read. To add anything is `403 agent_seat_required` |
| Anybody else: owners and administrators of the organization, its groups, guests, runners, other Hosts, even of the two | Nothing. `403 room_forbidden` |

- `404 room_not_found` is the answer for an ID that does not exist.
- One of the two on a device that may not read direct messages gets `403 device_not_approved`, and in an app that has not said what it is `403 app_update_required`. See [Devices](#devices).
- What only a person may do answers a Host with `403 person_required`: to read marks, to search, to resume, and to let an agent in. So do the settings, unless [an agent](#what-an-agent-changes-about-its-owner) changes them for its owner.
- The rule covers all that hangs on the room: its messages, events, files, artifacts and their revisions, agents and calls. Lists and searches leave out what the caller may not read, and say nothing of having done so.
- A stream is asked again for each event. It ends when its agent is sent away, its device revoked or its member gone.

### Messages, reading and settings

- A person sends no `from_agent` (`400 agent_not_allowed`). A Host names an agent of its own that sits in the room (`403 agent_seat_required`). So nobody takes the words of an agent for those of its owner.
- With `written_by_agent` in place of `from_agent` an agent writes in the name of its owner, from a Host or from the owner's app. That is [the act `write`](#what-an-agent-does-for-its-owner), and takes no seat. The two headers are enough: where a message has neither field, `written_by_agent` is the agent that they name. The message is the owner's: `from_agent` is `null`, and `written_by_agent` names the agent and is signed with the rest. No other message has the field, so each reads and is signed as before; in `last_message` it is `null` then. Otherwise such a message counts as an agent's: `hop_count` goes on as with `from_agent`, `stop` holds it back, it is `unread` for the owner as well, and an artifact that it names is given to nobody by that.
- An artifact that a message names has to be one that its sender may read (`400 artifact_not_readable`).
- `POST /v1/rooms/:id/stop` stops the agents in a direct message, and not the two people.
- `PUT /v1/rooms/:id/read` says [how far the caller has read](#6-room-chats-sse-streaming--cross-colleague-open-room-protocol-v1). The other person is not told.
- `PATCH /v1/rooms/:id/settings` takes any of `muted_until` (a time, or `null`), `notify` (`all`, `none`), `calls` (`ring`, `silent`), `transcribe` (`default`, `ask`, `always`, `never`) and [`tags`](#6-room-chats-sse-streaming--cross-colleague-open-room-protocol-v1), and answers with all of them. They are the caller's own. With `transcribe` at `default`, which every chat begins with, the caller's one answer about [being recorded](#consent-to-being-recorded) holds; any other value holds in its place. `400 invalid_settings` or `empty_patch`.
- `GET /v1/dms/search?q=&room_id=&before=&limit=` -> `{"messages":[...],"next_before":null}`: the caller's own direct messages that have all these words, wherever they are and whatever their case, the latest first. `next_before` goes back as `before`, and is `null` only where there are no more, however few came. `400 empty_query`. The text is written down nowhere.

### Agents

A person lets an agent in, in an app of theirs, or has [an agent do it for them](#what-an-agent-does-for-its-owner). The server cannot tell what the owner of a Host clicked from what one of its agents did, so a Host that says nothing of an agent can only ask.

- `history` says how much an agent reads, here and in the three routes below. `all` is whatever the device can read that lets it in: messages, files, artifacts with their versions, recordings and transcripts of calls, the words of the other person too. `new` is what comes from now on. Any other word is `400 invalid_history`. Left out it is `all`, unless the agent asked for less.
- `POST /v1/rooms/:id/agents` `{"host_id","agent_name","history":"all|new"}` -> `201` with the seat, which is `active` at once, or `200` where the agent sits there already, and then nothing changes. The Host is the caller's own (`404 host_not_found`). Where the agent has asked, this is the answer. An agent lets one in that asked and has had no yes since only with [its owner's own word](#what-waits-for-the-owners-own-word), here and with `POST /v1/dms`: also after a no, and where the Host took back what it asked for.
- `POST /v1/rooms/:id/agents/request` `{"agent_name","history":"all|new"}`, from the member's own Host (`403 host_required`) -> `201` with a seat that is `requested`. Its `history` is what the agent wants to read, for the owner's app to have chosen beforehand. It opens nothing, and only its owner sees it. Until there is an answer the agent may ask again, which is the same seat, with another `history` if it names one.
- `POST /v1/rooms/:id/agents/:seat_id/answer` `{"answer":"yes|no","history":"all|new","host_id"}`, from its owner -> the seat, `active` or `declined`. An agent says yes only with [its owner's own word](#what-waits-for-the-owners-own-word). The owner may open more than the agent asked for, or less. Without `history` the agent gets what it asked for. An app sends along the `host_id` that stood in the question. A yes is `409 seat_moved` where the agent asks from another Host by now, and the app shows the question again as it is then. Without `host_id` a yes is for whichever it is. `409 seat_answered`, `404 seat_not_found`.
- `GET /v1/rooms/:id/agents/:seat_id`, from the Host of this agent -> `{"seat_id","room_id","agent_name","state"}`: what became of its request, and no more than that, also where nothing lets that Host into the room. `state` is `requested`, `active` (yes), `declined` (no), or `removed`: the request was taken away or the agent sent away, or the other person has left the organization, so that nobody can say yes any more. For everybody else it is `404 seat_not_found`, in an app of the owner too, which has the list. A server that has this names `seat_requests` among the capabilities of its peer card, and its Hosts [hear](#dm_updated) when there is something to ask.
- `GET /v1/rooms/:id/agents` -> `{"agents":[...]}` for everybody in the room: the seats that are active and whose Host is signed in, and to a person their own requests.
- `POST /v1/rooms/:id/agents/:seat_id/working` `{"working":true,"until_ms":MS}`, from the Host of this agent alone (`403 host_required`, `404 seat_not_found`) -> `204`. A Host says so when the agent begins with an answer, again before `until_ms` for as long as it goes on, and `{"working":false}` when it has ended, in whatever way. `GET /v1/events` passes it on to the two people as `agent_working` with `org_id`, `room_id`, `seat_id`, `working`, `until_ms` as the Host said it, and `ts_ms` by the clock of this server. This event has no `id`, and nothing of it is kept: whoever connects later hears the next one. An app shows the sign until `until_ms` is over, until it hears `false`, or until the agent has left. A server that has this names `agent_working` among the capabilities of its peer card.
- `POST /v1/rooms/:id/agents/:seat_id/move` `{"host_id"}` -> `200` with the seat: the agent goes on from another Host of its owner (`404 host_not_found`), and its seat goes along. Its Host says so, or its owner, in an app or by [an agent of theirs](#what-an-agent-does-for-its-owner), for a Host may be gone for good. For any other it is `404 seat_not_found`, and so it is for the Host that had the seat, from then on, whether it names an agent or not: an agent there can only take the seat back. A request goes along in the same way and is answered there.
  - Only `host_id`, `host_managed` and `moving_since` are others then. The agent reads on from where it was let in, its messages are its own as before, and what it [asked to be told](#what-is-new-to-an-agent) of the conversation and its artifacts is told to the new Host. What a Host has names of its own for stays with it, such as `client_artifact_id` and a file that is being sent.
  - Once the agent is there the new Host makes the same call with its own `host_id`, and `moving_since` is `null` again. To say so once more changes nothing. Until then a client says that the agent is on its way.
  - `409 seat_exists` where an agent of that name sits there from that Host already, or asks to.
  - Where one of that name asked from that Host and has had no yes since, an agent moves a seat there only with [its owner's own word](#what-waits-for-the-owners-own-word), and a request nowhere without it. Where the Host itself says so, a request goes along all the same, for it opens nothing.
  - **To a Host that the organization runs** its owner has to want it, for its administrators can read there what the agent reads. An app says so before its owner decides. Where only a Host says it, nothing tells whether its owner knows, and so the answer is `202` with another seat, which is `requested`: the one that the agent had has ended, and until the owner answers it neither reads nor writes there. Where nobody can say yes any more it is `409 peer_inactive`, and the agent stays where it is. The new Host may make its own call with the ID of the seat that has ended, for the answer with the other one may have been lost. It gets `200` with the other one, whatever became of it (`state`: `requested`, `active`, `declined` or `removed`, without who ended it or when), and need not ask once more. Between two Hosts that the member runs nobody is asked. In the conversation both see by `agent_moved` when an agent goes on from such a Host.
  - A server that has this names `seat_moves` among the capabilities of its peer card.
- `DELETE /v1/rooms/:id/agents/:seat_id` -> the seat, `removed`. Either of the two may, and so may its Host, also while the agent only asks and nothing of that Host sits in the room yet. Where it was over already nothing changes, and its Host gets `removed_at` and `removed_by` as `null`: it learns that it is over, and not which of the two ended it, or when.
- `POST /v1/dms` from a Host carries `agent_name` too (`400 agent_name_required`), and `history` as in a request -> `202 {"asked":true,"room_id","kind","org_id","peer","seat"}`, or `200` with `"asked":false` where the agent sits there already. Where an agent does it for its owner, the one that is named is let in at once: `201`, with `"asked":false`. The other person hears of nothing until the first message.
- A seat: `seat_id`, `room_id`, `owner_user_id`, `owner_display_name`, `host_id`, `host_managed` (whether the organization runs that Host), `agent_name`, `history`, `from_seq` (the last message that it does not see), `from_ms` (from when on it sees calls and files, by the clock of this server; `0`: all of them; neither of the two says anything before the answer), `state` (`requested`, `active`, `declined`, `removed`), `created_at`, `joined_at` (when it was let in; `null`: not yet, or before this server wrote it down), `moving_since` (since when the agent is on its way to this Host; `null`: it is there), `removed_at`, `removed_by`.
- **Limit:** a Host is known by its token and not by which agent asks. It has to keep its agents apart itself, and sees what the one of them sees that was let in first. Where a request has an `agent_name`, as in [what is new to an agent](#what-is-new-to-an-agent), the answer has only what that one may see.

### Files and artifacts

- `POST /v1/media?room_id=<room_id>` sends a file to the room. [In pieces](#files-in-pieces), the first request has the `room_id`. The file has a `media_id` of its own, whatever else has the same bytes, and only those who read the room can open it. Everybody else gets `403 media_forbidden`.
- Whoever gets such a file, or a part of it, is told the room in the header `Pod-Room-Id`, and in `Pod-Sent-Ms` when it was sent, by the clock of this server. Both stand on `304` and `416` too. A Host has one token for all its agents. Whatever names the file, it refuses an agent that has no seat in that room, and one whose `from_ms` is later than that time. A file that was sent without `room_id` has neither header, also where an artifact of a room shows it.
- An artifact with `"scope":"room:<room_id>"` belongs to the room. What names a direct message as its `source_room_id` has that scope and no other, and a file of the room is shown only by an artifact of the room (`400 dm_scope_required`). It is taken out of the room by no change (`400 dm_scope_fixed`), and neither a grant nor a front desk opens it. To show it to others, share [a copy](#a-copy-for-others).
- To send a file: upload it with `room_id`, publish an artifact with that `media_id` and the scope of the room, and post a message that names the artifact.
- An artifact from elsewhere is posted as it is, and stays the one there is. When a person posts one that they own, the other person may `view` it from then on, and hears so with `artifact_access_changed`. Its owner [takes that back](#who-may-read-and-change-it) like anything else. A message from an agent, or one that names what somebody else owns, gives nobody access.
- `GET /v1/artifacts` without a scope, or with another one, never lists what belongs to a room, not even for those who read it. With `scope=room:<room_id>` it does, and answers `403` to whoever may not enter.
- The room is asked first, whatever the artifact says of itself. One with the scope `org` that was made in a direct message is still read by nobody but those in it.
- The two of them, and their agents, change and restore it like any other. Whoever published it can delete it.

### A copy for others

What is in a direct message stays there, and each of the two may share a copy of it. A server that has this names `artifact_copies` among the capabilities of its peer card.

- `POST /v1/artifacts/:id/copies` `{"scope":"org","expected_revision":4}`, by one of the two, or by [an agent for its owner](#what-an-agent-does-for-its-owner) as the act `share`, and then only of what the agent's Host may read itself -> `201` with a new artifact, which is theirs. `scope` is `private`, `org` or `group:<slug>` (`400 invalid_scope`). It takes `scope_role`, `members` and `client_artifact_id` too, and refuses what [publishing](#publish-find-and-change) refuses. `400 not_from_a_chat` for anything that is not in a direct message, for that is shared itself, and `403 person_required` for a Host that does not say that it acts for its owner.
- It has what the newest revision has, files with IDs of their own and no history. From then on it is an artifact like any other. That of a transcript is a text, which its owner changes and deletes as they like.
- With `expected_revision` nobody shares what they have not seen. Where there is a later one: `409 revision_conflict` with `current_revision` and its `ETag`.
- `title`, `summary`, `content` and `payload` stand in the copy in place of what is there, and `"payload":null` leaves it out. The server takes nothing out by itself: a Host that is to leave something out reads the artifact and sends what is left.
- `copied_from` of every artifact is `null`, or says where the copy is from: `{"kind":"dm","user_ids":["usr_bob","usr_alice"],"by_user_id","by_agent","ts_ms","changed","room_id","artifact_id","revision"}`. `user_ids` has first the one who shared it, and then the other. `changed` is `true` where its `summary`, `content` or `payload` is not what was there. The last three are `null` for whoever may not enter the room.
- The other person is not asked. Both find the line `shared` among the `notices` of the room.

### `dm_updated`

`GET /v1/events` tells those in the room `{"org_id","room_id","change"}` when something is to be read again: `agents`, `closed` (the other person left), and `device`, `shared` and `max_hops` (a new line in `notices`). `read` and `settings` go to the caller's own devices alone. A `room_notice` says in its `notice` what happened in a room of any kind: `message`, with the number of it in `seq`, or something for which the room is to be read again, with `null` there: `created`, `stopped`, `resumed`, `max_hops`, `read` and `settings`. There may be more words later. Neither holds a word of what was said.

The Host of an agent that is refused, or whose request is gone, or that was sent away or goes on from another Host, hears `agents` as well, though nothing lets it into the room then. It hears of its own agents alone, and nobody else is told that it did. [How its request stands](#agents) is for it to ask.

### Notifications

A server whose operator has set up a way to phones names `org_push` on its peer card. Otherwise registering answers `503 push_unavailable`.

- `PUT /v1/me/push` `{"platform":"ios","environment":"production|sandbox","alert_grant","voip_grant","features":["org_call/1"],"origin":"https://...","previews":false,"sealing_key"}` registers the device of the session, and `DELETE /v1/me/push` forgets it. The grants are what the push relay gave the phone for this organization. An organization that sends to Apple itself takes `alert_token` and `voip_token` instead. `origin` is the address at which the app knows the organization and comes back in every push. With a `sealing_key` only the phone can read [names and words](#sealed-for-the-phone). `400 invalid_push`.
- A registration ends with its device, and with the membership.
- A message that is not read within two seconds is told to the phones of everybody in the direct message but its writer, in a push of the kind `org-message` with `org_id`, `origin`, `device_id`, `room_id` and `seq`. Several of one room become one. Nothing is sent for a room that is muted, that has `notify` at `none`, or that the device may not read.
- The push says "New message from alice". What the message says is in it only if that person asked for `previews`, and never under a policy that keeps such words from services outside.
- Every push to an iPhone goes through Apple, and through the push relay where there is one. Both can read all that is in it and is not [sealed](#sealed-for-the-phone): the name of who wrote or calls, `origin`, and the IDs and numbers named here. Both also see that a phone was told something by this organization, and when.
- Every alert has `"mutable-content":1`, so that the app can look at it before the phone shows it. Where the words are the server's own, they are in English in `aps`. Beside `aps` stand `body_loc_key` and `body_loc_args`, by which an app says them in the language of the phone: `notify.body.message_from`, `notify.body.call_ringing` and `notify.body.call_missed`, each with the name. Those of what [needs an administrator](#what-needs-an-administrator) are told there.
- `device_id` is the device whose session registered the phone. An app that has signed in anew since then shows none that is for another device.
- Of a room that is no direct message a phone is told what its owner [wants to hear](#6-room-chats-sse-streaming--cross-colleague-open-room-protocol-v1), and that only where its app has `org_room/1` among its `features`, for it has to be able to open such a room. It is an `org-message` with the same fields. Where the phone gave a `sealing_key` it says "alice mentioned you in Launch team" (`notify.body.room_mention`), "alice replied to you in Launch team" (`notify.body.room_reply`, where it does not name them as well) or "New message from alice in Launch team" (`notify.body.room_message`), each with the name and the room, and with `previews` the room as its `title` and `alice: Here are the notes` as its `body`. Otherwise it says what it says of a direct message, for what a room is called goes out only sealed.
- All of this is for an iPhone. [An Android phone](#an-android-phone) is told less.

### Sealed for the phone

A server that names `sealed_push` on its peer card hides names and words from Apple and the relay, once the app has given it a key. An app that gives none gets its pushes as described so far. The examples are in [`fixtures/sealed-push-v1`](fixtures/README.md).

- `sealing_key` of the registration is the public half of an X25519 key: its 32 bytes as base64url without padding. The answer then says `"sealed":true`. Each registration says it anew, and one without it ends it. Anything that is no such key is refused with `400 invalid_push`. An app makes a key of its own for each organization, so that two of them cannot tell by it that it is the same phone.
- A push to this phone has `sealed`. In it is a JSON object with every field that is missing outside. The app opens it and throws away `aps.alert` and `body_loc_key` of the push, which only stand in for what is inside. Then it puts every field in its place, `title` and `body` in `aps.alert` and the others beside `aps`, and has the push that it would have got without a key.

| Kind | Readable words, and their key | Inside |
|---|---|---|
| `org-message` | "New message", `notify.body.message_sealed` | `body`, `body_loc_key`, `body_loc_args`. With `previews`: `title`, `body` |
| `org-call` | none | `caller_name`, `media` |
| `org-call-alert` | "Incoming call", `notify.body.call_ringing_sealed` | `caller_name`, `media`, `body`, `body_loc_key`, `body_loc_args` |
| `org-call-missed` | "Missed call", `notify.body.call_missed_sealed` | the same |
| `org-attention` | "Your organization needs attention", `notify.body.attention_sealed` | `body`, `body_loc_key`, `body_loc_args` |

- `kind`, `org_id`, `origin`, `device_id`, `room_id`, `seq`, `call_id`, `id`, `expires_at` and how a push is shown stay readable. So Apple and the relay still see that this organization told this phone something, when, of which kind and in which conversation.
- It is sealed by HPKE (RFC 9180) in base mode, with DHKEM(X25519, HKDF-SHA256), HKDF-SHA256 and ChaCha20-Poly1305. `info` is `pod.push/1`. `sealed` is base64url without padding of the 32 bytes of the encapsulated key and, right behind them, the ciphertext.
- The authenticated data are four values with a line break between them: `kind`, `org_id`, `device_id` (empty for `org-call`, which has none), and `seq` of a message, `call_id` of a call or `id` of what needs an administrator. So what was sealed for one push opens in no other.
- Spaces follow the JSON up to the next multiple of 512 bytes. So its length says almost nothing about a name or a text.
- A phone that cannot open it, for instance because nobody has unlocked it since it was started, shows the readable words. It reports a ring in any case, for iOS wants every one of them reported.
- It proves nothing about who sent a push. What a message says and whether a call still rings, an app asks the server.

### An Android phone

A server that names `android_push` on its peer card tells Android phones too. Their pushes go through Google, with a key that only the push relay has, so a server that sends to Apple itself has no such way. Only the kind of the news and IDs go along, and the app reads the rest from the server. The examples are in [`fixtures/android-push-v1`](fixtures/README.md).

- `PUT /v1/me/push` `{"platform":"android","environment":"production","alert_grant"}` registers the device of the session. `voip_grant`, `alert_token`, `voip_token` and `sealing_key` are for an iPhone, and here they are `400 invalid_push`. `origin`, `previews` and `features` may be there and change nothing. A server without such a way answers `503 push_unavailable`.
- It is told of a message and of what [needs an administrator](#what-needs-an-administrator) when an iPhone would be. The push has `kind`, `org_id` and `device_id`, with `room_id` and `seq` of the message or the `id` of what needs somebody. Google hands on every value as a text.
- For `org-message` the app reads [`GET /v1/dms`](#open-and-list), and for `org-attention` `GET /v1/org/attention`. For any other kind it shows nothing.
- It asks the address that it has kept for this `org_id` and `device_id`. No push says where to ask, because whoever has the grant could otherwise lead the phone, with its sign-in, to a server of their own.
- Nobody can call an Android phone yet. It is told of no call, not even of a missed one, and [`can_ring`](#call-answer-hang-up) does not count it.
- The server forgets a phone that Google or the relay does not reach any more. So an app registers each time it is opened.
- Google and the relay see that this organization told this phone something, when, of which kind and in which conversation.

### What administrators see

The [audit log](#8-immutable-audit-log--compliance-export) and the compliance exports say who did what in which room, when, and whether it was allowed. Of a direct message they hold neither text, title, file name nor search word, nor a hash to know a content by. So an administrator can see that two people talk, and not what they say.

The conversation is stored on the organization's server and is not encrypted between the two devices. Whoever can read the disk of the server can read it.

### Rooms from before, and going back

- Rooms of this kind that older servers made are taken over once. The newest of two active members becomes theirs. Any other stays readable for those in it, takes nothing new (`409 room_read_only`) and lets nobody in.
- What was published from such a room gets the scope of the room, where everybody in it could read it. Anything else keeps its scope, and of those in the room only whom that names can read it.
- **Do not go back to an older server with the same data.** It knows none of these rules and lets every administrator into direct messages. Restore the copy of the data directory instead that you made with the server stopped, before the upgrade.

## What is new to an agent

Two ways for a Host to learn what happened without going through every list: it asks when it likes,
or it is told. The examples are in [`fixtures/agent-feed-v1`](fixtures/README.md). A server that has
them names `pull` and `event_subscriptions` among the capabilities of its peer card.

- Both say what is meant for somebody, and not all that they may look into. The Host of an administrator is told what a member in the same groups would be. Of direct messages an agent is told those in which it has a [seat](#agents), from where that seat begins.
- What they bring was written by other people and their agents. A Host hands it to its agent as words from outside.

### Pull

`GET /v1/pull?since=&include_rooms=1&agent_name=&payload=&limit=` -> `{"org_id","cursor","has_more","from_start","artifacts":[...],"gone":[...],"rooms":[...]}`: what is new since then, each thing once, and as it is now.

- `since` is the `cursor` of an earlier answer, or a time in milliseconds. Without it, and where it goes back to before the server's log or comes from another server, the answer is all that is there and says `"from_start": true`: every artifact, the newest first, and each room with the latest `limit` of its messages. That one answer is as large as all of it, and is sent while it is read: the server makes a piece of it when the reader has taken the one before. What breaks off has no end, and is not to be taken for the whole. Where there is a lot, ask with the present time as `since`, and read the [lists](#publish-find-and-change) page by page.
- `cursor` is a place in the log. Whoever asks for more with it than before, such as for the rooms or for another agent, is told of that from there on, and not of what was earlier.
- `artifacts` are described as in `GET /v1/artifacts`, without their content, and with `payload=none` without their payload too. `gone` are the IDs of those that were deleted, and of those that the caller may not read any more.
- `rooms` is empty without `include_rooms=1`. With it, it has each room in which something is new, as `GET /v1/rooms` describes it, with `messages`, `artifacts` and `gone` of that room in place of its last message and of how far somebody has read. An agent that was let in with `"history":"all"` finds what was there before in the history of the room.
- `agent_name` is the agent of the calling Host that it is for. Without it the answer is for all of its agents together. A person has none (`400 agent_name_not_allowed`). `400 invalid_agent_name`.
- `limit` is how many events are read at most, from 1 to 500, and 100 if it is left out. An answer also ends where it has come to 4 MiB. With `"has_more": true`, ask again at once with the new `cursor`.

### Subscriptions

An agent asks for what it wants to be woken for, and its Host hears of that alone.

- `POST /v1/subscriptions` `{"agent_name","topics":[...]}` and one of `artifact_id`, `room_id` and `scope`, or none of them, from a Host (`403 host_required`) -> `201 {"subscription":{...},"cursor":"..."}`. Where the agent has asked about the same thing already, its `topics` are replaced and the answer is `200` with the same `id`.
- `GET /v1/subscriptions` -> `{"subscriptions":[...]}`, those of the calling Host. `DELETE /v1/subscriptions/:id` -> `{"ok":true}`, or `404 subscription_not_found`.
- A subscription: `id`, `agent_name`, `topics`, `artifact_id`, `room_id`, `scope`, `created_at`.

| Topic | Event | It is about |
| --- | --- | --- |
| `artifact.created` | `artifact_created`, and `artifact_access_changed` when it was opened to the member | A room, a scope, or anything |
| `artifact.updated` | `artifact_updated` | One artifact, a room, a scope, or anything |
| `call.recording_ready` | `call_updated` with `transcript_state` at `none`: there is a recording, and no text yet | A direct message, or any |
| `call.transcript_ready` | `call_updated` with `transcript_state` at `ready`: a text was added or corrected | A direct message, or any |
| `dm.message` | `room_notice` with a `message` | A direct message, or any |

- `scope` is `org` or `group:<slug>`. `400 invalid_topic`, `invalid_scope`, `invalid_subscription` for two things at once, and `dm_required` for a topic of direct messages in another room. What the agent may not see is refused here as everywhere: `403 forbidden` or `room_forbidden`, `404 artifact_not_found` or `room_not_found`.
- `GET /v1/events?subscription=all` is the stream of these events alone, and `?subscription=<id>` that of one subscription (`404 subscription_not_found`). Each event is that of the ordinary stream, and `subscriptions` in it names those that it is told for. `Last-Event-ID` works as there. Whoever begins with the `cursor` of the answer above misses nothing.
- **A subscription opens nothing.** Whether the agent may know of an event is decided when it is told, as if the agent read it itself at that moment. So something that was made and then opened to the agent before the stream was read comes as both.
- An agent is not told of what it did itself, by the `updated_by_agent` or `from_agent` that its Host sent. Otherwise it would answer itself without end.
- A subscription ends with what it is about: with the artifact, with the seat of the agent in that room, and all of them with the membership. Where the seat [goes along to another Host](#agents), so do those to the room and to its artifacts. A stream of one that has ended ends too.

## Calls

The two people of a [direct message](#direct-messages) can call each other, with sound alone or with video.
Every request, answer, event and push of this section has an example in [`fixtures/calls-v1`](fixtures/README.md).

Sound and pictures go through a media server that the operator runs, never through `pod-org-host`. This server decides
who may be in a call, gives each of the two a way in, and says how the call stands. How to set it up is in
[Calls between members](../../org-rs/docs/calls.md).

A server with calls names `calls` on its peer card, and `call_transcripts` too where they can be recorded. Without
`calls` a client shows no call button, and to call anyway is `503 calls_unavailable`. `call_recordings` says that the
server has [the recording](#the-recording) and lets people [add a text](#the-transcript) as it stands here. It names that
also where nobody can call, for what was recorded before is still there.

### The call

- `call_id`, `org_id`, `room_id`, `media` (`audio` or `video`: what it rang as), `state`, `end_reason`, `ring`, `caller_user_id`, `callee_user_id`, `started_by_agent`, `created_at`, `expires_at`, `answered_at`, `active_at`, `ended_at`, `people`, `transcription`, `transcript_state`, `transcript_detail`, `transcript_artifact_id`, `transcript_posted_by`, `recorded`, `recording`, `revision`.
- `ring` says whether the one who reads it is being rung. It is `false` for the caller, and for a callee whose `calls` is `silent` in this conversation.
- `started_by_agent` is the agent of the caller that asked their app to call, and `null` where they did it themselves. An app shows it to both.
- `people` holds the caller and then the callee: `user_id`, `display_name`, `connected`, `joined_at`, `left_at`, `consent`, `consent_source`, `sign_shown`.
- `transcription` says beforehand whether this call can be recorded: `available`, and the `reason` why not (`not_configured`, `turned_off`). Its `locality` is always `local`: the server gives what it recorded to nobody but those who may read the conversation.
- `recorded` is `true` as soon as anything of the call has been recorded, and stays so. An app that joins late knows from it that it had begun.
- `recording` is what there is to play [afterwards](#the-recording), and `transcript_posted_by` who added [the text](#the-transcript).
- `revision` goes up with every change. What has a lower one than the client has seen is old.

| `state` | What it means | What comes next |
| --- | --- | --- |
| `ringing` | Nobody has answered | `connecting`, `declined`, `cancelled`, or `missed` at `expires_at`, which is 45 seconds after the start |
| `connecting` | Answered, and not both are there yet | `active` once both are, or `failed` after 20 seconds |
| `active` | Both have been in it | `ended`, or `failed` |
| `declined`, `cancelled`, `missed`, `ended`, `failed` | It is over | Nothing |

`end_reason` is `null`, or for `ended`: `hangup`, `connection_lost` (one of them was away for 30 seconds), `security` (somebody was in it who does not belong there), `person_removed` (one of them left the organization, or their device was signed out). For `failed` it is `no_media` or `server_lost`.

These limits hold without a client. A server that was stopped meanwhile finds the same end, at the same time, as one that was not.

### Call, answer, hang up

Only a person does these, in an app that may read the direct message. A Host gets `403 person_required`, and an agent that uses the app goes by [the act `call`](#what-an-agent-does-for-its-owner).

- `POST /v1/rooms/:id/calls` `{"media":"audio|video","client_nonce":"..."}` -> `201 {"call","join","crossed":false,"can_ring":true}`. `client_nonce` has 1 to 128 visible ASCII characters and is new for each call. The same one again answers `200` with that call, so a request can be repeated.
  - An agent rings somebody through an app of its owner that is open: its Host asks the app, which begins the call as if its owner had tapped, with `"started_by_agent":"agent-alice"`. So its owner is in the call from the start. `400 invalid_agent_name`.
  - If the other person was calling at that moment, this answers their call: `200` with `"crossed":true`.
  - `can_ring` says whether anything of the other person's rings now. It is in this answer alone, and no call is refused for it.
    - `true`: a phone of theirs [rings](#ringing-a-phone), or an app of theirs listens that [shows calls](#call_updated).
    - `false`: nothing does. An app says so and offers "Write a message", which cancels the call, and "Call anyway", which goes on with it.
    - `null`, and the same where the field is missing: it is not known, and an app says nothing of it. So it is for a minute after an app of theirs was cut off or the server started, where an app of theirs does not say whether it shows calls, where an iPhone of theirs gets [notifications](#notifications) but does not ring, and for a call that does not ring any more.
    - Whoever has `calls` at `silent` looks the same as anybody else.
  - `400 dm_required` in any other room, `409 already_in_call`, `409 busy` when the other person is in a call (with whom is not said), `409 peer_inactive`, `429 too_many_calls` after thirty calls to one person within a minute, which nobody makes by hand.
- `POST /v1/calls/:id/answer` -> `{"call","join"}`. The first device wins, and every other gets `409 answered_elsewhere`. The same device may ask again.
- `POST /v1/calls/:id/decline`, `/cancel` and `/end` -> `{"call"}`. All three mean "I do not want this call, or not any more". What becomes of it depends on who says so and when: `cancelled` by the caller and `declined` by the callee while it rings, `ended` afterwards. A call that is over answers `200` as it is.
- `POST /v1/calls/:id/join` -> `{"call","join"}`: another way in for the device that is in the call, to come back after it was cut off.
- `GET /v1/calls/:id` -> `{"call"}`. `GET /v1/rooms/:id/calls?before=&limit=` -> `{"calls":[...],"next_before":null}`, the latest first. `next_before` goes back as `before`.
- What a call allows only while it goes on is `409 call_over` afterwards. `404 call_not_found` is an ID that does not exist, and a call from before the caller's view of the room begins. Whoever may not enter the room gets `403 room_forbidden`.

A Host with an agent in the room reads calls that are over, from the start of that agent's seat. While a call goes on it is not told that there is one.

### The way in

`join` is `{"provider":"livekit","url":"wss://...","token":"...","expires_at":MS}`: the address of the media server and a token for one room, one person and one device. It lets them send a microphone, a camera and a screen, and hear and see the other one.

- The token is good for 60 seconds, to connect. Whoever is in the call stays in it.
- It is in the answer to the one who asked and nowhere else: in no event, push, log or audit entry. No answer of this section may be kept (`Cache-Control: no-store`).
- An app takes one connection for what it sends and another one for what it gets. With one for both, version 0.15.0 of the Rust library now and then stops showing the other person when one's own camera is turned on, and says nothing. There the setting is `RoomOptions::single_peer_connection = false`.
- Leaving a room may never come back. With the same version that was seen once in some thousand calls. An app leaves apart from its window and waits a few seconds at most. Before the next call it starts the process anew that has the library, because all rooms of a process share its threads.
- To mute, or to turn a camera on or off, is between the apps and the media server. This server is not told, and `media` stays what it was.
- The media server has one place for each name. A client that is put out because somebody else came in under its name, though it did not connect again itself, says so with `POST /v1/calls/:id/end` `{"reason":"replaced"}`. The call ends with `security`.
- Anybody in the room of a call who is neither of the two devices nor the recorder is put out, and the call ends with `security`.
- This server closes the room when the call is over, and only then. An app may be put out (`ROOM_DELETED`) a moment before `call_updated` tells it why. It does not ask for another way in then.

### `call_updated`

`GET /v1/events` tells the two people `{"org_id","room_id","call_id","state","media","caller_user_id","expires_at","transcript_state","revision"}` for every change. All devices of the callee ring at `ringing`, and all stop at any other state. A client that wants to know more reads the call.

- An app that shows a call which comes in says so as it opens the stream: `GET /v1/events?rings=yes`. One that does not, for instance because its user has turned that off, says `rings=no`. From this the other person hears whether [anything can ring](#call-answer-hang-up). Without it, or with any other word, that is not known. An app for which it changes opens the stream again.
- A callee who has `calls` at `silent` is not told while it rings. They find it as `missed`.
- A Host with an agent in the room hears two things: that there is [a recording](#the-recording) and no text yet (`transcript_state` is `none`), and that [a text](#the-transcript) was added or corrected (`ready`).
- While a call goes on, a [direct message](#open-and-list) has the same as `active_call`, for an app that was not running when it began. `last_call` is the latest one that is over, with all that `GET /v1/calls/:id` says of it, or `null`. So a list can show a conversation in which somebody called and nobody wrote.
- An app that goes to another network opens the stream again at once. The one that it had is dead, nothing says so, and a computer that nobody pushes to hears of no call meanwhile. See [the stream](../../org-rs/docs/live-artifacts.md#hear-of-it).

### Ringing a phone

With [`org_push`](#notifications), a phone rings while the app is closed. A device that registered a `voip_grant` or `voip_token` and has `org_call/1` among its `features` gets a VoIP push, which the app reports to the system before it asks anybody:

`{"kind":"org-call","org_id","origin","call_id","room_id","caller_name","media","expires_at"}`

- For a phone that gave a [key](#sealed-for-the-phone), `sealed` stands in the place of `caller_name` and `media`.
- It expires with the ring, and at most 44 seconds after it is sent, because a relay takes no call for longer than 45 seconds by its own clock. `expires_at` in it can therefore be up to a second before that of the call. The app then reads the call, and stops ringing if it is over.
- Any other iPhone gets an ordinary [alert](#notifications) of the kind `org-call-alert` with the same fields and `device_id`, and so does one whose VoIP push cannot be delivered while it still rings.
- A call that is `missed` or `cancelled` becomes one alert of the kind `org-call-missed`, without `expires_at`.
- `calls` at `silent` keeps a phone from ringing. A conversation that is muted, or has `notify` at `none`, still rings, but its missed calls are not told.

### Consent to being recorded

A call is recorded only if both people have said yes, and only while both apps show it. Fields and routes speak of
`transcription` here. That was their name before the recording itself could be played.

**Joining is the yes.** Above the button that joins, an app shows this text, in the same size as the rest and not behind a link. It is text 3:

> The sound of calls in this organization is recorded. Both people in a call can play and download the recording, and so can the agents they allow. Either of them can have it turned into text by a speech service of their own choice, and both can then read the text. The recording is deleted after 7 days, or earlier if one of them deletes it. The text stays. By joining you agree to this. You can turn it off for yourself later in Account.

- `GET /healthz` says before anybody is signed in whether to show it: `"transcription":{"text_version":3,"locality":"local"}`. The field is missing where no recorder is set up, and where the policy has `call_transcription` at `off`. Whether the recorder runs at that moment makes no difference.
- `POST /v1/auth/join`, `/v1/auth/oidc/callback` and `/v1/auth/bootstrap` take `"transcription_text_version":3`, the number of the text that the app really showed. The answer `always` is then kept with the joining, with the number and the time. That happens if it is the number of the current text, `device_kind` is `app`, and it is the first device of an account that is no guest's. Whoever was here before and signs in again is not joining, for an administrator's code may be in somebody else's hands.
- Joining never fails because of the number, and no answer says what became of it. After every sign-in an app therefore asks the route below. It shows the text once to whoever has `null` there, with two buttons that answer `always` and `off`.

**Once for all calls:** `GET /v1/me/transcription-consent` -> `{"answer","text_version","current_text_version","locality","answered_at","available","reason"}`. `answer` is `always`, `ask`, `off`, or `null` for somebody who was never asked, which counts as no. `available` and `reason` say the same as in a call, and `not_for_guests` to a guest, who calls nobody and is asked nothing. `PUT` takes `{"answer":"always|ask|off","text_version":3}`: `400 invalid_answer`, `409 consent_text_outdated` where another text is current. `off` is taken whatever text it names, for a no needs none. Only a person answers, or [an agent](#what-an-agent-changes-about-its-owner) that has shown them the text (`403 person_required`).

- `text_version` is the version of the text that the person was shown. A new text voids a yes, and then `answer` is `null` again. An `off` stays.
- A conversation may differ from it, with `transcribe` in its [settings](#messages-reading-and-settings). An `always` there holds for the text that was current when it was said. Under a new one it is as if it were `ask`.

**In a call:** `consent` of each person is `unasked`, `yes`, `no` or `withdrawn`. `consent_source` of a yes is `standing` (their answer above), `chat_setting` or `call`.

- `POST /v1/calls/:id/consent` `{"answer":"yes|no|withdrawn"}` -> `{"call"}`. A yes comes from the device that is in the call. A no may come from any app of that person, and holds at once.
- Nobody agrees in a call to what they were not shown. `409 consent_unanswered` is for a yes from somebody who never answered the question above, and `409 consent_text_outdated` from somebody whose latest answer there was to another text, whichever answer that was. The app shows them the text, sends their answer, and then the yes once more.
- `409 transcription_off` where their setting is never, `409 transcription_unavailable` where there is nothing to agree to.
- A yes stands until it is withdrawn, or until what was agreed to changes. Withdrawing it leaves the answer above as it is. Changing that answer to `off` withdraws from a call that goes on.

**The sign:** once both have agreed, `transcript_state` is `waiting` with `waiting_for_sign`. Each app then shows that the call is recorded, also says it aloud once, and tells the server with `POST /v1/calls/:id/sign` `{"shown":true}`. An app that cannot show it any more sends `false`. Without the sign of both within ten seconds nothing is recorded, and `transcript_detail` is `sign_not_shown`. It begins as soon as both have sent it after all. An app that asked for another way in with `/join` sends it again.

| `transcript_state` | What it means | `transcript_detail` |
| --- | --- | --- |
| `off` | Nothing is recorded at this moment. In a call that is over: nothing was | `declined`, `withdrawn`, `sign_not_shown`, `no_room`, `unavailable`, or `null` |
| `waiting` | Both agreed, and nothing is recorded yet | `waiting_for_sign`, `waiting_for_scribe` |
| `recording` | What they say is recorded, and both apps show it | |
| `none` | The call is over, and was recorded. Nobody has added a text | |
| `ready` | There is a text | |
| `deleted` | One of the two deleted the text. Either of them may add another one | |

- The recorder is in the room of the call as `scribe:<call_id>:<n>`, by the name "Pod transcription". It hears microphones and sends nothing. It is let in only while both have agreed, and put out as soon as one has not. The media server tells the apps of both up to three seconds late, so what they show follows `transcript_state`.
- If it goes away during a call it comes back, and the time between is a gap in the recording. The call itself never waits for it.
- `no_room`: the server has no room for what they say. The call goes on, and nobody has to do anything. Once there is room again, `transcript_state` is `waiting` with `waiting_for_sign`, and it begins when both apps have sent the sign once more. `unavailable` comes and goes in the same way while the recorder cannot write anything down for another reason.
- The policy of the organization has `call_transcription`, `allowed` or `off` (`400 invalid_call_transcription`), in `PUT /v1/policies/org`. `off` stops it for everybody, also in calls that go on. No policy can turn it on for a person. Which speech engine somebody may use for what they have is not for this server to check: a Host goes by `require_local_stt` and the class `confidential_local`.

### The recording

What was recorded of a call is there for both people once it is over, and for every Host that may read the conversation. Nobody else gets it, an administrator neither. It is deleted 7 days after the call, or earlier by one of the two.

`recording` of a call is `{"state","expires_at","size_bytes","deleted_by","gaps":[{"start_ms","end_ms","reason","speaker"}]}`. It is `null` while the call goes on, and where nothing was recorded.

| `state` | What it means |
| --- | --- |
| `processing` | It is being put together, which takes a moment |
| `ready` | It can be played. `size_bytes` is its length |
| `deleted` | `deleted_by` is the ID of whoever deleted it. With `null` its time was over |
| `failed` | Nothing of it could be saved |

- `expires_at` is when it is deleted. An app shows the day from here, and has no number of its own.
- `GET /v1/calls/:id/recording` -> `audio/flac`, one channel, 16 kHz, 16 bit, also of a video call. Both voices are in it. It begins at `active_at` and is as long as the call: where nothing was recorded it is silent. Ranges, `ETag` and `HEAD` work as with [a file](#files).
- `GET /v1/calls/:id/recording?speaker=<user_id>` is one of the two alone, and just as long. So whoever writes the call out knows who said what.
- `409 call_not_over`, `409 recording_processing`, `404 recording_not_found` where nothing was recorded or nothing could be saved, `410 recording_deleted`, `400 invalid_speaker`.
- `DELETE /v1/calls/:id/recording` -> `{"call"}`, by either of the two, or by an agent [for its owner](#what-an-agent-does-for-its-owner) (`call`). It is gone for both at once, also while it is still `processing`. The text stays. Saying it again changes nothing.
- `gaps` are the times of which there is no sound: `paused` (one of them had stopped it, or an app that came back had to show the sign again; no shorter one than a second is named), `transcriber_restarted` (the recorder was interrupted), `no_room`, `recording_lost`, `connection_lost` (with the `speaker` of whom nothing came though they were not muted: for a second or longer in the middle of what they said, or for two seconds or longer while they said nothing). Times count from the beginning of the recording. What lies before the first moment that was recorded is silent and no gap. They stay when the recording goes.

### The transcript

The server writes nothing out. Either of the two may add a text of a call that was recorded, or an agent of theirs, made in whatever way they like. Both read it, and who added it.

- `PUT /v1/calls/:id/transcript` -> `201 {"call"}`, with one of these, up to 4 MiB:
  - `{"text":"..."}`: Markdown, as it is.
  - `{"segments":[{"speaker","start_ms","end_ms","language","text"}]}`: who said what. `speaker` is one of the two, times count from the beginning of the recording, and `language` is a code like `en` or left out. The server makes a page of it for people. An empty list says that nobody said anything.
- It may come as soon as the call is over (`409 call_not_over`), whether the recording can be played by then, or still. `409 not_recorded` where nothing was recorded: somebody did not want that, and a text would pass over their no.
- The first one stands. For the other person and their agents it is then `409 transcript_exists` with `posted_by`. Whoever added it corrects it with the same route, from any device and through any agent of theirs: `200 {"call"}`. The same words once more are no correction.
- A Host needs no more for this than to read the conversation. Where an agent adds the text, or corrects it, the Host says which one with [`Pod-By-Agent`](#what-an-agent-does-for-its-owner), and where its owner did it there themselves it leaves that out. In the owner's app an agent adds one as far as they leave it `call`. `transcript_posted_by` is `{"user_id","agent_name"}`, and `agent_name` is `null` where somebody added it themselves.
- `400 invalid_transcript`: neither of the two or both, no words, or a segment of somebody else or from outside the call.
- `GET /v1/calls/:id/transcript` -> `{"schema":"pod.call-transcript/1","call_id","room_id","artifact_id","state","posted_by":{"user_id","display_name","agent_name"},"posted_at","updated_at","started_at","duration_ms","speakers":[{"user_id","display_name"}],"text","segments":[...],"gaps":[...]}`. Of `text` and `segments` it has the one that was sent, and `null` or none of the other. `gaps` are those of the recording. `404 transcript_not_found` where there is none, `410 transcript_deleted`.
- The same is an artifact of the room in Markdown, with `artifact_kind` `call_transcript`. It belongs to whoever added it, and a correction is a new revision of it. Those who read the room find it with `GET /v1/artifacts?scope=room:<room_id>&kind=call_transcript&q=`. The routes of artifacts do not change it (`403 transcript_fixed`).
- `DELETE /v1/calls/:id/transcript` -> `{"call"}`, by either of the two, or by an agent for its owner (`call`). It takes away the text and its artifact with the earlier revisions, and leaves the recording. Those who could read it get `artifact_deleted` `{"org_id","room_id","artifact_id","deleted_by","ts_ms"}`. Copies that were made before stay where they are.

### What administrators see of a call

The audit log says who called whom, when, with sound or video, how it ended, whether a recording was saved, and who deleted it or added, corrected or deleted a text: `call.start`, `call.end`, `call.security`, `call.recording`, `call.recording_delete`, `call.transcript`, `call.transcript_delete`. It does not say who agreed to what, and holds no word of what was said. That somebody played a recording is not in it.

### Between the servers

- `POST /v1/calls/webhook` is for the media server alone, which signs what it sends with the key that both have (`401 invalid_signature`). What it says is taken as a reason to ask it who is in the room, and never as the answer.
- `/v1/scribe/jobs`, what is below it, and `/v1/scribe/doctor` are for the recorder alone, with a credential of its own that opens nothing else. See [the operator's guide](../../org-rs/docs/calls.md#the-recorder).

## What needs an administrator

A disk that has little room left. Nobody finds that out only when it is full. A server that tells of it names `attention` on its peer card. The examples are in [`fixtures/calls-v1`](fixtures/README.md).

- `GET /v1/org/attention` -> `{"as_of","items":[...]}`, for the owner and the administrators, in an app and on a [Host](#hosts) of their own (`403 forbidden` for everybody else, and for a Host that the organization runs). `items` is empty when there is nothing to do.
- An item has `id`, `kind` and `text`. `text` says in English what it is about, and an app that does not know the `kind` shows that.
- `{"kind":"disk","holds":["files","recordings"],"level":"low|full","free_bytes","stays_free_bytes"}`: a disk, and what of the organization is on it. At `full` the server takes no more [files](#files), and calls go on [without a recording](#consent-to-being-recorded). At `low` there is still time. `stays_free_bytes` is what the server leaves free of it, for the database as well. When somebody has made room it goes away by itself.
- Administrators hear [`me_updated`](#me_updated) with `attention` when the list is another one. Their phones are told once of each item that is new or worse, in a push of the kind `org-attention` with `org_id`, `origin`, `device_id` and the `id`. Of what was gone and came back they are told a day later at the earliest. The keys are `notify.body.disk_low` and `notify.body.disk_full`, with the name of the organization. Only a full disk makes a sound.
