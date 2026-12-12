# Shared native artifact types

An organization can share a reusable native layout with all its members.
Each Host supplies its own instance data and binds the template locally.
The catalog uses the Org SQLite database and the existing Org bearer API.
It needs no provider account, object store or external renderer.

The validator lives in `contract/pod-ui-v1` and is shared with the
Host. The Org Dockerfile uses the repository root as its build context.
Its Docker ignore list includes only the Org sources and that contract.
Build with `docker build -f org-rs/deploy/Dockerfile -t pod-org-host:local .`.
Both Compose files select that context.

## Access

Send an Org access or enrolled Host token as `Authorization: Bearer <token>`.
Active members and group administrators can list and fetch types. Only an
effective `org_owner` or `org_admin` can publish, replace or delete one.
A managed Host has member permissions even when assigned to an owner.
External guests and runners have no access. An individual grant for an
artifact under `/v1/artifacts` confers no catalog privileges.

## Publish and retrieve

Send this JSON directly to `PUT /v1/org/artifact-types/team-report` with
`Content-Type: application/json`.

```json
{
  "schema": "pod_ui_v1",
  "type_id": "team-report",
  "name": "Team report",
  "parameters": {"team": "string", "rows": "array"},
  "spec": {
    "header": {"title": "Report for {{team}}"},
    "blocks": [
      {"type": "table", "id": "scores", "headers": ["Name", "Score"],
       "rows": "{{rows}}", "sortable": true}
    ]
  }
}
```

- PUT creates or replaces the entire definition. It returns HTTP 200 with
  `{"type_id":"team-report","spec":<definition>}`. The outer `spec` holds
  the entire object above, including its own `spec` and any desktop layout.
- `GET /v1/org/artifact-types/team-report` returns that same envelope.
- `GET /v1/org/artifact-types` returns `{"artifact_types":[...]}` containing
  those envelopes ordered by case-sensitive type ID. An empty list is valid.
  If the response includes `next_after`, pass that ID as `?after=<id>`
  until a page omits it. Each page fits within the Host's 4 MiB read
  limit, including templates up to 128 KiB each. A row from an incompatible
  version appears by ID in `incompatible` and its contents stay out of
  the response. A page can contain only incompatible entries. Every page
  checks current membership. The Host follows these cursors for
  `list-types --org`.
- `DELETE /v1/org/artifact-types/team-report` returns HTTP 200 with
  `{"ok":true,"type_id":"team-report"}`. Existing Host instances are separate.

PUT to the collection uses the definition's `type_id`. DELETE on the collection
requires `?type_id=team-report`. Neither form changes the permission check.
The path and body IDs must match. Use 2–64 ASCII characters, starting with
a lowercase letter, continuing with lowercase letters, digits, underscores
or hyphens, and ending with a letter or digit. Names are 1–120 characters.
PUT accepts up to 128 KiB.
Optional fields are `desktop_layout` (another native spec), `desktop_only`
(boolean), `refresh_interval_sec` (zero or at least five seconds) and `parameters`
(a map to `string`, `number`, `boolean`, `array` or `object`).

## What is shared

Both layouts use native dashboard `header`, `sections` and `blocks`. Legacy
aliases and explicit button actions are preserved. Block IDs must be unique
within each layout and tab IDs within their tab set. The catalog keeps
placeholders intact. In this example the Host inserts the team into a title
and supplies the entire rows array for the exact binding `{{rows}}`.

Only publish text and constants that every member can see. The catalog rejects
instance `data`, unknown fields, shell hooks (`command` and `action_command`),
HTML renderers, unknown block types and executable action types. It cannot
distinguish a private value pasted into a title from ordinary text. Code,
diff and markdown bodies are display text. Org never runs a command, follows
a URL, sends a prompt or triggers an action. The consuming Host must validate
bound values, including web URL schemes and action payloads, and require an
explicit user action. A named action carries no implementation or authority.

## Consistency and errors

Writes recheck credentials and permissions inside the SQLite transaction.
They advance the administrative generation and honor the existing Org
`If-Match` precondition. Each successful PUT or DELETE appends an
`artifact_type.publish` or `artifact_type.delete` entry to the Org audit
chain in that transaction. The resource is the type ID. Metadata holds
the SHA-256 of the stored compact definition. The audit entry omits the
layout and any supplied text. An audit failure rolls back the change.

A missing or inactive credential returns 401, insufficient privileges 403,
an unknown type on GET or DELETE 404, a stale precondition 412 and an oversized
body 413. A well-formed JSON document that fails definition validation returns
400 with `error` set to `invalid_artifact_type`.

## Two-member HTTP fixture for the integrated lab

The [catalog test](../crates/org-server/tests/member_api/artifact_types.rs)
uses a loopback Org server with a fresh on-disk database. Its
[team-report.json](../crates/org-server/tests/member_api/fixtures/team-report.json)
is a complete PUT body. The identities and credentials in this scenario
come from the public HTTP endpoints. No database inserts or existing
accounts are needed.

1. On an isolated Org server, set a fresh private `POD_ORG_BOOTSTRAP_TOKEN`
   before first startup. Send `POST /v1/auth/bootstrap` with
   `{"bootstrap_token":"<bootstrap>","email":"owner@example.test","display_name":"owner","device_name":"lab"}`.
   Save the returned owner's `access_token` in memory.
2. With that bearer, send `POST /v1/invites` separately for
   `publisher@example.test` (`org_admin`), `alice@example.test` (`member`)
   and `bob@example.test` (`member`). For example, Alice's JSON is
   `{"email":"alice@example.test","display_name":"alice","role":"member","groups":[]}`.
   For each 201 response exchange its one-time `code` immediately using
   `POST /v1/auth/join` with `{"code":"<code>","device_name":"example"}`.
   Keep each account's own `user.id` and `access_token`.
3. For each identity, send `POST /v1/auth/device/start` with
   `{"host_name":"alice","mode":"personal"}` using its own display name.
   Use that identity's access bearer on `POST /v1/auth/device/approve`
   with `{"user_code":"<user_code>"}`. Send the original
   `{"device_code":"<device_code>"}` to `POST /v1/auth/device/poll`.
   The approved response has `host_id`, `host_token`, `org_id`,
   `org_public_key` and `user_id`. Check the user's ID and the host ID
   returned at approval. Keep codes and tokens out of logs.
4. For separate test Hosts use the same loopback `POD_ORG_URL` and pinned
   `POD_ORG_PUBLIC_KEY` from the poll result, with each Host's own
   `POD_ORG_TOKEN` set to its `host_token`. The test verifies each
   `GET /v1/bundle` signature and user binding. Use the owner's or publisher's
   enrolled Host to share `team-report`. Alice and Bob can both list and
   retrieve it, including after the Org database is reopened. Both receive
   403 for PUT and DELETE. The publisher can replace the template, then
   delete it. Subsequent member reads see 404 and an empty list.

Use distinct data on each consuming Host. For example, Alice's local
instance can have this data object.

```json
{
  "team": "North",
  "score": 9,
  "details": true,
  "list_items": [{"title": "North update", "value": "Ready"}],
  "rows": [["North", "9"]],
  "points": [{"label": "Mon", "value": 7}, {"label": "Tue", "value": 9}],
  "args": {"team": "North"}
}
```

For Bob use `South` and a different score. The shared definition should
still contain `{{team}}`, `{{list_items}}` and `{{rows}}` for both reads.
Only the consuming Host should have the corresponding instance values.
The Org test covers enrollment, template transport and permissions. Client
binding and rendering are separate integration checks.
