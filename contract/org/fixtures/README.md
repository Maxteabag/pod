# Wire fixtures

One file for each request, answer, refusal, push and event of member profiles and direct messages
(`people-v1/`), of calls (`calls-v1/`), of artifacts that people share, change together and
restore (`artifact-refs-v1/`), of what an agent is told (`agent-feed-v1/`), of pushes that only the
phone can read (`sealed-push-v1/`) and of those to Android phones (`android-push-v1/`), and of what the
owner of an organization leaves to its members (`policy-v1/`). [SPEC.md](../SPEC.md) says what they
mean. A client builds and tests against these files alone; no server is needed.

`org-rs/crates/org-server/tests/wire_fixtures.rs` sends every request in here to the real server and
compares the answer, so a file that is wrong fails the build of the server. A change to the wire
changes a file, and a new route or error adds one.

An exchange:

```json
{
  "as": "alice",
  "request": {"method": "PATCH", "path": "/v1/me", "headers": {"If-Match": "\"1\""}, "body": {"bio": "Release planning"}},
  "response": {"status": 200, "headers": {"ETag": "\"2\""}, "body": {}}
}
```

- `as` is whose session sends it. `alice` and `bob` are members, each on a phone that may read their
  direct messages. `bob-desktop` is his second device. `alice-new` is a device of hers that nobody
  has approved, and `alice-old` one whose app has not said what it is. `alice-host` is her Host with
  its Host token, with an agent of hers in the conversation (in `agent-feed-v1`, `agent-alice-2` is
  one that is not), and `alice-host-session` that Host with a sign-in of its member. `alice-host-new`
  is another Host of hers, `alice-host-old` one that an administrator has signed out, and
  `alice-host-managed` one that the organization runs. `alice-iphone` is a device that she let in
  herself. `bob-host` is the Host of bob. `carol` owns the organization and
  is in none of these conversations, and `carol-host` is her Host, which works for her. `dave` is a member in `calls-v1`, and an external guest
  elsewhere. `erin` administers the organization and does not own it (in `calls-v1` she is a member
  who has just joined), and `carol-host-session` is a Host with a sign-in of its owner. `nobody` sends
  no token.
- `file` in a request is a file of the same directory that is sent as the body, and `bytes` a body of
  that many zero bytes. Without either, `body` is sent as JSON. In it `{"$repeat": ["x", 3]}` stands
  for the text `xxx`.
- `bytes` in a response is how long its body is, where that is a file or a part of one.
- An event has `to`, who hears it, and `stream`, where. `data` is the data of the SSE frame.
- A push has `to`, whose phone it is for, and `push`, one entry of `notifications` as the relay takes it.
  One that is sealed also has `opens_with`, the private half of a made-up key as base64url, and
  `opened`, the payload that the app goes on with. One to an Android phone has `arrives`, the data that
  its app is given: Google hands on every value as a text.

IDs are written for people to read: a real one is the same prefix and 32 hexadecimal digits. Every
time is the first moment of 2026, or as long after it as the field needs. Tokens, signatures, hashes,
page marks (`after_…`, `before_…`), places in the log (`cursor_…`) and the text of `message` are
examples, and only their type is fixed. So are a code that somebody types (`K7QF-2MXP`), the number
that two devices show (`47`), how many seconds are left (`expires_in`) and how much room there is on a
disk (`free_bytes`, `stays_free_bytes`).

Fields may be added to an answer. A client passes over what it does not know, and over a `change`,
`state` or `reason` that it has no word for.

`merge-v1/` is no wire. It says what two versions of an artifact that were made from the same
one come to, for the server and for every Host that puts texts together itself: `texts.json` for
texts by their lines, and `versions.json` for whole versions, where `mine`, `theirs` and `merged` name
only what is another than in `base`. `merged: null` and `conflicts` mean that both changed the same
place, so that somebody has to choose. With `replaced` both had changed the files, and those of
`mine`, the last one to be written, stand.

`calls-v1/speech/` is what simulated callers say to each other. Its
[README](calls-v1/speech/README.md) says how it was made.
