# Live artifacts, files and events

There is one of each artifact, however many people it is shared with. A change
makes a new revision of it, everybody who may read it hears of that at once,
and the earlier revisions stay readable and can be brought back. An artifact
can be a text, or a podcast, a video, a gallery or any other thing that Pod
makes, with all its files.

Send an Org access, enrolled Host or runner token as
`Authorization: Bearer <token>`. The examples expect the server in
`POD_ORG_URL` and the token in `POD_ORG_TOKEN`. The
[specification](../../contract/org/SPEC.md#5-shared-artifacts-library) has
every field and refusal.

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
  "title": "Plan", "summary": "", "artifact_kind": null, "version_label": null,
  "content_type": "text/markdown", "content": "# First", "payload": null,
  "media_id": null, "size_bytes": null, "sha256": "<of the content>",
  "scope": "org", "members": [],
  "sharing": {
    "mode": "org", "shared_count": 0, "scope_role": "edit",
    "sharing_revision": 1, "can_manage": true, "my_role": "owner"
  },
  "revision": 1, "restored_from": null,
  "created_at": 1767225600000, "created_by": "usr_example",
  "updated_at": 1767225600000, "updated_by": "usr_example",
  "updated_by_name": "Example", "updated_by_agent": null,
  "owner_user_id": "usr_example", "source_room_id": null, "source_agent": null,
  "copied_from": null
}
```

What is more than a text says what it is in `artifact_kind`, such as `podcast`
or `gallery`, and has everything its viewer needs in `payload`, a JSON object of
at most 1 MiB. The server keeps both as they are. `call_transcript` is for what
the server itself wrote.

With a `client_artifact_id`, a name that is new for each artifact, the same
request can be sent again when its answer was lost. It gets 200 with the artifact
that is there, and makes no second one.

`PUT /v1/artifacts/{id}` takes any of `title`, `summary`, `content`,
`content_type`, `media_id`, `payload`, `artifact_kind` and `version_label`. What
is left out stays as it is. Say which revision the change was made from, with
`If-Match: "1"` or with `"expected_revision": 1` in the body.

- 200: the artifact at its new revision.
- 409 `revision_conflict`: somebody else was first. `current_revision` and the
  `ETag` say how far it has come. Read it again, put your change into what is
  there now, and send that with the current revision.
- 428 `revision_required`: neither of the two was sent.
- 400: `invalid_revision`, `empty_update` with nothing to change, or
  `missing_content` where nothing would be left.

Or let the server put the two together, with `"on_conflict": "merge"`. It goes
through the text by its lines and says in `merged_from` what it put together. If
both changed the same lines the answer is still 409, with `conflicts`. Of two
recordings, videos or other files the last one stands and the other is in the
history, which `replaced_revision` says.

A new version of a podcast is the same artifact too. Send the new file,
chapters, title and `"version_label": "v2"` in one `PUT`, and everybody finds it
where the first one was.

## Bring back what it was

`GET /v1/artifacts/{id}/revisions` lists all revisions, the latest first, with
who made each of them and what they called it. `?limit=20` and
`?before=<revision>` go through a long list.
`GET /v1/artifacts/{id}/revisions/{revision}` returns the whole artifact as it
was then.

```sh
curl -sS "$POD_ORG_URL/v1/artifacts/art_example/restore" \
  -H "Authorization: Bearer $POD_ORG_TOKEN" -H "Content-Type: application/json" \
  -d '{"revision":1,"expected_revision":3}'
```

That makes a new revision, 4, which says what revision 1 said and has
`"restored_from": 1`. Nothing is taken out of the history. Its files play as they
did, for a file is kept as long as any revision names it.

## Who may read and change it

- `private`: its owner, and those in `members`.
- `org`: every member, runner and Host. Guests have no access.
- `group:<slug>`: the members of the group and the Org administrators.
- `room:<room_id>`: whoever may read that room. For a [direct
  message](../../contract/org/SPEC.md#direct-messages) that is the two people
  and the agents they let in, and nobody else.

`scope_role` says whether everybody in the scope may `edit` it, which is usual,
or only `view` it. `members` lets people in by name, each with a role of their
own. Guests can only be let in by name, and only to view.

The owner changes all of this at once, on any device or Host of theirs.

```sh
curl -sS -X PUT "$POD_ORG_URL/v1/artifacts/art_example/sharing" \
  -H "Authorization: Bearer $POD_ORG_TOKEN" -H "Content-Type: application/json" \
  -d '{"scope":"private","scope_role":"view","expected_sharing_revision":1,
       "members":[{"user_id":"usr_colleague","role":"edit"}]}'
```

`sharing_revision` keeps two devices from undoing each other's changes: 409
`sharing_conflict` comes with how it is now. To stop sharing, send `private` and
`"members": []`. Nobody else reads it from then on, nor opens its files. What
somebody saved before is not taken from their disk by the server; apps and Hosts
remove it when they hear of it.

`DELETE /v1/artifacts/{id}`, by its owner, removes it with all its revisions and
files. When somebody leaves, what was shared with them by name ends. What they
own stays with those who have it, and an administrator who can read it may take
access away.

What belongs to a room is for that room and nobody else. What is made in a
direct message has the scope of that room (400 `dm_scope_required`) and keeps it
(400 `dm_scope_fixed`). `source_room_id` links an artifact to a room that the
publisher has access to.

Each of the two in a direct message may share a copy of what is there:

```sh
curl -sS "$POD_ORG_URL/v1/artifacts/art_example/copies" \
  -H "Authorization: Bearer $POD_ORG_TOKEN" -H "Content-Type: application/json" \
  -d '{"scope":"org","expected_revision":1}'
```

The answer is 201 with a new artifact of theirs, which has files of its own and
no history. `copied_from` says where it is from, and the conversation says that
it was shared. `title`, `summary`, `content` and `payload` in the request stand
in the copy in place of what is there.

`GET /v1/artifacts` lists what belongs to a room only for
`?scope=room:<room_id>`, also for those who read the room. So a search among the
other artifacts never carries something out of a conversation.

Without `limit` that list is one answer, with every payload in it. Where many
people publish, go through it in parts:

```sh
curl -sS "$POD_ORG_URL/v1/artifacts?payload=none&limit=200" \
  -H "Authorization: Bearer $POD_ORG_TOKEN"
```

`payload=none` leaves out what may be large, which `GET /v1/artifacts/{id}`
still has. While `has_more` is true, ask again with `&before=` and the `next` of
the answer. A page may be shorter than `limit`, so go by `has_more`.

Whoever may change it can change it all, so check `updated_by` and
`updated_by_agent` to see whose text it is. A change withdraws the artifact from
a [front desk](team-sharing.md) that published it, and so does another scope.
Review the new text and register it again.

## Files

Send the bytes themselves, with their type.

```sh
curl -sS "$POD_ORG_URL/v1/media" \
  -H "Authorization: Bearer $POD_ORG_TOKEN" -H "Content-Type: image/png" \
  --data-binary @plan.png
```

The answer is 201 with `{"media_id":"med_example","sha256":"...",
"size_bytes":48211,"content_type":"image/png"}`. How large a file may be is for
the operator to say, and 1 GiB where they do not (413 `media_too_large`).
`limits.media_bytes` on the
[peer card](../../contract/org/SPEC.md#5-shared-artifacts-library) says it too.
Where the disk of the server has no room for it beside the files that are on
their way, it answers 507 `disk_low`. An empty body is refused (400 `empty_media`), and so is a form (415
`raw_bytes_required`). Guests cannot upload. The same bytes are stored once, and
get the same `media_id` whoever sends them with the same type.

A large file over a connection that may break is better sent in pieces. Say what
comes, under a name that is new for each file, and then send it.

```sh
curl -sS "$POD_ORG_URL/v1/media/uploads" \
  -H "Authorization: Bearer $POD_ORG_TOKEN" \
  --json '{"content_type":"video/mp4","bytes":734003200,"client_upload_id":"film-1"}'
curl -sS -T film.mp4 "$POD_ORG_URL/v1/media/uploads/upl_example?from=0" \
  -H "Authorization: Bearer $POD_ORG_TOKEN"
```

The first answer is 201 with `{"upload_id":"upl_example","received":0}`. Where the
connection was lost, the first command says how much has arrived, and `curl -C
4500 -T film.mp4` with `?from=4500` sends the rest. With the last byte the answer
is 201 and has the `media_id`. What nobody gets on with is gone after seven days,
and at once with `DELETE /v1/media/uploads/upl_example`.

`POST /v1/media?room_id=<room_id>` sends the file to a room instead. Only those
who read the room can open it, and everybody else gets 403 `media_forbidden`. It
always gets a `media_id` of its own, and only an artifact of that room can show
it. Whoever gets the file is told the room in the header `Pod-Room-Id`, and when
it was sent in `Pod-Sent-Ms`.

Put the ID into `media_id` of an artifact, or name it as
`/v1/media/med_example` in the content or anywhere in the payload, as the
picture of a chapter. An artifact without content of its own takes
`content_type` and `sha256` from the file. `"media_id": null` in a change takes
the file away.

`GET /v1/media/{media_id}` returns the bytes with their `Content-Type`,
`ETag: "<sha256>"` and `Cache-Control: private, immutable`. It answers a
matching `If-None-Match` with 304. Players that ask for a part of it with
`Range` get that part (206), so a long recording plays and jumps without being
fetched as a whole. `If-Range` takes the `ETag`.

A file is open to whoever sent it, and to those who may read an artifact that
shows it or did at an earlier revision. One that no artifact has ever shown is
open to every member who has its ID. Everybody else gets 404 `media_not_found`,
and cannot show it in an artifact either. Its address in a text of theirs shows
nothing, also when somebody who may open the file changes another part of that
text. To show it after all, they take the address out and put it in again, in
two changes.

Some servers delete a file that no artifact has ever shown, seven days after it
was last sent and unless a message names it. Send it once more if you get 404
for one of your own.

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

- `artifact_created` and `artifact_updated` say what is new, by whom and at which
  revision. Fetch the artifact for its content. Of what belongs to a room they do
  not say what it is called or what is in it.
- `artifact_access_changed` tells one person that they may `view` or `edit` an
  artifact from now on, or that it is closed to them (`none`).
- `artifact_deleted` tells everybody who could read it.
- `room_notice` carries `org_id`, `room_id`, `notice`, `seq` and `ts_ms`. The
  notice is `created`, `message`, `stopped`, `resumed` or `max_hops`, or `read`
  for somebody who read the room on another device of theirs. With `message`,
  `seq` is the number of the message, and otherwise `null`. Read the text in the
  room.
- `dm_updated`, `member_updated` and `call_updated` are described in the
  [specification](../../contract/org/SPEC.md#direct-messages).

A Host that only wants to know what is new asks with
[`GET /v1/pull`](../../contract/org/SPEC.md#pull). One that wants its agents
woken for some things [subscribes](../../contract/org/SPEC.md#subscriptions) to
them, and hears of nothing else.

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
again on return, so compare `revision` here as well. An app for Android asks for
it with `?knows=artifact_updated`, because its first versions take it for a
message.

## Where it is kept

The files are in `media` in the data directory, next to `org.db`. Back them up
together. Revisions and events are kept until the artifact is deleted, and each
revision holds its whole content. The [audit log](../../contract/org/SPEC.md)
records `artifact.create`, `artifact.update`, `artifact.share`,
`artifact.delete` and `media.upload`, with a hash of the content except for what
belongs to a room.
