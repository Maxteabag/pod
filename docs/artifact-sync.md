# Refreshing visible cards and lists

Check `GET /server-info` for `artifact_sync` in `capabilities.features`. The maximum
number of known IDs is `capabilities.artifact_sync.max_known_ids` (500 in Host
contract 385). Split longer sets into independent requests. Without the feature,
use the existing GETs. No client version or contract number is required.

Send a read-only `POST /artifact-sync` with the usual authentication and client
headers. Each section is optional. The example asks for an open chat and the three
lists an app can check together in the background. The recent list and attention
can still load independently without waiting for this read.

```json
{
  "representation": "summary-v1",
  "chat": {
    "agent_id": "agent-a",
    "session": "notes",
    "known": [{"artifact_id": "older", "validator": "v"}, {"artifact_id": "newer"}],
    "history": {"limit": 200}
  },
  "recent": {"limit": 50},
  "inbox": {"limit": 200, "validator": "i"},
  "pins": {"validator": "p"},
  "libraries": {"include_agents": true, "validator": "l"}
}
```

The default representation is `summary-v1`. A malformed request, duplicate ID or
oversized set fails as a whole. A successful HTTP 200 has only the requested
sections. An omitted or failed section says nothing about what to remove.

## Library placements

Only when the Host advertises both `artifact_sync` and `artifact_library_memberships`,
send `"memberships": true` at the top level to refresh all placements. Artifact rows
then include `library_ids` (primary first) and `library_revision`. The catalog counts
direct placements in `artifact_count` and distinct artifacts below and including each
library in `branch_artifact_count`. An edit to an extra placement changes the card
validator even when the primary and content timestamp stay the same. Keep validators
and cursors separate for each mode. Without this option the primary alone is shown.

## Chat

`chat.status` is `ok`, `retry` or `unavailable`. On success, `chat.known` answers
each ID exactly once, in request order.

- `unchanged` includes the supplied `artifact_id` and current `validator`.
- `changed` includes both plus `artifact`, the current list row. Omit the validator
  for a first read. Invalidate any older detail when the row changes.
- `unavailable` includes only the status and supplied ID. Remove that card in
  this chat. This is the same answer for a missing, discarded, moved or inaccessible
  card. An unavailable chat clears that chat and marks all requested IDs unavailable.
  A temporarily unreadable chat returns `retry`.

Scope the request to the selected Host, connection, reader and chat. Never use
a stale response after the selection or access changes. A validator grants no
right to open, export or act on a card. Authorize those actions separately.
A missing ID on a recent page does not revoke it.

## Pages

`chat.history` orders by creation time and ID descending. `recent` uses update
time and ID descending. Each `page` carries `artifacts`, a `validators` map keyed
by ID, `validator`, effective `limit`, `has_more` and `next_cursor` (null at the
end). Keep history's continuation independent of the displayed count and a
refresh of the newest page.

For `inbox`, `pins` and `libraries` the validator covers the entire ordered
result. Each page carries the same paging fields and `artifacts` (or `libraries`).
Give the last complete validator on the first request. An `unchanged` section
keeps the accepted result. To continue a page, send `cursor` with the same
options and no validator. A different snapshot yields `reset`. Restart that
section and never mix pages. Reject duplicate rows or repeated cursors.
Only replace a list when complete, including when explicitly empty.

Keep prior state on a transient `retry`, subject to any explicit revocation.
A limited device can read the same sections it may fetch separately. It
receives `unavailable` for libraries. Organization and bound-agent access
are checked before looking up cards and publishing results.

If another agent’s book cannot be read, a list page can still contain useful
updates. A page with `incomplete: true` gives `retry_agent_ids` for the affected
agents. Apply the rows received without deleting absent cards or accepting a
complete-list validator. Retry the section with increasing backoff. An unreadable chat itself always
returns `retry`. Readable cards of an archived agent still belong to that chat.
An organization sign-in ending does not remove the owner’s local chat cards.
Reading a remote document still requires its own organization authorization.

## Job polling

With `background_jobs_page_validator`, an app with full access may store
`X-Pod-Page-Validator` from a successful `GET /background-jobs?after_revision=N`
only after applying the full answer or delta. Poll with the resulting `revision`
and echo that validator as `If-None-Match`. A 304 confirms the whole first page,
including its order, `ended_next` and `snapshot_revision`. The latter remains
the event floor. Keep older ended pages separate. If a transport does not carry
the headers, use the existing revision read and apply its response normally.
