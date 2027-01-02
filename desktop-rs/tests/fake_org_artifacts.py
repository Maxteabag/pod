"""What the fake organization keeps for its members: artifacts, their versions,
who may read them, and their files. Part of tests/fake_org.py.

The routes that came with `artifact_refs` answer only while the card says it."""
from difflib import SequenceMatcher
from hashlib import sha256
import json
import re

RANGE = re.compile(r"bytes=(\d*)-(\d*)$")
MEDIA = re.compile(r"^/v1/media/([\w-]+)$")
# What a version holds. Everything else belongs to the artifact.
CONTENT = ("title", "summary", "content", "content_type", "media_id", "artifact_kind", "version_label", "payload")
UNIT = ("media_id", "content_type", "payload")
KEPT_BACK = {"private": "view", "org": "edit"}


def named_media(value):
    """Every file a payload names, in whichever field."""
    if isinstance(value, dict):
        value = list(value.values())
    if isinstance(value, list):
        return [found for part in value for found in named_media(part)]
    found = MEDIA.match(value) if isinstance(value, str) else None
    return [found.group(1)] if found else []


def merged_lines(base, theirs, mine):
    """Both changes to a text, or None where they touch the same lines."""
    base, theirs, mine = (text.splitlines(keepends=True) for text in (base, theirs, mine))

    def changes(new):
        steps = SequenceMatcher(None, base, new, autojunk=False).get_opcodes()
        return [(i1, i2, new[j1:j2]) for tag, i1, i2, j1, j2 in steps if tag != "equal"]
    ours, out, at, before = changes(mine), [], 0, None
    for edit in sorted(changes(theirs) + ours, key=lambda edit: edit[:2]):
        if edit == before:
            continue
        start, end, lines = edit
        if start < at or (before and start == at == before[1]):
            return None
        out += base[at:start] + lines
        at, before = end, edit
    return "".join(out + base[at:])


class Artifacts:
    """Mixed into Org, which has the members, the rooms and the events."""

    def refuse(self, status, code, message="", **more):
        raise self.Refused(status, code, message, **more)

    @property
    def by_reference(self):
        return "artifact_refs" in self.capabilities

    # ---- who may do what

    def role_of(self, row, user):
        if row["owner_user_id"] == self.uid(user):
            return "owner"
        for member in row["members"]:
            if member["user_id"] == self.uid(user):
                return member["role"]
        scope, person = row["scope"], self.members[user]
        if scope.startswith("room:"):
            return "edit" if user in self.rooms[scope.removeprefix("room:")]["people"] else None
        inside = (scope == "org" and person["role"] != "external_guest"
                  or scope.startswith("group:") and scope.removeprefix("group:") in person["groups"])
        return row["scope_role"] if inside else None

    def readable(self, artifact_id, user, change=False):
        if artifact_id not in self.artifacts:
            self.refuse(404, "artifact_not_found", "artifact not found")
        row = self.artifacts[artifact_id]
        role = self.role_of(row, user)
        if role is None or (change and role == "view"):
            self.refuse(403, "forbidden", "caller does not have access to this artifact")
        return row

    def readers(self, row):
        return [user for user in self.members if self.role_of(row, user)]

    def media_readable(self, media_id, user):
        media = self.media.get(media_id)
        if media is None:
            return False
        if media["by"] == user or (media["room"] and user in self.rooms[media["room"]]["people"]):
            return True
        shown = (row for row in self.artifacts.values() if self.role_of(row, user))
        return any(media_id == version["media_id"] or media_id in named_media(version["payload"])
                   for row in shown for version in row["versions"])

    # ---- what is told

    def shown(self, row, version=None, user=None):
        version = version or row["versions"][-1]
        media = self.media.get(version["media_id"] or "", {})
        own = {key: value for key, value in row.items() if key not in ("versions", "scope_role", "sharing_revision", "copied_from")}
        answer = dict(own, **{key: version[key] for key in (*CONTENT, "revision", "sha256", "updated_at", "updated_by",
                                                            "updated_by_agent", "restored_from")})
        sharing = self.sharing_of(row, user or self.who(row["owner_user_id"]))
        answer.update(size_bytes=len(media["data"]) if media else None, payload=version["payload"] or None,
                      version_label=version["version_label"] or None, members=sharing["members"],
                      sharing={name: sharing[name] for name in ("mode", "shared_count", "scope_role", "sharing_revision", "can_manage", "my_role")},
                      updated_by_name=self.members[self.who(version["updated_by"])]["display_name"])
        if "artifact_copies" in self.capabilities:
            answer.update(copied_from=self.origin_of(row, user or self.who(row["owner_user_id"])))
        if not self.by_reference:
            for name in ("payload", "version_label", "members", "sharing", "updated_by_name", "updated_by_agent", "restored_from", "size_bytes"):
                del answer[name]
        return answer

    def origin_of(self, row, user):
        """Where a copy came from. Only the two of the chat are told which one it is."""
        origin = row["copied_from"]
        if origin is None or self.uid(user) in origin["user_ids"]:
            return origin
        return dict(origin, room_id=None, artifact_id=None, revision=None)

    def sharing_of(self, row, user):
        """Whoever decides who can read it is told of everybody named, and anybody else of themselves."""
        role, scope = self.role_of(row, user), row["scope"]
        fixed = scope.startswith("room:") or row["artifact_kind"] == "call_transcript"
        members = row["members"] if role == "owner" else [m for m in row["members"] if m["user_id"] == self.uid(user)]
        mode = "private" if scope == "private" and not row["members"] else "members" if scope == "private" else scope.partition(":")[0]
        return dict(artifact_id=row["artifact_id"], owner_user_id=row["owner_user_id"], scope=scope,
                    scope_role=row["scope_role"], members=members, sharing_revision=row["sharing_revision"],
                    can_manage=role == "owner" and not fixed, my_role=role, mode=mode,
                    shared_count=len(members) if role == "owner" and not fixed else None)

    def told_of(self, row, created=False):
        version, room = row["versions"][-1], row["scope"].startswith("room:")
        hidden = (lambda value: None) if room else (lambda value: value)
        self.tell("artifact_created" if created else "artifact_updated", dict(
            artifact_id=row["artifact_id"], revision=version["revision"], updated_at=version["updated_at"],
            updated_by=version["updated_by"], updated_by_agent=version["updated_by_agent"], restored_from=version["restored_from"],
            source_room_id=row["source_room_id"],
            **{name: hidden(version[name]) for name in ("title", "artifact_kind", "version_label", "content_type", "sha256", "media_id")}),
            self.readers(row))

    # ---- what changes

    def add_version(self, row, by, agent=None, restored_from=None, **content):
        before = row["versions"][-1] if row["versions"] else dict.fromkeys(CONTENT)
        version = {key: content.get(key, before[key]) for key in CONTENT}
        media = self.media.get(version["media_id"] or "")
        digest = sha256(media["data"] if media else (version["content"] or "").encode()).hexdigest()
        now = self.now()
        version.update(revision=before.get("revision", 0) + 1, sha256=digest, updated_at=now, updated_by=self.uid(by),
                       updated_by_agent=agent, restored_from=restored_from)
        row["versions"].append(version)
        return version

    def publish(self, by, body, agent=None, copied_from=None):
        media = self.media.get(body.get("media_id") or "", {})
        payload = body.get("payload") or {}
        if len(json.dumps(payload)) > 1 << 20:
            self.refuse(413, "payload_too_large", "a payload has at most 1 MiB")
        for media_id in [*named_media(payload), *([body["media_id"]] if body.get("media_id") else [])]:
            if not self.media_readable(media_id, by):
                self.refuse(400, "media_not_readable", "the sender cannot read that file")
        artifact_id, scope = self.next_id("art"), body.get("scope", "org")
        if body.get("artifact_kind") == "call_transcript" and not body.get("transcript"):
            self.refuse(400, "invalid_artifact_kind", "transcripts are made by the server")
        row = dict(artifact_id=artifact_id, id=artifact_id, org_id=self.org_id, scope=scope,
                   scope_role=body.get("scope_role") or KEPT_BACK.get(scope, "edit"),
                   members=self.checked_members(body.get("members") or []), source_room_id=body.get("source_room_id"),
                   source_agent=body.get("source_agent"), owner_user_id=self.uid(by), created_by=self.uid(by),
                   artifact_kind=body.get("artifact_kind"), sharing_revision=1, copied_from=copied_from, versions=[])
        version = self.add_version(
            row, by, agent, title=body["title"], summary=body.get("summary", ""), content=body.get("content", ""),
            content_type=body.get("content_type") or media.get("kind", "text/plain"), media_id=body.get("media_id"),
            artifact_kind=body.get("artifact_kind"), version_label=body.get("version_label", ""), payload=payload)
        row["created_at"] = version["updated_at"]
        self.artifacts[artifact_id] = row
        self.told_of(row, created=True)
        return row

    def copy(self, there, by, ask, agent=None):
        """A copy for others of what lies in a chat of two people. It has files of its own and no history."""
        room_id = there["scope"].removeprefix("room:") if there["scope"].startswith("room:") else None
        room, now, scope = self.rooms.get(room_id), there["versions"][-1], ask["scope"]
        if room is None or room["name"]:
            self.refuse(400, "not_from_a_chat", "only what is in a direct message is copied; share this one itself")
        if ask.get("expected_revision") not in (None, now["revision"]):
            self.refuse(409, "revision_conflict", f"the artifact is at revision {now['revision']} now", current_revision=now["revision"])
        if scope.startswith("room:"):
            self.refuse(400, "invalid_scope", "a copy is for people, a group or the organization")
        if scope.startswith("group:") and scope.removeprefix("group:") not in self.members[by]["groups"]:
            self.refuse(403, "forbidden", "the caller is not in that group")
        files = {}

        def own(value):
            if isinstance(value, dict):
                return {key: own(part) for key, part in value.items()}
            if isinstance(value, list):
                return [own(part) for part in value]
            found = MEDIA.match(value) if isinstance(value, str) else None
            return f"/v1/media/{file(found.group(1))}" if found else value

        def file(media_id):
            if media_id and media_id not in files:
                files[media_id] = self.next_id("med")
                self.media[files[media_id]] = dict(self.media[media_id], by=by, room=None)
            return files.get(media_id)

        kept = ("summary", "content", "payload")
        given = {key: ask.get(key, now[key]) for key in ("title", *kept)}
        peer = next(user for user in room["people"] if user != by)
        origin = dict(kind="dm", user_ids=[self.uid(by), self.uid(peer)], by_user_id=self.uid(by), by_agent=agent, ts_ms=self.now(),
                      changed=any((given[key] or None) != (now[key] or None) for key in kept), room_id=room_id,
                      artifact_id=there["artifact_id"], revision=now["revision"])
        kind = now["artifact_kind"]
        made = self.publish(by, dict(
            given, payload=own(given["payload"]), media_id=file(now["media_id"]), content_type=now["content_type"],
            artifact_kind=None if kind == "call_transcript" else kind, version_label=now["version_label"], source_agent=agent,
            scope=scope, scope_role=ask.get("scope_role"), members=ask.get("members")), agent, origin)
        room["notices"].append(dict(type="shared", user_id=self.uid(by), by_agent=agent, title=given["title"], scope=scope,
                                    shared_count=len(made["members"]), ts_ms=origin["ts_ms"]))
        self.tell("dm_updated", dict(room_id=room_id, change="shared"), room["people"])
        return made

    def change(self, row, by, body, agent=None):
        """A new version, with what somebody else changed meanwhile where that goes together."""
        versions = {version["revision"]: version for version in row["versions"]}
        now, base = row["versions"][-1], versions.get(body.get("expected_revision"))
        new = {key: body[key] for key in CONTENT if key in body}
        more = {}
        if base is not now:
            conflict = dict(current_revision=now["revision"])
            if base is None or body.get("on_conflict") != "merge" or not self.by_reference:
                self.refuse(409, "revision_conflict", "it was changed meanwhile", **conflict)
            new, more = self.merge(base, now, new, conflict)
        self.add_version(row, by, agent, **new)
        self.told_of(row)
        return more

    def merge(self, base, now, new, conflict):
        out, clashes = dict(new), []
        file = bool(now["media_id"] or new.get("media_id"))
        text = (new.get("content_type") or now["content_type"]).startswith("text/")
        for key in new:
            if new[key] == base[key]:
                out[key] = now[key]
            elif now[key] in (base[key], new[key]) or (file and key in UNIT):
                pass
            elif key == "content" and text:
                out[key] = merged_lines(base[key], now[key], new[key])
                clashes += ["content"] if out[key] is None else []
            elif key == "payload":
                out[key] = {name: new[key].get(name) if new[key].get(name) != base[key].get(name) else now[key].get(name)
                            for name in {*new[key], *now[key]}}
            else:
                clashes.append(key)
        if clashes:
            self.refuse(409, "revision_conflict", "both changed the same", conflicts=clashes, **conflict)
        if file and any(new.get(key, base[key]) != base[key] and now[key] != base[key] for key in UNIT):
            return out, dict(replaced_revision=now["revision"])
        return out, dict(merged_from=[base["revision"], now["revision"]])

    def bring_back(self, row, by, body, agent=None):
        old = next((version for version in row["versions"] if version["revision"] == body["revision"]), None)
        now = row["versions"][-1]
        if old is None:
            self.refuse(404, "revision_not_found", "no such revision")
        if body.get("expected_revision") != now["revision"]:
            self.refuse(409, "revision_conflict", "it was changed meanwhile", current_revision=now["revision"])
        if any(old[key] != now[key] for key in CONTENT):
            self.add_version(row, by, agent, restored_from=old["revision"], **{key: old[key] for key in CONTENT})
            self.told_of(row)

    # ---- who may read it

    def checked_members(self, asked):
        members = []
        for ask in asked:
            user = ask["user_id"].removeprefix("usr_")
            if user not in self.members or self.members[user]["status"] != "active":
                self.refuse(400, "unknown_member", "nobody here has that ID")
            if self.members[user]["role"] == "external_guest" and ask["role"] != "view":
                self.refuse(400, "guest_view_only", "a guest can only read")
            members.append(dict(user_id=self.uid(user), display_name=self.members[user]["display_name"], role=ask["role"]))
        return members

    def share(self, row, ask):
        """Replaces all of it, and tells those whose access is another now."""
        before = {user: self.role_of(row, user) for user in self.members}
        row.update(scope=ask["scope"], scope_role=ask.get("scope_role", "view"), members=self.checked_members(ask.get("members", [])),
                   sharing_revision=row["sharing_revision"] + 1)
        for user, role in before.items():
            self.access_told(row, user, role)

    def sent_to(self, row, by, room):
        """A person who sends somebody what they own opens it to them."""
        if row["owner_user_id"] != self.uid(by) or row["scope"].startswith("room:") or room["name"]:
            return
        for user in room["people"]:
            if self.role_of(row, user) is None:
                row["members"] = [*row["members"], dict(user_id=self.uid(user), display_name=self.members[user]["display_name"], role="view")]
                row["sharing_revision"] += 1
                self.access_told(row, user, None)

    def access_told(self, row, user, before):
        now = self.role_of(row, user) if row["artifact_id"] in self.artifacts else None
        if now != before:
            self.tell("artifact_access_changed", dict(
                artifact_id=row["artifact_id"], access={"owner": "edit", None: "none"}.get(now, now),
                sharing_revision=row["sharing_revision"], ts_ms=self.now()), (user,))

    def delete(self, row):
        readers = self.readers(row)
        del self.artifacts[row["artifact_id"]]
        kept = {found for other in self.artifacts.values() for version in other["versions"]
                for found in [version["media_id"], *named_media(version["payload"])]}
        for version in row["versions"]:
            for media_id in {version["media_id"], *named_media(version["payload"])} - kept:
                self.media.pop(media_id, None)
        self.tell("artifact_deleted", dict(artifact_id=row["artifact_id"], room_id=None, deleted_by=row["owner_user_id"],
                                           ts_ms=self.now()), readers)

    # ---- the routes

    def artifact_route(self, method, rest, query, headers, body):
        me = self.me
        if not rest:
            if method == "POST":
                scope = body.get("scope", "org")
                if scope.startswith("room:"):
                    self.room_for(scope.removeprefix("room:"), me)
                self.leaves("decide" if scope == "private" and not body.get("members") else "share", self.asked_by(headers))
                return self.once(me, body, lambda: self.publish(me, body, self.agent_of(body)))
            scope, words, kind = query.get("scope"), query.get("q", "").casefold(), query.get("kind")
            rows = [row for row in self.artifacts.values() if self.role_of(row, me)
                    and (row["scope"] == scope if scope else not row["scope"].startswith("room:"))
                    and words in row["versions"][-1]["title"].casefold() and kind in (None, row["artifact_kind"])]
            return 200, self.in_parts([self.shown(row, user=me) for row in rows], query), {}
        row = self.readable(rest[0], me, change=method == "PUT" and len(rest) == 1 or rest[1:] == ["restore"])
        tag = lambda: {"ETag": f'"{row["versions"][-1]["revision"]}"'}
        if len(rest) == 1:
            if method == "GET":
                return 200, self.shown(row, user=me), tag()
            if method == "PUT":
                expected = body.get("expected_revision") or int(headers.get("If-Match", "0").strip('"'))
                if not expected:
                    self.refuse(428, "revision_required", "say which revision this changes")
                more = self.change(row, me, dict(body, expected_revision=expected), self.agent_of(body))
                return 200, dict(self.shown(row, user=me), **more), tag()
        if rest[1:] == ["revisions"] and method == "GET":
            return 200, self.history(row, query), {}
        if len(rest) == 3 and rest[1] == "revisions" and method == "GET":
            version = next((version for version in row["versions"] if str(version["revision"]) == rest[2]), None)
            if version is None:
                self.refuse(404, "revision_not_found", "no such revision")
            return 200, self.shown(row, version, me), {}
        if self.by_reference:
            if len(rest) == 1 and method == "DELETE":
                if self.role_of(row, me) != "owner":
                    self.refuse(403, "not_artifact_owner", "only its owner does that")
                self.delete(row)
                return 200, dict(ok=True, artifact_id=rest[0]), {}
            if rest[1:] == ["restore"] and method == "POST":
                self.bring_back(row, me, body, self.agent_of(body))
                return 200, self.shown(row, user=me), tag()
            if rest[1:] == ["copies"] and method == "POST" and "artifact_copies" in self.capabilities:
                by = self.asked_by(headers)
                return self.once(me, body, lambda: self.copy(row, me, body, by and by[0]))
            if rest[1:] == ["sharing"]:
                if method == "PUT":
                    self.change_sharing(row, body, self.asked_by(headers))
                return 200, self.sharing_of(row, me), {}
        self.refuse(404, "not_found", "no such route")

    def once(self, me, body, make):
        """Whoever did not hear the answer sends the same again, and nothing is made twice."""
        name = "client_artifact_id" in self.capabilities and body.get("client_artifact_id")
        before = self.named.get((me, name))
        row = make() if before is None else self.artifacts.get(before)
        if row is None:
            self.refuse(404, "artifact_not_found", "it was deleted since")
        if name:
            self.named[me, name] = row["artifact_id"]
        return 201 if before is None else 200, self.shown(row, user=me), {"ETag": f'"{row["versions"][-1]["revision"]}"'}

    def in_parts(self, rows, query):
        """A list says what there is, and not what is in it. The newest comes first, and whoever asks for a part of it
        hears where the next one begins. {"page"} in the control `limits` makes the parts small."""
        rows = [{key: value for key, value in row.items() if key != "content"} for row in reversed(rows)]
        if query.get("payload") == "none":
            rows = [dict({key: value for key, value in row.items() if key != "payload"}, payload_left_out=True) for row in rows]
        if "limit" not in query and "before" not in query:
            return dict(artifacts=rows)
        begin = 0
        if "before" in query:
            begin = next((at + 1 for at, row in enumerate(rows) if f"after_{row['artifact_id']}" == query["before"]), None)
            if begin is None:
                self.refuse(400, "invalid_paging", "before is not from this list")
        page = rows[begin:begin + min(int(query.get("limit", "200")), 200, self.limits.get("page", 200))]
        more = begin + len(page) < len(rows)
        return dict(artifacts=page, has_more=more, next=f"after_{page[-1]['artifact_id']}" if more else None)

    def agent_of(self, body):
        """The agent that did it. Only its own computer may say so."""
        agent = body.get("updated_by_agent")
        if agent and not self.names_agents:
            self.refuse(400, "agent_name_not_allowed", "a person writes as themselves")
        return agent

    def only_takes_away(self, row, ask):
        """Nobody gets to do more, now or by coming into a group later."""
        ranks = (None, "view", "edit", "owner")
        role = ask.get("scope_role", "view")
        after = dict(row, scope=ask["scope"], scope_role=role, members=self.checked_members(ask.get("members", [])))
        narrower = ask["scope"] == "private" or row["scope"] in (ask["scope"], "org") and ranks.index(role) <= ranks.index(row["scope_role"])
        return narrower and all(ranks.index(self.role_of(after, user)) <= ranks.index(self.role_of(row, user)) for user in self.members)

    def change_sharing(self, row, body, agent):
        if row["scope"].startswith("room:"):
            self.refuse(400, "dm_scope_fixed", "it belongs to a direct message")
        if row["artifact_kind"] == "call_transcript":
            self.refuse(403, "transcript_fixed", "a transcript is for the two who spoke")
        if self.role_of(row, self.me) != "owner":
            self.refuse(403, "not_artifact_owner", "only its owner does that")
        if body.get("expected_sharing_revision") != row["sharing_revision"]:
            self.refuse(409, "sharing_conflict", "it was changed meanwhile", **self.sharing_of(row, self.me))
        self.leaves("decide" if self.only_takes_away(row, body) else "share", agent)
        self.share(row, body)

    def history(self, row, query):
        versions = [version for version in reversed(row["versions"])
                    if not query.get("before") or version["revision"] < int(query["before"])]
        page = versions[:min(int(query.get("limit", "50")), 100)]
        named = ("revision", "sha256", "updated_at", "updated_by", "summary")
        if self.by_reference:
            named += ("version_label", "title", "media_id", "updated_by_agent", "restored_from")
        rows = [{name: version[name] for name in named} for version in page]
        for line in rows if self.by_reference else ():
            line["updated_by_name"] = self.members[line["updated_by"].removeprefix("usr_")]["display_name"]
        return dict(artifact_id=row["artifact_id"], revisions=rows, has_more=len(versions) > len(page))

    def media_route(self, method, rest, query, headers, body):
        if method == "POST":
            room_id = query.get("room_id")
            if room_id:
                self.room_for(room_id, self.me)
            media_id = self.keep_media(self.me, headers.get("Content-Type", ""), body, room_id)
            return 201, dict(media_id=media_id, sha256=sha256(body).hexdigest(), size_bytes=len(body),
                             content_type=headers.get("Content-Type", ""), room_id=room_id), {}
        found = self.media.get(rest[0])
        if found is None:
            self.refuse(404, "media_not_found", "no such file")
        if not self.media_readable(rest[0], self.me):
            self.refuse(403, "forbidden", "caller does not have access to this file")
        data, tag = found["data"], f'"{sha256(found["data"]).hexdigest()}"'
        answer = {"Content-Type": found["kind"], "ETag": tag, "Cache-Control": "private, immutable"}
        if found.get("untagged"):
            del answer["ETag"]
        if not self.by_reference:
            return 200, data, answer
        answer["Accept-Ranges"] = "bytes"
        asked = RANGE.match(headers.get("Range", ""))
        if not asked or headers.get("If-Range", tag) != tag:
            return 200, data, answer
        first, last = asked.groups()
        start = int(first) if first else max(0, len(data) - int(last or 0))
        end = min(int(last), len(data) - 1) if first and last else len(data) - 1
        if start > end:
            return 416, b"", {"Content-Range": f"bytes */{len(data)}"}
        return 206, data[start:end + 1], dict(answer, **{"Content-Range": f"bytes {start}-{end}/{len(data)}"})

    def next_id(self, kind):
        """No ID is given twice, also not that of something deleted."""
        self.given[kind] = self.given.get(kind, 0) + 1
        return f"{kind}_{self.given[kind]}"

    def keep_media(self, by, kind, data, room=None):
        media_id = self.next_id("med")
        self.media[media_id] = dict(room=room, kind=kind, data=data, by=by)
        return media_id

    # ---- what the others do

    def artifact_control(self, what, ask):
        """None when it is about something else."""
        by, agent = ask.get("by", self.me), ask.get("agent")
        if what == "artifact":
            return self.shown(self.publish(by, ask, agent), user=by)
        if what == "media":
            # The bytes of `file`, or `size` bytes that differ along the way.
            data = open(ask["file"], "rb").read() if "file" in ask else bytes(n * 31 % 251 for n in range(ask["size"]))
            media_id = self.keep_media(by, ask.get("content_type", "application/octet-stream"), data)
            self.media[media_id]["untagged"] = ask.get("untagged", False)
            return dict(media_id=media_id, sha256=sha256(data).hexdigest(), size_bytes=len(data))
        if what not in ("rename_artifact", "change_artifact", "restore_artifact", "share_artifact", "drop_artifact", "delete_artifact",
                        "copy_artifact"):
            return None
        # By its ID, or the newest one with this title.
        row = self.artifacts[ask["id"]] if "id" in ask else next(
            row for row in reversed(self.artifacts.values()) if row["versions"][-1]["title"] == ask["titled"])
        if what == "drop_artifact":
            # Without a word: the next read finds nothing.
            del self.artifacts[row["artifact_id"]]
        elif what == "delete_artifact":
            self.delete(row)
        elif what == "share_artifact":
            self.share(row, ask)
        elif what == "copy_artifact":
            return self.shown(self.copy(row, by, ask, agent), user=by)
        elif what == "restore_artifact":
            self.bring_back(row, by, dict(ask, expected_revision=row["versions"][-1]["revision"]), agent)
        else:
            self.change(row, by, dict(ask, expected_revision=row["versions"][-1]["revision"]), agent)
        return dict(ok=True, revision=row["versions"][-1]["revision"])
