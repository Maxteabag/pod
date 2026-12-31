# Live artifacts, files and events

An artifact can change after it is published. Each change makes a new revision,
everybody who may read the artifact hears of it at once, and the earlier
revisions stay readable. An artifact can also show a file, such as a picture or
a video, or be nothing but that file.

Send an Org access, enrolled Host or runner token as
`Authorization: Bearer <token>`. The examples expect the server in
`POD_ORG_URL` and the token in `POD_ORG_TOKEN`.

## Publish and change

```sh
curl -sS "$POD_ORG_URL/v1/artifacts" \
  -H "Authorization: Bearer $POD_ORG_TOKEN" -H "Content-Type: application/json" \
  -d '{"title":"Plan","scope":"org","content":"# First"}'
```

The answer is 201 with the whole artifact. `GET /v1/artifacts/{id}` returns the
same. The number of the revision is also the `ETag`, here `"1"`.

```json
{
  "id": "art_example", "artifact_id": "art_example", "org_id": "org_example",
  "scope": "org", "title": "Plan", "summary": "", "content_type": "text/markdown",
  "content": "# First", "media_id": null, "sha256": "<of the content>",
  "revision": 1, "created_at": 1767225600000, "created_by": "usr_example",
  "updated_at": 1767225600000, "updated_by": "usr_example",
  "owner_user_id": "usr_example", "source_room_id": null, "source_agent": null,
  "artifact_kind": null
}
```

`artifact_kind` is `null` for what a member or an agent published. The server
sets it on what it made itself.

`PUT /v1/artifacts/{id}` takes any of `title`, `summary`, `content`,
`content_type` and `media_id`. What is left out stays as it is. Say which
revision the change was made from, with `If-Match: "1"` or with
`"expected_revision": 1` in the body.

- 200: the artifact at its new revision.
- 409 `revision_conflict`: somebody else was first. `current_revision` and the
  `ETag` say how far it has come. Read it again, put your change into what is
  there now, and send that with the current revision.
- 428 `revision_required`: neither of the two was sent.
- 400: `invalid_revision`, `empty_update` with nothing to change,
  `missing_content` where nothing would be left, or `scope_fixed`. An artifact
  stays in the scope it was made for.

`GET /v1/artifacts/{id}/revisions` lists `revision`, `sha256`, `updated_at`,
`updated_by` and `summary`, the latest first.
`GET /v1/artifacts/{id}/revisions/{revision}` returns the whole artifact as it
was then.

## Who may read and change it

- `private`: its owner alone.
- `org`: every member, runner and Host. Guests have no access.
- `group:<slug>`: the members of the group and the Org administrators.
- `room:<room_id>`: whoever may read that room. For a [direct
  message](../../contract/org/SPEC.md#direct-messages) that is the two people
  and the agents they let in, and nobody else.
- A grant for one artifact, which a guest can have too, is for reading only.
  Grants do not open what belongs to a room.

Whoever may read it by its scope may change it, so check `updated_by` and the
revisions to see whose text it is. `source_room_id` links an artifact to a room
that the publisher has access to. What is made in a direct message has the scope
of that room (400 `dm_scope_required`) and keeps it (400 `dm_scope_fixed`).

`GET /v1/artifacts` lists what belongs to a room only for
`?scope=room:<room_id>`, also for those who read the room. So a search among the
other artifacts never carries something out of a conversation.

A change withdraws the artifact from a
[front desk](team-sharing.md) that published it. Review the new text and
register it again.

## Files

Send the bytes themselves, with their type.

```sh
curl -sS "$POD_ORG_URL/v1/media" \
  -H "Authorization: Bearer $POD_ORG_TOKEN" -H "Content-Type: image/png" \
  --data-binary @plan.png
```

The answer is 201 with `{"media_id":"med_example","sha256":"...",
"size_bytes":48211,"content_type":"image/png"}`. A file has at most 50 MiB
(413 `media_too_large`). An empty body is refused (400 `empty_media`), and so
is a form (415 `raw_bytes_required`). Guests cannot upload. The same bytes are
stored once, and get the same `media_id` whoever sends them with the same type.

`POST /v1/media?room_id=<room_id>` sends the file to a room instead. Only those
who read the room can open it, and everybody else gets 403 `media_forbidden`. It
always gets a `media_id` of its own, and only an artifact of that room can show
it.

Put the ID into `media_id` of an artifact, or name it in the content, for
example as `![Plan](/v1/media/med_example)`. An artifact without content of its
own takes `content_type` and `sha256` from the file. `"media_id": null` in a
change takes the file away.

`GET /v1/media/{media_id}` returns the bytes with their `Content-Type`,
`ETag: "<sha256>"` and `Cache-Control: private, immutable`. It answers a
matching `If-None-Match` with 304. It does not serve byte ranges, so fetch the
whole file before playing it.

A file is open to whoever sent it, and to those who may read an artifact that
shows it or did at an earlier revision. One that no artifact shows yet is open
to every member who has its ID. Everybody else gets 404 `media_not_found`, and
cannot show it in an artifact either.

## Hear of it

`GET /v1/events` is a stream of server-sent events about everything the caller
may read.

```
id: 41
: open

id: 42
event: artifact_updated
data: {"artifact_id":"art_example","org_id":"org_example","revision":2,...}
```

- `artifact_created` and `artifact_updated` carry `artifact_id`, `org_id`,
  `revision`, `updated_at`, `updated_by`, `title`, `content_type`, `media_id`,
  `sha256` and `source_room_id`. Fetch the artifact for its content. Of what
  belongs to a room, `title`, `content_type`, `media_id` and `sha256` are `null`.
- `room_notice` carries `org_id`, `room_id`, `notice`, `seq` and `ts_ms`. The
  notice is `created`, `message`, `stopped` or `resumed`. With `message`, `seq`
  is the number of the message, and otherwise `null`. Read the text in the room.
- `dm_updated` and `member_updated` are described in the
  [specification](../../contract/org/SPEC.md#direct-messages).

Keep the last `id`, and send it as `Last-Event-ID` when you connect again. All
that came after it follows in order. `?after_seq=<id>` does the same. Without
either, the stream begins with what happens next. Its first block has an `id`
and no data, so there is always a place to go on from. To miss nothing, open
the stream first and then read the list. An event may be older than what you
have read, so compare `revision`.

Nobody says that a line is dead. While nothing happens the stream sends a line
that begins with a colon, at least every 15 seconds. Open it again if nothing
came for 20 seconds, and at once when the device goes to another network.

Access is checked again for each event as it is sent. The stream ends with the
session it was opened with.

`GET /v1/rooms/{id}/events` carries `artifact_updated` too, for artifacts whose
`source_room_id` is that room and that the listener may read. The `id` there is
still the number of the last message. The changes after that message are sent
again on return, so compare `revision` here as well.

## Where it is kept

The files are in `media` in the data directory, next to `org.db`. Back them up
together. Revisions and events are kept for good, and each revision holds its
whole content. The [audit log](../../contract/org/SPEC.md) records
`artifact.create`, `artifact.update` and `media.upload`, with a hash of the
content except for what belongs to a room.
