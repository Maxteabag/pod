# Keeping an assigned Host awake

Enable reporting on an individually assigned managed Host with
`POD_HOST_MODE=managed`, its Org HTTPS base URL (`--org` or `POD_ORG_URL`)
and the scoped Org bearer in `POD_ORG_TOKEN`. The Host also accepts
`CLARP_ORG_TOKEN` and, in managed mode, `POD_ORG_HOST_TOKEN` as fallbacks.
A personal Host joined to an Org sends no activity reports by default.

The two credentials serve different directions.

- The Host reports to the Org with the same revocable `kind=host` token
  it uses for policy. Its user and Host IDs must both match the active
  assignment. An app access token cannot enroll a Host.
- The Org calls the Host with the separate owner credential sealed in
  `managed_hosts.host_token_enc`. For a proxied deployment, provision that
  unique credential in `CLARP_HOST_TOKEN_ALIASES` alongside a distinct,
  local-only `CLARP_HOST_TOKEN`. A change of origin requires a fresh
  credential. The Org validates and pins the registered HTTPS origin and
  follows no redirects. Loopback transport is for isolated test fixtures.

## Activity and wake

`GET /host/activity` requires a Host administrator bearer in the header.
The response contains only aggregate work counts, for example

```json
{"active_turns":0,"active_jobs":1,"keep_awake":true}
```

A live turn or a queued or running background job keeps the Host awake.
This includes jobs that outlive a turn or survive a Host restart. Provider
and helper mirrors do not count twice. Finished jobs, client presence,
paused queues and future schedules do not count.

A managed Host samples local work every two seconds and sends the same
JSON to `POST /v1/me/host/activity` on startup, on a busy/idle change and
about every two minutes while busy. A successful report returns 204.
Transient failures have three retries with delays of 2, 8 and 30 seconds.
A 401 or 403 stops the reporter. Idle reports remove the lease.

The Org process reopens persisted active leases on startup. It probes
each due Host every 90 seconds. Reports never postpone a due probe.
A newer report supersedes any pending probe result, including idle.
Leases expire after 270 seconds without confirmation. Transient probe
errors get two retries after 30 and 60 seconds. Invalid responses and
authorization failures end the lease. Revoking the bound token, disabling
the assignment or suspending its user removes the lease.

To wake one Host explicitly, send an authenticated
`POST /v1/managed-hosts/{id}/wake` with no body. Use the assigned member's
device session or an authorized Org administrator session, including for
a scheduler. Only an Org owner can administer another owner's assignment.
The Org performs one activity read at the registered address and returns
its JSON, or 502 if the Host cannot confirm activity. A manual wake
does not enroll an idle Host. The manager never polls the directory to
discover work.

## Link a manually registered personal Host

The automatic provisioner receives an organization credential for the assigned
member, separate from the Host's own owner bearer. A pre-existing Host needs
the same binding before the service can identify and wake it.

After an administrator registers a dedicated Host with its own HTTPS origin
and owner credential, the assigned member signs in with an app
(`"device_kind":"app"`) that may read their direct messages, and sends
`POST /v1/me/host/credential` with `{"host_id":"the-assigned-id"}`. A 201
response returns `host_id`, the one-time `org_token` and `expires_at` in Unix
milliseconds. Put the token in this Host's private secret store. Never log
the response or use it as the mobile-to-Host bearer. A second request returns
409 unless the member includes `"rotate":true`. Rotation ends the old
credential and its activity lease immediately. Update the deployment and
verify a fresh report after rotation. The credential also ends when the device
that asked for it is signed out as stolen.

Only the assigned member may enroll. Shared, disabled, automatic and guest
assignments cannot use this endpoint. An independently enrolled personal
device token has a different Host ID and cannot keep this assignment awake.

## Scheduler and scale-to-zero behavior

For a scheduled prompt, an external scheduler with a current authorized
session calls the wake endpoint before the prompt is due. Wait for HTTP 200
and then dispatch the prompt separately. An idle response means the Host is
reachable and has no current work. A 502 means readiness is unconfirmed.
The scheduler owns retries and prompt deduplication. Wake alone never
queues a prompt or creates a keepalive lease.

If a scheduled wake observes an idle Host that still has a lease, Org
cancels its pending ping in the same transaction as the wake audit entry.
An overlapping activity report or a successful competing read invalidates
the old observation. A busy response preserves the next due time, and a
failed wake leaves the existing keepalive schedule alone.

For HTTP scale-to-zero, use one always-on Org replica and zero to one
replicas per Host. A 600-second idle cooldown leaves room for the 90-second
probe and bounded retries. The per-agent prompt setting
`CLARP_HEARTBEATS_DISABLED=1` is independent of managed work reporting.
Scale-in during inactivity is only one cause of shutdown. A restart,
revision replacement, platform interruption or prolonged outage can still
interrupt active work. Retain durable job state and verify recovery on
the selected platform.

## Intent and buffered chat

For a provisioned, individual workspace, set `HOST_WAKE_URL` to the operator's
HTTPS wake endpoint. It uses the same deployment bearer and optional private
address pin as the [lifecycle hooks](host-lifecycle.md). Org sends only
`org_id`, `user_id`, `host_id` and `slug`. The operation must be idempotent.
HTTP 200, 202 or 204 means activation can proceed. Only a valid authenticated
`GET /host/activity` confirms readiness. Without a hook the member routes can
wake an enrolled individual Host through that probe alone.

`POST /v1/me/host` advertises `intent_buffered_wake: true` on eligible
provisioned assignments with the hook configured. Operators of static Hosts
can also set `HOST_MANUAL_WAKE_ON_INGRESS=1` to advertise this feature after
individual enrollment. Their own authenticated activity GET activates them.
A static assignment never calls the automatic provisioner in this mode.
Desktop and iOS save the
assignment ID and scope it to that Org and Host. Re-add an existing workspace
to discover the flag. A live chat uses direct delivery unless a buffered send
for the same chat is still in flight. A buffered retry keeps its original
route even after reconnect. Routed voice commands, older clients and
unadvertised assignments keep their existing Host paths.
No Host or iOS minimum version changes. The member routes require the signed-in
device's Org access bearer. Host bearers, runners, external guests, shared
assignments and administrators acting for someone else cannot use them.

- At workspace open or first input, POST `{"host_id":"…"}` to
  `/v1/hosts/me/wake-intent`. The response gives `status` (waking, ready or
  warm) and `elapsed_ms`. There is one activation per Host at a time and a
  30-second warm window. More than 30 intents per Host in 30 seconds get
  HTTP 429. A real send has a separate path.
- POST the chat's `/send` JSON plus `host_id` to
  `/v1/hosts/me/buffered-sends`. Include a nonempty `session`, `text` and
  stable `client_msg_id`. A new send returns 202 with `id` and
  `status: "buffered_at_edge"` after SQLite commits the sealed payload.
  `dispatched` means the worker has authorized the attempt. Neither state
  confirms delivery. A retry for the same member, Host, session and client
  ID returns that receipt. Reusing the key for different text returns 409.
- GET `/v1/hosts/me/buffered-sends/{id}` with the same membership. Only
  `delivered` includes the matching successful `host_response`. Apply its
  queue semantics and resume the existing authenticated Host event stream.
  `failed` and `revoked` include a reason in `error`. After offboarding, the
  account itself cannot read status or start another wake.

The worker claims one Host at a time per lease and drains its sends in insertion
order. Restart recovery waits for an abandoned lease to expire (70 seconds).
A lost transport response can require another HTTP attempt. The Host's durable
`client_msg_id` admission prevents another turn. Unconfirmed sends expire after
three minutes, checked at claim time. A timeout after dispatch is uncertain.
Revocation cancels pending rows and clears their payload in the revocation
transaction. A request already dispatched cannot be recalled. Terminal rows
keep the idempotency key and receipt. Protect the Org database and signing key
together. No wake, buffer write or claim records service usage.
