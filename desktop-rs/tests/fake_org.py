#!/usr/bin/env python3
"""One organization's server, for tests of teammates and their chats.

alice is who the app signs in as. bob and carol are teammates, dave is a
guest, and --members adds more. The answers have the form of the wire examples
in core/tests/fixtures/org. What the others do, and what goes wrong, is asked
for under /__control. Every request is a line in the log, with what it carried.

    python3 tests/fake_org.py --port-file FILE --log FILE [--org org-beta]
"""
import argparse
from base64 import b64decode
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import socket
import struct
from threading import Condition, Lock, Thread
import time
from urllib.parse import parse_qs, unquote, urlsplit
import zlib

from fake_org_artifacts import Artifacts
from fake_org_calls import Calls
from fake_org_own import Own  # noqa: E402

DAY = 86_400_000
START = 1_767_225_600_000
CAPABILITIES = ["rooms", "sse", "open_room_protocol_v1", "mcp_gateway", "artifacts", "artifact_revisions", "media",
                "org_events", "signed_bundles", "member_profiles", "direct_messages", "room_scope", "org_push", "artifact_refs",
                "calls", "call_transcripts", "artifact_copies", "client_artifact_id", "stolen_devices", "agent_working", "acts_by_agent"]
# What came with them, and what an older server lacks.
RECENT = ("member_profiles", "direct_messages", "room_scope", "org_push", "artifact_refs", "calls", "call_transcripts",
          "artifact_copies", "client_artifact_id", "stolen_devices", "agent_working", "acts_by_agent")


def png(size, color):
    """A square picture of one colour, so that its bytes are known."""
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))
    rows = b"".join(b"\0" + bytes(color) * size for _ in range(size))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


class Refused(Exception):
    def __init__(self, status, code, message="", **more):
        super().__init__(code)
        self.status, self.body = status, {"error": code, "message": message or code, **more}


class Org(Artifacts, Calls, Own):
    Refused = Refused

    def __init__(self, name="org-alpha", log=None, members=0, capabilities=None, me="alice", today=False):
        self.name, self.org_id, self.me = name, name.replace("-", "_"), me
        self.word = name.removeprefix("org-")
        self.capabilities = list(CAPABILITIES if capabilities is None else capabilities)
        self.limits = {}
        self.changed, self.writing = Condition(), Lock()
        self.log_path = log
        self.clock, self.today = START, today
        self.members, self.pictures = {}, {}
        for user, role in (("alice", "member"), ("bob", "member"), ("carol", "org_owner"), ("dave", "external_guest")):
            self.join(user, role)
        for number in range(members):
            self.join(f"member-{number:03}", "member")
        self.devices = {
            "dev_desktop": dict(name="alice desktop", kind="app", approved=True, private_from_ms=0, user=me),
            "dev_phone": dict(name="alice phone", kind="app", approved=True, private_from_ms=0, user=me)}
        self.turn = 1
        self.rooms, self.seats, self.media, self.artifacts, self.named = {}, {}, {}, {}, {}
        self.given = {}
        self.events, self.streams, self.ended = [], 0, 0
        self.passing = []
        self.faults, self.held, self.late, self.away, self.dismissed = [], set(), set(), False, False
        self.hosts = {"hst_alice": dict(owner=me, managed=False, let_in_by=("dev_phone", "alice phone"))}
        # Who may come in with which code. Each counts once.
        self.invites = {f"invite-{self.word}": me}
        # A computer asks, and no person: it may say which agent did it.
        self.names_agents = False
        self.last_seq = 0
        self.begin_calls()
        self.begin_own()

    # ---- the server's own state. Callers hold `changed`.

    def join(self, user, role):
        self.members[user] = dict(
            display_name=user, bio="", role=role, status="active", groups=[] if role == "external_guest" else ["engineering"],
            picture=None, revision=1)

    def now(self):
        self.clock = max(self.clock + 1, int(time.time() * 1000)) if self.today else self.clock + 1000
        return self.clock

    def uid(self, user):
        return f"usr_{user}"

    def who(self, uid):
        user = uid.removeprefix("usr_")
        if user not in self.members or uid != self.uid(user):
            raise Refused(404, "member_not_found", "member not found")
        return user

    def picture_link(self, user):
        version = self.members[user]["picture"]
        return version and f"/v1/members/{self.uid(user)}/avatar?v={version}"

    def member(self, user):
        row = self.members[user]
        return dict(user_id=self.uid(user), kind="human", display_name=row["display_name"], bio=row["bio"],
                    role=row["role"], status=row["status"], groups=row["groups"],
                    avatar_media_id=f"med_{user}" if row["picture"] else None,
                    avatar_url=self.picture_link(user), profile_revision=row["revision"])

    def profile(self, user):
        return dict(self.member(user), id=self.uid(user), email=f"{user}@example.test", admin_groups=[],
                    group_admin_group_ids=[])

    def tell(self, kind, data, to=None):
        """`to` None: everybody but guests hears it."""
        self.events.append((len(self.events) + 1, kind, dict(org_id=self.org_id, **data), to))
        self.changed.notify_all()

    def pass_on(self, kind, data, to):
        """Only who listens now hears it. It has no number, and nobody is told later."""
        self.passing.append((kind, dict(org_id=self.org_id, **data), to))
        self.changed.notify_all()

    def room_of(self, one, other, make=False):
        pair = tuple(sorted((one, other)))
        for room_id, room in self.rooms.items():
            if room["people"] == pair and not room["name"]:
                return room_id
        if not make:
            return None
        return self.make_room(f"room_{pair[0]}_{pair[1]}", pair)

    def make_room(self, room_id, people, name=""):
        """`name`: a room of the organization. A chat of two people has none."""
        self.rooms[room_id] = dict(
            name=name, people=people, messages=[], reads={}, stopped=False, clients={}, notices=[],
            created=self.now(), settings={user: dict(muted_until=None, notify="all", calls="ring", transcribe="default")
                                          for user in people})
        self.tell("room_notice", dict(room_id=room_id, notice="created", seq=0, ts_ms=self.clock), people)
        return room_id

    def room_for(self, room_id, user):
        if room_id not in self.rooms:
            raise Refused(404, "room_not_found", "room not found")
        room = self.rooms[room_id]
        if user not in room["people"] or room.get("closed"):
            raise Refused(403, "room_forbidden", "caller does not have access to this room")
        return room

    def seat_rows(self, room_id):
        return [dict(row) for row in self.seats.values() if row["room_id"] == room_id]

    def chat(self, room_id, user):
        room = self.rooms[room_id]
        peer = next(other for other in room["people"] if other != user)
        last = room["messages"][-1] if room["messages"] else None
        read = room["reads"].get(user, 0)
        agents = [row for row in self.seat_rows(room_id) if row["state"] in ("active", "requested")]
        return dict(
            room_id=room_id, kind="dm", org_id=self.org_id,
            peer=dict(user_id=self.uid(peer), kind="human", display_name=self.members[peer]["display_name"],
                      avatar_url=self.picture_link(peer), status=self.members[peer]["status"]),
            last_message=last and dict(seq=last["seq"], from_user_id=last["from_user_id"], from_agent=last["from_agent"],
                                       written_by_agent=last["written_by_agent"],
                                       preview=last["body"][:120], ts_ms=last["ts_ms"]),
            last_read_seq=read, unread=self.unread(room, user), writable=self.members[peer]["status"] == "active",
            stopped=room["stopped"], max_hops=2, settings=room["settings"][user], agents=agents,
            active_call=self.active_call(room_id, user), last_call=self.last_call(room_id, user), notices=[row for row in room["notices"] if row["type"] != "new_device" or row["user_id"] != self.uid(user)] + self.read_notices(room),
            **self.agents_of(room),
            last_activity_ms=max(last["ts_ms"] if last else room["created"], self.last_call_at(room_id, user)))

    def unread(self, room, user):
        read = room["reads"].get(user, 0)
        own = self.uid(user)
        return sum(row["seq"] > read and (row["from_user_id"] != own or bool(row["from_agent"] or row["written_by_agent"]))
                   for row in room["messages"])

    def post(self, room_id, user, body, agent=None, artifacts=(), client_id=None, reply_to=None, mentions=(), at=None, written_by=None):
        room = self.rooms[room_id]
        if client_id and (user, client_id) in room["clients"]:
            return 200, room["clients"][user, client_id]
        ts_ms = self.now() if at is None else at
        # The numbers count through all rooms, so one chat's have holes.
        self.last_seq += 3
        row = dict(id=f"msg_{self.word}_{self.last_seq}", seq=self.last_seq, room_id=room_id,
                   from_user_id=self.uid(user), from_display_name=self.members[user]["display_name"], from_agent=agent,
                   written_by_agent=written_by,
                   trust_tier="internal", body=body, mentions=list(mentions), reply_to=reply_to, hop_count=1 if agent else 0,
                   artifacts=list(artifacts), ts_ms=ts_ms, org_signature="c2lnbmVkIGJ5IHRoZSBvcmdhbml6YXRpb24=")
        room["messages"].append(row)
        if client_id:
            room["clients"][user, client_id] = row
        for artifact in artifacts if agent is None else ():
            if artifact in self.artifacts:
                self.sent_to(self.artifacts[artifact], user, room)
        self.tell("room_notice", dict(room_id=room_id, notice="message", seq=row["seq"], ts_ms=ts_ms), room["people"])
        return 201, row

    @property
    def access(self):
        return f"access-{self.word}-{self.turn}"

    @property
    def refresh(self):
        return f"refresh-{self.word}-{self.turn}"

    # ---- requests of the app

    def redeem(self, body):
        """Somebody comes in with a code. With the number of the text about calls they agree to it."""
        user = self.invites.pop(body.get("code"), None)
        if user is None:
            raise Refused(401, "invalid_invite", "this invitation is not valid")
        if body.get("transcription_text_version") == self.text_version:
            self.standing[user] = dict(answer="always", text=self.text_version, at=self.now())
        device = self.devices.setdefault("dev_desktop", dict(name="alice desktop", kind="app", approved=True, private_from_ms=0, user=user))
        device["kind"] = body.get("device_kind", "app")
        return dict(user=dict(id=self.uid(user), email=f"{user}@example.test", display_name=self.members[user]["display_name"],
                              role=self.members[user]["role"], active=True, groups=self.members[user]["groups"], admin_groups=[]),
                    device_id="dev_desktop", device_kind=device["kind"], private_from_ms=device["private_from_ms"],
                    access_token=self.access, refresh_token=self.refresh)

    def respond(self, method, path, query, headers, body):
        """(status, answer or bytes, more headers), for one that is signed in as `me`."""
        parts = [unquote(part) for part in path.strip("/").split("/")]
        if (method, path) == ("GET", "/healthz"):
            health = dict(ok=True, org_id=self.org_id, org_name=self.name, public_key="", version="1")
            # Whoever joins is told beforehand what becomes of their calls.
            text = {} if self.no_text else dict(transcription=dict(text_version=self.text_version, locality=self.locality))
            return 200, dict(health, **text), {}
        if (method, path) == ("GET", "/v1/peers/self/card"):
            card = dict(org_id=self.org_id, org_name=self.name, peer_id="self", public_key="cHVibGlj",
                        protocol_version="1", capabilities=self.capabilities)
            return 200, dict(card, limits=self.limits) if self.limits else card, {}
        if self.dismissed:
            raise Refused(401, "user_inactive", "user is inactive")
        if (method, path) == ("POST", "/v1/auth/refresh"):
            if body.get("refresh_token") != self.refresh:
                raise Refused(401, "invalid_refresh_token")
            self.turn += 1
            self.changed.notify_all()
            device = self.devices["dev_desktop"]
            device["kind"] = body.get("device_kind", device["kind"])
            return 200, dict(access_token=self.access, refresh_token=self.refresh, device_kind=device["kind"],
                             private_from_ms=device["private_from_ms"]), {}
        if (method, path) == ("POST", "/v1/auth/join"):
            return 200, self.redeem(body), {}
        if headers.get("Authorization") != f"Bearer {self.access}" or "dev_desktop" not in self.devices:
            raise Refused(401, "unauthorized", "sign in again")
        me, device = self.me, self.devices["dev_desktop"]
        agent = self.asked_by(headers)
        if (method, parts[:2], parts[3:]) == ("POST", ["v1", "rooms"], ["messages"]) and body.get("written_by_agent"):
            # Where nobody says whose words led to it, they count as somebody else's.
            self.leaves("write", agent or (body["written_by_agent"], "person"))
            if self.room_for(parts[2], me)["stopped"]:
                raise Refused(409, "room_stopped", "room is halted; resume before posting messages")
        elif act := self.act_of(method, parts, body):
            self.leaves(act[0], agent, act[1])
        if path == "/v1/me":
            if method == "PATCH":
                self.change_profile(me, headers, body)
            return 200, dict(self.profile(me), **self.own_settings()), {"ETag": f'"{self.members[me]["revision"]}"'}
        if (method, path) == ("POST", "/v1/me/host"):
            self.private(device)
            raise Refused(404, "managed_host_not_assigned", "no managed host is assigned for this user")
        if parts[:2] == ["v1", "me"] and parts[2] in ("settings", "hosts"):
            answer = self.own_route(method, parts[2:], body)
            return (204, b"", {}) if answer is None else (200, answer, {})
        if path == "/v1/me/avatar":
            self.set_picture(me, body if method == "PUT" else None, headers.get("Content-Type", ""))
            return 200, self.profile(me), {"ETag": f'"{self.members[me]["revision"]}"'}
        if path == "/v1/me/transcription-consent":
            self.private(device)
            return 200, self.consent_route(method, body), {}
        if parts[:3] == ["v1", "me", "devices"]:
            return 200, self.device_route(method, parts[3:]), {}
        if (method, parts[:2]) == ("DELETE", ["v1", "devices"]) and len(parts) == 3:
            device = self.devices.pop(parts[2], None)
            if device is None:
                raise Refused(404, "device_not_found", "device not found")
            gone = self.leave_with(parts[2], device, query.get("stolen") == "true")
            self.own_changed("devices")
            return 200, dict(ok=True, revoked_host_ids=gone), {}
        if parts[:2] == ["v1", "members"]:
            return self.member_route(parts[2:], query)
        if parts[:2] == ["v1", "dms"]:
            self.private(device)
            return self.dm_route(method, parts[2:], query, body)
        if parts[:2] == ["v1", "rooms"]:
            if len(parts) == 2:
                # The page about the organization lists every kind of room.
                rooms = [dict(room_id=room_id, name=room["name"], kind="group" if room["name"] else "dm", group_slug=None,
                              max_hops=2, stopped=room["stopped"], created_at=room["created"])
                         for room_id, room in self.rooms.items() if me in room["people"]]
                return 200, dict(rooms=rooms), {}
            self.private(device)
            return self.room_route(method, parts[2], parts[3:], query, body)
        if parts[:2] == ["v1", "calls"]:
            self.private(device)
            return self.call_route(method, parts[2:], body)
        if parts[:2] == ["v1", "media"]:
            return self.media_route(method, parts[2:], query, headers, body)
        if parts[:2] == ["v1", "artifacts"]:
            return self.artifact_route(method, parts[2:], query, headers, body)
        if path == "/v1/users":
            return 200, dict(users=[self.profile(user) for user in self.members]), {}
        if (method, path) == ("POST", "/v1/runners"):
            return 200, dict(runner_id="run_build", enrollment_token="example"), {}
        if path in ("/v1/agents", "/v1/approvals", "/v1/skills", "/v1/mcp/servers", "/v1/runners"):
            return 200, {parts[1] if parts[1] != "mcp" else "servers": []}, {}
        raise Refused(404, "not_found", "no such route")

    def private(self, device):
        if device["kind"] != "app":
            raise Refused(403, "app_update_required", "update the app to read direct messages")
        if device["private_from_ms"] is None:
            raise Refused(403, "device_not_approved", "allow this device on one that you already use")

    def change_profile(self, user, headers, body):
        row = self.members[user]
        if not {"display_name", "bio"} & body.keys():
            raise Refused(400, "empty_patch", "nothing to change")
        if headers.get("If-Match") is None:
            raise Refused(428, "revision_required", "say which revision this changes")
        if headers["If-Match"].strip('"') != str(row["revision"]):
            raise Refused(412, "stale_revision", f"the profile is at revision {row['revision']} now",
                          profile_revision=row["revision"])
        name = body.get("display_name", row["display_name"]).strip()
        if not 1 <= len(name) <= 80:
            raise Refused(400, "invalid_display_name", "a name has 1 to 80 characters")
        self.rename(user, name, body.get("bio", row["bio"]))

    def rename(self, user, name, bio):
        row = self.members[user]
        row.update(display_name=name, bio=bio, revision=row["revision"] + 1)
        self.tell("member_updated", dict(user_id=self.uid(user), profile_revision=row["revision"], change="profile"))

    def set_picture(self, user, data, kind):
        row = self.members[user]
        if data is not None:
            if not data.startswith((b"\x89PNG", b"\xff\xd8", b"RIFF")):
                raise Refused(415, "unsupported_image", "send a JPEG, PNG or WebP picture")
            if len(data) > 5 << 20:
                raise Refused(413, "image_too_large", "a picture has at most 5 MiB and 40 megapixels")
        row["picture"] = None if data is None else sha256(data).hexdigest()[:8]
        row["revision"] += 1
        self.pictures[user] = data
        self.tell("member_updated", dict(user_id=self.uid(user), profile_revision=row["revision"], change="profile"))

    def device_route(self, method, rest):
        def shown(device_id):
            row = self.devices[device_id]
            return dict(device_id=device_id, name=row["name"], kind=row["kind"], current=device_id == "dev_desktop",
                        approved=row["private_from_ms"] is not None, private_from_ms=row["private_from_ms"],
                        created_at=START)
        if method == "GET" and not rest:
            return dict(devices=[shown(name) for name in self.devices])
        if method == "POST" and rest == ["start-fresh"]:
            others = [row for name, row in self.devices.items() if name != "dev_desktop"]
            if any(row["private_from_ms"] is not None and row["kind"] == "app" for row in others):
                raise Refused(409, "approved_device_exists", "allow this device on one that you already use")
            self.devices["dev_desktop"]["private_from_ms"] = self.now()
            self.own_changed("devices")
            return dict(device=shown("dev_desktop"))
        if method == "POST" and len(rest) == 2 and rest[1] == "approve":
            if rest[0] not in self.devices:
                raise Refused(404, "device_not_found", "device not found")
            self.devices[rest[0]]["private_from_ms"] = 0
            self.own_changed("devices")
            return dict(device=shown(rest[0]))
        raise Refused(404, "not_found", "no such route")

    def member_route(self, rest, query):
        if not rest:
            words = query.get("q", "").casefold()
            limit = int(query.get("limit", "50"))
            rows = sorted((user for user, row in self.members.items() if row["status"] == "active"
                           and row["role"] != "external_guest" and words in row["display_name"].casefold()),
                          key=lambda user: (self.members[user]["display_name"], user))
            after = query.get("after", "").removeprefix("after_")
            rows = [user for user in rows if not after or user > after]
            page = rows[:limit]
            more = f"after_{page[-1]}" if len(rows) > limit else None
            return 200, dict(members=[self.member(user) for user in page], next_after=more), {}
        user = self.who(rest[0])
        if len(rest) == 1:
            return 200, self.member(user), {}
        if not self.pictures.get(user):
            raise Refused(404, "avatar_not_found", "no picture")
        return 200, self.pictures[user], {"Content-Type": "image/png", "ETag": f'"{self.members[user]["picture"]}"',
                                          "Cache-Control": "private, max-age=86400"}

    def dm_route(self, method, rest, query, body):
        me = self.me
        mine = [room_id for room_id, room in self.rooms.items()
                if me in room["people"] and not room["name"] and not room.get("closed")]
        if rest == ["search"]:
            words = query.get("q", "").casefold()
            if not words.strip():
                raise Refused(400, "empty_query", "say what to look for")
            if query.get("room_id"):
                self.room_for(query["room_id"], me)
                mine = [query["room_id"]]
            found = sorted((row for room_id in mine for row in self.rooms[room_id]["messages"]
                            if words in row["body"].casefold()), key=lambda row: -row["ts_ms"])
            before = int(query.get("before", "").removeprefix("before_") or 0)
            found = [row for row in found if not before or row["ts_ms"] < before]
            limit = int(query.get("limit", "50"))
            page = found[:limit]
            more = f"before_{page[-1]['ts_ms']}" if len(found) > limit else None
            return 200, dict(messages=page, next_before=more), {}
        if method == "GET":
            rows = [self.chat(room_id, me) for room_id in mine]
            return 200, dict(dms=sorted(rows, key=lambda row: -row["last_activity_ms"])), {}
        peer = self.who(body["user_id"])
        if peer == me:
            raise Refused(400, "invalid_peer", "that is you")
        if "external_guest" in (self.members[peer]["role"], self.members[me]["role"]):
            raise Refused(403, "guest_forbidden", "external guests have no direct messages")
        known = self.room_of(me, peer)
        room_id = known or self.room_of(me, peer, make=True)
        return 200 if known else 201, self.chat(room_id, me), {}

    def room_route(self, method, room_id, rest, query, body):
        me = self.me
        room = self.room_for(room_id, me)
        if (method, rest) == ("GET", ["history"]):
            limit = min(int(query.get("limit", "50")), 500)
            rows = room["messages"]
            if query.get("tail") == "1":
                page, more = rows[-limit:], len(rows) > limit
            elif "before_seq" in query:
                older = [row for row in rows if row["seq"] < int(query["before_seq"])]
                page, more = older[-limit:], len(older) > limit
            else:
                newer = [row for row in rows if row["seq"] > int(query.get("after_seq", "0"))]
                page, more = newer[:limit], len(newer) > limit
            return 200, dict(room_id=room_id, messages=page, has_more=more), {}
        if (method, rest) == ("POST", ["messages"]):
            if not body.get("body"):
                raise Refused(400, "empty_body", "message body must not be empty")
            if body.get("from_agent"):
                raise Refused(400, "agent_not_allowed", "a person writes as themselves")
            peer = next(other for other in room["people"] if other != me)
            if not room["name"] and self.members[peer]["status"] != "active":
                raise Refused(409, "peer_inactive", "the other person has left the organization")
            for artifact in body.get("artifacts", []):
                if artifact not in self.artifacts or self.role_of(self.artifacts[artifact], me) is None:
                    raise Refused(400, "artifact_not_readable", "you may not read this")
            status, row = self.post(room_id, me, body["body"], None, body.get("artifacts", []),
                                    body.get("client_message_id"), body.get("reply_to"), body.get("mentions", []),
                                    written_by=body.get("written_by_agent"))
            return status, row, {}
        if (method, rest) == ("PUT", ["read"]):
            before = room["reads"].get(me, 0)
            last = room["messages"][-1]["seq"] if room["messages"] else 0
            room["reads"][me] = max(before, min(int(body["seq"]), last))
            if room["reads"][me] != before:
                self.tell("dm_updated", dict(room_id=room_id, change="read"), (me,))
            return 200, dict(room_id=room_id, last_read_seq=room["reads"][me], unread=self.unread(room, me)), {}
        if (method, rest) == ("PATCH", ["settings"]):
            allowed = dict(muted_until=(int, type(None)), notify=("all", "none"), calls=("ring", "silent"),
                           transcribe=("default", "ask", "always", "never"))
            for key, value in body.items():
                rule = allowed.get(key)
                if rule is None or not (isinstance(value, rule) if isinstance(rule[0], type) else value in rule):
                    raise Refused(400, "invalid_settings", f"{key} is not that")
            if not body:
                raise Refused(400, "empty_patch", "nothing to change")
            room["settings"][me] = dict(room["settings"][me], **body)
            self.tell("dm_updated", dict(room_id=room_id, change="settings"), (me,))
            return 200, dict(room_id=room_id, settings=room["settings"][me]), {}
        if method == "POST" and rest in (["stop"], ["resume"]):
            room["stopped"] = rest == ["stop"]
            self.tell("room_notice", dict(room_id=room_id, notice="stopped" if room["stopped"] else "resumed", seq=0,
                                          ts_ms=self.now()), room["people"])
            return 200, dict(ok=True), {}
        if rest[:1] == ["agents"]:
            return self.seat_route(method, room_id, room, rest[1:], body)
        if rest == ["calls"]:
            return self.room_calls(method, room_id, query, body)
        raise Refused(404, "not_found", "no such route")

    def seat_route(self, method, room_id, room, rest, body):
        me = self.me
        if method == "GET" and not rest:
            return 200, dict(agents=self.seat_rows(room_id)), {}
        if method == "POST" and not rest:
            host = self.hosts.get(body["host_id"])
            if host is None or host["owner"] != me:
                raise Refused(404, "host_not_found", "you have no such Host")
            row = self.seat(room_id, me, body["agent_name"], body.get("history", "all"), "active", body["host_id"])
            return 201, row, {}
        row = self.seats.get(rest[0]) if rest else None
        if row is None or row["room_id"] != room_id:
            raise Refused(404, "seat_not_found", "no such agent here")
        if method == "POST" and rest[1:] == ["answer"]:
            row["state"] = "active" if body["answer"] == "yes" else "declined"
            row["history"] = body.get("history", row["history"])
            if row["state"] == "active":
                row["joined_at"] = self.now()
        elif method == "DELETE":
            sat = row["state"] == "active"
            row.update(state="removed", removed_at=self.now(), removed_by=self.uid(me))
            if sat:
                room["notices"].append(dict(type="agent_left", user_id=row["owner_user_id"], ts_ms=row["removed_at"], seat_id=row["seat_id"],
                                            agent_name=row["agent_name"], history=row["history"], joined_at_ms=row["joined_at"]))
        self.tell("dm_updated", dict(room_id=room_id, change="agents"), room["people"])
        return 200, row, {}

    def seat(self, room_id, owner, agent, history, state, host_id=None):
        seat_id = f"seat_{len(self.seats) + 1}"
        host_id = host_id or f"hst_{owner}"
        self.seats[seat_id] = row = dict(
            seat_id=seat_id, room_id=room_id, owner_user_id=self.uid(owner),
            owner_display_name=self.members[owner]["display_name"], host_id=host_id,
            host_managed=self.hosts.get(host_id, {}).get("managed", False), agent_name=agent, history=history,
            from_seq=0 if history == "all" else self.last_seq, state=state, created_at=self.now(),
            joined_at=None, removed_at=None, removed_by=None)
        if state == "active":
            row["joined_at"] = row["created_at"]
        self.tell("dm_updated", dict(room_id=room_id, change="agents"), self.rooms[room_id]["people"])
        return row

    # ---- what the others do, and what goes wrong

    def control(self, what, ask):
        for control in (self.artifact_control, self.call_control, self.own_control):
            done = control(what, ask)
            if done is not None:
                return done
        if what == "request":
            return self.by_computer(ask)
        if what == "room":
            people = tuple(ask.get("people", ("alice", "bob", "carol")))
            return dict(room_id=self.make_room(f"room_{ask['name']}", people, ask["name"]))
        if what == "say":
            user, to = ask.get("from", "bob"), ask.get("to", self.me)
            if "owner" in ask:
                user = ask["owner"]
            room_id = ask.get("room") or (
                self.room_of(user, to, make=True) if "owner" not in ask else self.room_of(self.me, ask["with"]))
            bodies = ask.get("bodies") or [ask.get("body", "hello")]
            # "ts_ms" is the time of the first, and "step_ms" what lies between two.
            times = [ask["ts_ms"] + ask.get("step_ms", 0) * n if "ts_ms" in ask else None for n in range(len(bodies))]
            rows = [self.post(room_id, user, body, ask.get("agent"), ask.get("artifacts", ()), at=at, written_by=ask.get("written_by"))[1]
                    for body, at in zip(bodies, times)]
            return dict(room_id=room_id, messages=rows)
        if what == "read":
            room = self.rooms[self.room_of(self.me, ask["with"])]
            room["reads"][self.me] = room["messages"][-1]["seq"]
            self.tell("dm_updated", dict(room_id=self.room_of(self.me, ask["with"]), change="read"), (self.me,))
        elif what == "profile":
            row = self.members[ask["user"]]
            self.rename(ask["user"], ask.get("display_name", row["display_name"]), ask.get("bio", row["bio"]))
        elif what == "picture":
            self.set_picture(ask["user"], png(8, ask["color"]) if ask.get("color") else None, "image/png")
        elif what == "leave":
            self.members[ask["user"]]["status"] = "inactive"
            self.tell("member_updated", dict(user_id=self.uid(ask["user"]), change="left",
                                             profile_revision=self.members[ask["user"]]["revision"]))
        elif what == "close":
            room_id = self.room_of(self.me, ask["with"])
            self.rooms[room_id]["closed"] = True
            self.tell("dm_updated", dict(room_id=room_id, change="closed"), (self.me,))
        elif what == "seat":
            room_id = self.room_of(self.me, ask["with"])
            return self.seat(room_id, ask["owner"], ask["agent"], ask.get("history", "all"), ask.get("state", "active"))
        elif what == "working":
            # What the computer of an agent in the chat says while it writes: {"with", "agent", "working", "lasts": in ms}
            room_id = self.room_of(self.me, ask["with"])
            seat = next(row for row in self.seat_rows(room_id) if row["agent_name"] == ask["agent"] and row["state"] == "active")
            now = self.now()
            self.pass_on("agent_working", dict(room_id=room_id, seat_id=seat["seat_id"], working=ask.get("working", True),
                                               until_ms=now + ask.get("lasts", 30_000) if ask.get("working", True) else None, ts_ms=now),
                         self.rooms[room_id]["people"])
        elif what == "new_device":
            room_id = self.room_of(self.me, ask["with"])
            self.rooms[room_id]["notices"].append(dict(type="new_device", user_id=self.uid(ask["with"]), ts_ms=self.now()))
            self.tell("dm_updated", dict(room_id=room_id, change="device"), (self.me,))
        elif what == "device":
            self.devices.setdefault(ask["id"], dict(user=self.me, name=ask.get("name", ""), kind="app", approved=False,
                                                    private_from_ms=None)).update(ask.get("set", {}))
            self.own_changed("devices")
        elif what == "forget_device":
            self.devices.pop(ask["id"])
            self.own_changed("devices")
        elif what == "capabilities":
            self.capabilities = [name for name in ask.get("capabilities", self.capabilities) if name not in ask.get("without", ())] + ask.get("with", [])
        elif what == "invite":
            self.invites[ask["code"]] = self.me
        elif what == "limits":
            self.limits = ask
        elif what == "fail":
            # {"method", "path" ending, "status", "error", "times", "after": the server does it, and says so}
            self.faults.append(dict(ask, times=ask.get("times", 1)))
        elif what == "mend":
            self.faults.clear()
        elif what == "hold":
            # Its answer waits. With "late" the request itself does, and nobody here has it yet.
            # {"path": ending} or {"path": "GET /v1/me"}
            (self.late if ask.get("late") else self.held).add(ask["path"])
        elif what == "release":
            self.late.clear()
            if not ask.get("late"):
                self.held.clear()
            self.changed.notify_all()
        elif what == "offline":
            self.away = True
            self.changed.notify_all()
        elif what == "online":
            self.away = False
        elif what == "expire":
            self.turn += 1
            if ask.get("refresh", True):
                self.refresh_kept = self.refresh
            self.changed.notify_all()
        elif what == "dismiss":
            # The organization takes the member out: nothing they hold counts.
            self.dismissed = True
            self.changed.notify_all()
        elif what == "cut":
            # Open streams end, and the next one may come at once.
            self.ended += 1
            self.changed.notify_all()
        elif what == "state":
            return dict(rooms={room_id: dict(messages=room["messages"], reads=room["reads"], stopped=room["stopped"],
                                             settings=room["settings"].get(self.me))
                               for room_id, room in self.rooms.items()},
                        members=self.members, streams=self.streams, media=sorted(self.media),
                        artifacts=[self.shown(row) for row in self.artifacts.values()], seats=list(self.seats.values()),
                        devices=self.devices, calls=[self.described(call, self.me) for call in self.calls.values()], standing=self.standing)
        else:
            raise Refused(404, "unknown_control", what)
        return dict(ok=True)

    def by_computer(self, ask):
        """What one of the member's own computers asks for. It may say which
        agent did it. Status 0: nobody answers."""
        if self.away:
            return dict(status=0, body={})
        headers = {"Authorization": f"Bearer {self.access}", "Content-Type": ask.get("content_type") or "application/json"}
        body = b64decode(ask["data"]) if "data" in ask else ask.get("body") or {}
        self.names_agents = True
        try:
            status, answer, _ = self.respond(ask["method"], ask["path"], ask.get("query", {}), headers, body)
        except Refused as refused:
            status, answer = refused.status, refused.body
        finally:
            self.names_agents = False
        return dict(status=status, body=answer)

    def fault(self, method, path):
        for row in self.faults:
            if row["times"] and row.get("method", method) == method and path.endswith(row["path"]):
                row["times"] -= 1
                return row
        return None

    def record(self, line):
        if self.log_path:
            with self.writing, open(self.log_path, "a", encoding="utf-8") as log:
                log.write(json.dumps(line) + "\n")


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    @property
    def org(self):
        return self.server.org

    def reply(self, status, body, headers=None):
        raw = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        for name, value in {"Content-Type": "application/json", **(headers or {})}.items():
            self.send_header(name, value)
        if status != 204:
            self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def hang_up(self):
        self.close_connection = True
        try:
            self.connection.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass

    def handle_request(self):
        org, address = self.org, urlsplit(self.path)
        path, query = address.path, {name: values[-1] for name, values in parse_qs(address.query).items()}
        raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        plain = "json" in self.headers.get("Content-Type", "") or not raw
        body = (json.loads(raw) if raw else {}) if plain else raw
        if path.startswith("/__control/"):
            with org.changed:
                try:
                    return self.reply(200, org.control(path.removeprefix("/__control/"), body))
                except Refused as refused:
                    return self.reply(refused.status, refused.body)
        org.record(dict(method=self.command, path=path, query=query, bytes=len(raw), body=body if plain else None,
                        if_match=self.headers.get("If-Match"), range=self.headers.get("Range"),
                        if_range=self.headers.get("If-Range"), type=self.headers.get("Content-Type"),
                        by_agent=self.headers.get("Pod-By-Agent"), turn=self.headers.get("Pod-Turn"),
                        token=self.headers.get("Authorization", "").removeprefix("Bearer "), away=org.away))
        if org.away:
            return self.hang_up()
        if (self.command, path) == ("GET", "/v1/events"):
            return self.stream()
        parts = path.strip("/").split("/")
        if self.command == "GET" and parts[:2] == ["v1", "rooms"] and parts[3:] == ["events"]:
            return self.stream(parts[2])
        with org.changed:
            asked = f"{self.command} {path}"
            org.changed.wait_for(lambda: not any(asked.endswith(late) for late in org.late) or org.away)
            if org.away:
                return self.hang_up()
            fault = org.fault(self.command, path)
            if fault and not fault.get("after"):
                if not fault.get("status"):
                    return self.hang_up()
                return self.reply(fault["status"], dict(error=fault.get("error", ""), message=fault.get("message", "")))
            try:
                status, answer, headers = org.respond(self.command, path, query, self.headers, body)
            except Refused as refused:
                status, answer, headers = refused.status, refused.body, {}
            if fault:
                # It happened, and the app never hears so.
                return self.hang_up()
            org.changed.wait_for(lambda: not any(asked.endswith(held) for held in org.held) or org.away)
            if org.away:
                return self.hang_up()
        self.reply(status, answer, headers)

    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = handle_request

    def stream(self, room_id=None):
        """What happens in the organization, or what is said in one of its rooms."""
        org = self.org
        with org.changed:
            if org.dismissed or self.headers.get("Authorization") != f"Bearer {org.access}":
                return self.reply(401, dict(error="user_inactive" if org.dismissed else "unauthorized"))
            if "org_events" not in org.capabilities and room_id is None:
                return self.reply(404, dict(error="not_found"))
            try:
                room = room_id and org.room_for(room_id, org.me)
            except Refused as refused:
                return self.reply(refused.status, refused.body)
            org.streams += room is None
            turn, ended = org.turn, org.ended
            place = int(self.headers.get("Last-Event-ID") or (0 if room else len(org.events)))
            passed = len(org.passing)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True
        try:
            self.wfile.write(f"id: {place}\n: connected\n\n".encode())
            self.wfile.flush()
            def coming():
                if room is None:
                    return org.events[place:]
                return [(row["seq"], "message", row, None) for row in room["messages"] if row["seq"] > place]
            while True:
                with org.changed:
                    over = lambda: org.away or org.dismissed or org.turn != turn or org.ended != ended
                    here = lambda: [] if room else org.passing[passed:]
                    org.changed.wait_for(lambda: over() or coming() or here(), timeout=10)
                    if over():
                        return self.hang_up()
                    news, now = coming(), here()
                    place = news[-1][0] if news else place
                    passed += len(now)
                for kind, data, to in now:
                    if org.me in to:
                        self.wfile.write(f"event: {kind}\ndata: {json.dumps(data)}\n\n".encode())
                for number, kind, data, to in news:
                    if to is None or org.me in to:
                        self.wfile.write(f"id: {number}\nevent: {kind}\ndata: {json.dumps(data)}\n\n".encode())
                self.wfile.write(b": still here\n\n")
                self.wfile.flush()
        except OSError:
            pass


class Server(ThreadingHTTPServer):
    daemon_threads = True
    request_queue_size = 64

    def __init__(self, org, port=0):
        super().__init__(("127.0.0.1", port), Handler)
        self.org = org
        self.url = f"http://127.0.0.1:{self.server_port}"
        Thread(target=org.keep_time, daemon=True).start()

    def handle_error(self, *_):
        pass  # A client that went away.


def main():
    ask = argparse.ArgumentParser()
    ask.add_argument("--port-file", required=True)
    ask.add_argument("--log")
    ask.add_argument("--port", type=int, default=0)
    ask.add_argument("--org", default="org-alpha")
    ask.add_argument("--members", type=int, default=0)
    ask.add_argument("--old", action="store_true", help="from before profiles and direct messages")
    ask.add_argument("--today", action="store_true", help="what happens now has this computer's time")
    args = ask.parse_args()
    known = [name for name in CAPABILITIES if name not in RECENT]
    server = Server(Org(args.org, args.log, args.members, known if args.old else None, today=args.today), args.port)
    with open(args.port_file, "w", encoding="utf-8") as file:
        file.write(str(server.server_port))
    server.serve_forever()


if __name__ == "__main__":
    main()
