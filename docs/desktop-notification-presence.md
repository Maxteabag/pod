# Desktop activity and mobile message alerts

The desktop setting **Pause phone alerts while active on desktop** defaults on.
It suppresses iOS and Android message alerts while the desktop window is foreground,
the current Linux logind session is active/unlocked, and input or activation
occurred within two minutes. Minimizing, losing focus, locking, sleep, disabling
the setting, or losing the Host connection releases activity. Resume requires
fresh interaction. This does not mute desktop alerts or change unread state.

A desktop process has a random instance UUID and increasing sequence counter.
It renews active presence every ten seconds via authenticated full-access
`POST /desktop-presence`, with `instance_id`, `sequence`, boolean `active`, and `sent_at_ms`. Reports older than
45 seconds or more than five seconds in the future are rejected. Lease expiry
is capped relative to sending time; a delayed packet cannot renew an old activity
window. The desktop request has a five-second transfer timeout.
The Host fixes expiry at 45 seconds; clients cannot select their own TTL.
Inactive reports retain a sequence tombstone so a delayed active request cannot
reverse a release. Keys are bound to the authenticated principal and instance.
Multiple desktops retain independent leases; releasing one cannot clear another.
Limited or unauthenticated clients cannot publish presence. Revoked paired
devices no longer suppress alerts.

The Rust Host keeps up to 256 desktop instances in memory and prunes
inactive entries after five minutes. The Host checks each reporter’s
current access. A restart clears the presence list. A desktop must renew
its lease before it can suppress alerts again.

Both mobile delivery paths read presence when they take an alert up, and
give it to the [Attention Arbiter](notification-policy.md#the-attention-arbiter)
as a fact. A reply to a message typed in the desktop app is not sent while a
desk is present. Suppression leaves the chat’s unread position and event
stream intact. The Host never replays an ordinary reply simply because the
desk went away.

A question can still need an answer. The Host records each waiting
recipient separately and asks the arbiter again after three minutes and when
the desk is left, including after a restart. A read through the question, a changed decision revision,
expiry or withdrawal can cancel that reminder. Reading an earlier reply
leaves the question pending. A call and a silent read are independent of
desktop presence. A phone alert already sent cannot be recalled here.

On Linux a desktop client watches login1 (GetSession/GetUser Display discovery,
Active/LockedHint updates and PrepareForSleep) and fences stale responses with
query generations. Unknown or unsupported session/lock monitoring must fail open
(phone alerts continue).
Screenshots never enable real desktop presence. Presence failures on older Hosts
are non-disruptive and expire naturally; matching Host and desktop deployments
are required for suppression.

## Verification

The [isolated multi-device lab](../server-rs/tools/tests/unread-push.md)
uses a disposable Host, a fake relay and a local Android transport.
Its default scenario checks lease order and suppression. Add `--reminders`
to exercise the actual three-minute timer with an intervening restart.
The Slint check `desktop` uses its own simulated login state and private bus.
