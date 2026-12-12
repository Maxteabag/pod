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
