# Codex connection recovery

A persistent Codex app-server can reject a turn with `usage_limit` while a new
connection using the current login works. That error alone does not prove the
whole account, or another model's quota bucket, is exhausted.

Clarp fingerprints the private credential file in memory when opening its
connection. Before admitting a turn it retires an idle connection if credentials
changed or a refresh was requested. Login/logout recycling also defers retirement
when another logical turn is active. No credential contents or fingerprints are
logged. The runtime service, agent identity, model and native thread are preserved.

A failed Codex turn before any output or tool activity can trigger one connection
refresh and one retry of the original admitted message. Admission and connection
retirement share a lock; another active turn prevents immediate recycling. The
next idle admission refreshes a deferred connection. Stop or supersession cancels
the pending retry, including a stop while checking quota.

The fresh connection reads `account/rateLimits/read`. A confirmed exhausted
matching bucket prevents a retry. A missing/sparse bucket is unknown: Clarp allows
one recovery attempt without claiming the account has available quota. A failed
quota read surfaces the original failure. A second usage error ends the attempt;
there is no connection-recovery loop. Requests that already produced output or
started tools are never automatically replayed by this recovery path.

The state stream reports “Reconnecting… Your message is saved.” during the retry
backoff. The PWA displays that state and clears it when normal work resumes. On
failure, the activity summary explains that the reply stopped and the message is
saved. Unverified Codex errors do not create inferred account-wide quota events.
The original provider error remains in the state detail for diagnostics.

## Verification

Run the real dispatcher against an isolated fake stdio app-server:

```sh
uv run --frozen --group dev python -m pytest \
  tests/unit/test_codex_connection_recovery.py \
  tests/unit/test_codex_app_server.py tests/unit/test_turn_dispatch.py
npm test -- tests/state/agent-recovery-banner.test.js
```

The fixtures cover a connection that only recovers after process replacement,
confirmed exhaustion, missing model quota, partial tool activity, unchanged thread
and admitted message identity, active sibling turns, changed credentials, and
cancellation. They use no live credentials or paid provider requests. These tests
prove the recovery mechanism, not a particular provider-side root cause.

### Codex turns and a changed login

When a user switches Codex accounts during a turn, the old attempt can fail after the new
login is in place. For an unbound chat the Host compares the workspace and user at dispatch
with the current login. On a sign-in refusal or the specific Codex refresh and network policy
errors observed across a switch, a changed membership and a different access token
allow that turn to continue on its original thread. An expired incoming token must have a
renewal token so Codex can renew it. Other agents keep running. Without evidence
of the change, including after reattaching to an attempt across a Host restart, the ordinary
failure rules apply.

On a Host managing its accounts, an actual usage limit can stop the other Codex turns and
release their shared login locks. A pending switch can then acquire the exclusive lock if no
other holder remains and its wait has not ended. With an owner selector the switch prompts another selector
check. Otherwise the Host asks Hotseat for fresh quota on the newly active login. A turn
resumes when that reading confirms the selected account has room for its model. Without
a free account the Host checks again when the exhausted account-wide windows reset.
Another model’s separate limit cannot extend a reset Codex gave the turn. A failed
switch or an unreadable quota cannot by itself release waiting turns.

On a Host without a selector, a confirmed reset of the active account prompts a
fresh quota check even if no login changed. Pod also checks saved confirmations
after a restart. It still waits for room on the active account for the requested model.
For a manual refill without a receipt, Pod must have observed the same account’s
weekly window full and then seen its deadline advance by at least an hour. That
comparison is in memory. After a restart without either piece of evidence a chat
can still wait for its original deadline.

Two Codex processes can also try to renew the same login at once. If one gets a sign-in
refusal after the other has saved a newer generation, Pod first retries the affected turn
once on that generation. This requires the same workspace and user, a later refresh time,
a changed renewal token and a different access token that has not expired. Only fingerprints
and times are compared in memory. A quota limit still requires a different membership.
If Codex reports an already-used refresh token and the replacement is missing, a Host
managing accounts waits three seconds for the winning process to save it. Only the affected
turn waits. If no replacement appears, ordinary account recovery applies.
