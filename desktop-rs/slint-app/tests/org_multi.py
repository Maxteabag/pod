#!/usr/bin/env python3
"""Run the e2e desktop as a member of two isolated organizations at once.

From desktop-rs on the build machine, after an e2e build:
    python3 slint-app/tests/org_multi.py target/org-multi [size] [locale]

Both organizations use the same IDs for a room, an artifact and an approval,
and each takes only its own tokens: one of the other fails the run. The app
starts from the settings and the saved sign-in an older version left, with
one organization. src/org_view/check/multi.rs walks through the window and
asks for what happens on the servers by creating files in a scratch folder.
"""
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
from threading import Condition, Thread
import time
from urllib.parse import parse_qsl, urlsplit
import zlib

ALPHA, BETA = "org-alpha", "org-beta"


def png(width, height, color):
    """A picture of one colour, so its size and bytes are known."""
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))
    rows = b"".join(b"\0" + bytes(color) * width for _ in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


class Org:
    """One organization's server, its member and everything it was asked."""

    def __init__(self, scratch, org_id, word, member, role, path):
        self.scratch = scratch
        self.org_id, self.word, self.member, self.role, self.path = org_id, word, member, role, path
        self.name = f"Org {word.title()}"
        self.changed = Condition()
        self.turn = 1
        self.streams = 0
        self.stream_places = []
        self.in_room = []
        self.room_streams = []
        self.stopped = False
        self.used = set()
        self.calls = []
        self.errors = []
        self.events = []
        self.invites = {f"invite-{word}"}
        self.published = []
        self.resolved = []
        self.ended = []
        self.media = {"file-1": ("image/png", png(6, 4, (20, 120, 200) if word == "alpha" else (200, 90, 20))),
                      "file-2": ("image/png", png(9, 4, (30, 160, 90)) if word == "alpha" else png(10, 5, (170, 40, 140)))}
        self.artifacts = {}
        self.put("plan", f"{self.name} plan", f"The {word} plan, first draft", "text/markdown")
        self.put("photo", f"{self.name} photo", "", "image/png", media="file-1")
        self.put("guide", f"{self.name} guide", self.guide("How to find us"), "text/markdown")
        self.events.clear()

    # ---- the server's own state; callers of these hold `changed` or run first

    @property
    def access(self):
        return f"access-{self.member}-{self.turn}"

    @property
    def refresh(self):
        return f"refresh-{self.member}-{self.turn}"

    def put(self, key, title, content, kind, media=None):
        old = self.artifacts.get(key)
        self.artifacts[key] = row = dict(
            id=key, org_id=self.org_id, scope="org", title=title, content_type=kind, content=content,
            media_id=media, sha256=sha256(content.encode()).hexdigest(), revision=old["revision"] + 1 if old else 1,
            created_at=1_797_800_000_000, updated_at=1_797_800_000_000 + len(self.events) * 1000,
            source_room_id="room-shared", created_by=self.member, updated_by=self.member, summary="")
        self.event("artifact_updated" if old else "artifact_created", dict(
            artifact_id=key, **{name: row[name] for name in (
                "org_id", "revision", "updated_at", "updated_by", "title", "content_type", "sha256",
                "source_room_id", "media_id")}))

    def guide(self, words):
        return f"{words}, by {self.word}:\n![Floor plan](/v1/media/file-2)\n\nThe door is on the left."

    def event(self, kind, data):
        self.events.append((str(len(self.events) + 1), kind, data))

    def revise(self, key, title, content):
        with self.changed:
            self.put(key, title, content, self.artifacts[key]["content_type"], self.artifacts[key]["media_id"])
            self.changed.notify_all()

    def stop(self, stopped):
        """Somebody stops the agents in the room, or lets them go on."""
        with self.changed:
            self.stopped = stopped
            self.in_room.append(("1", "room-stopped" if stopped else "room-resumed", dict(
                room_id="room-shared", stopped=stopped, stopped_by="carol", ts_ms=1_797_800_000_000)))
            self.changed.notify_all()

    def expire(self):
        """The hour is over: the access token stops working and open streams end."""
        with self.changed:
            self.expired = self.access
            self.lapsed = True
            self.changed.notify_all()

    lapsed = False
    expired = ""

    def wait(self, condition, what, timeout=25):
        with self.changed:
            assert self.changed.wait_for(condition, timeout), f"{self.org_id}: {what}"

    # ---- requests

    def allowed(self, token):
        if token == f"Bearer {self.access}" and not self.lapsed:
            return True
        # An expired token is refused; a token of nobody here is a leak.
        if token not in (f"Bearer {self.access}", f"Bearer {self.expired}"):
            self.errors.append(("foreign token", token))
        return False

    def respond(self, method, path, query, token, body):
        if path in ("/healthz", "/v1/auth/join", "/v1/auth/refresh") and token is not None:
            self.errors.append(("token sent where none belongs", method, path, token))
        if (method, path) == ("GET", "/healthz"):
            return 200, dict(ok=True, org_id=self.org_id, org_name=self.name, public_key="", version="1")
        if (method, path) == ("POST", "/v1/auth/join"):
            if body["code"] not in self.invites:
                return 404, dict(error="invite_not_found")
            self.invites.remove(body["code"])
            return 200, self.session()
        if (method, path) == ("POST", "/v1/auth/refresh"):
            used = body["refresh_token"]
            if used != self.refresh or used in self.used:
                self.errors.append(("refresh token used again", used))
                return 401, dict(error="invalid_refresh_token")
            self.used.add(used)
            self.turn += 1
            self.lapsed = False
            self.changed.notify_all()
            return 200, dict(access_token=self.access, refresh_token=self.refresh)
        if not self.allowed(token):
            return 401, dict(error="unauthorized")
        answer = self.member_request(method, path, query, body)
        if answer is None:
            self.errors.append(("unexpected request", method, path))
            return 404, dict(error="not_found")
        return answer

    def session(self):
        return dict(user=self.profile(), device_id=f"device-{self.member}", access_token=self.access,
                    refresh_token=self.refresh)

    def profile(self):
        return dict(id=self.member, display_name=self.member.title(), email=f"{self.member}@example.test",
                    role=self.role, active=True, groups=[], admin_groups=[])

    def member_request(self, method, path, query, body):
        if (method, path) == ("GET", "/v1/me"):
            return 200, self.profile()
        if (method, path) == ("GET", "/v1/peers/self/card"):
            # From before profiles and direct messages: people.py has those.
            return 200, dict(org_id=self.org_id, protocol_version="1", capabilities=["org_rooms", "org_events"])
        if (method, path) == ("DELETE", f"/v1/devices/device-{self.member}"):
            self.ended.append(path.removeprefix("/v1/devices/"))
            self.changed.notify_all()
            return 200, dict(ok=True)
        if (method, path) == ("GET", "/v1/rooms"):
            return 200, dict(rooms=[dict(room_id="room-shared", name=f"{self.name} room", kind="group",
                                         group_slug=None, max_hops=2, stopped=self.stopped, created_at=1)])
        if (method, path) == ("GET", "/v1/rooms/room-shared/history"):
            after = int(query["after_seq"])
            return 200, dict(messages=[dict(id="message-1", seq=1, room_id="room-shared", from_user_id=self.member,
                                            from_display_name=self.member.title(), trust_tier="org",
                                            body=f"Only for {self.word}", mentions=[], hop_count=0, artifacts=[],
                                            ts_ms=1_797_800_000_000)][after:])
        if (method, path) == ("GET", "/v1/artifacts"):
            return 200, dict(artifacts=[{k: v for k, v in row.items() if k != "content"}
                                        for row in self.artifacts.values()])
        if method == "GET" and path.startswith("/v1/artifacts/"):
            row = self.artifacts.get(path.removeprefix("/v1/artifacts/"))
            return (200, row) if row else (404, dict(error="artifact_not_found"))
        if (method, path) == ("POST", "/v1/artifacts"):
            self.published.append(body)
            self.put("shared-note", body["title"], body["content"], body["content_type"])
            self.changed.notify_all()
            return 201, self.artifacts["shared-note"]
        # Only an administrator's pages ask for these.
        if self.role == "org_owner" and method == "GET":
            if path == "/v1/approvals":
                return 200, dict(approvals=[dict(
                    approval_id="approval-1", server_id="files", tool_name=f"write_{self.word}",
                    arguments=dict(path=f"{self.word}.txt"), requested_by_user_id=self.member,
                    status="pending", created_at=1_797_800_000_000)])
            if path in ("/v1/mcp/servers", "/v1/org/compliance/posture"):
                return 200, dict(servers=[])
            if path == "/v1/groups":
                return 200, dict(org_id=self.org_id, revision=1, groups=[])
            if path == "/v1/users":
                return 200, dict(users=[self.profile()])
        if self.role == "org_owner" and (method, path) == ("POST", "/v1/approvals/approval-1/resolve"):
            self.resolved.append(body)
            (self.scratch / "resolved").touch()
            return 200, dict(ok=True)
        return None


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        org = self.server.org
        url = urlsplit(self.path)
        token = self.headers.get("Authorization")
        raw = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if not url.path.startswith(org.path + "/"):
            org.errors.append(("outside the organization's address", self.path))
            return self.answer(404, {})
        path = url.path[len(org.path):]
        with org.changed:
            org.calls.append((self.command, path, token))
        if path == "/v1/events" or path == "/v1/rooms/room-shared/events":
            return self.stream(org, path == "/v1/events", token, dict(parse_qsl(url.query)).get("knows", ""))
        if path.startswith("/v1/media/"):
            with org.changed:
                kind, data = org.media.get(path.removeprefix("/v1/media/"), (None, None))
                kind = kind if org.allowed(token) else None
            if kind is None:
                return self.answer(404, dict(error="media_not_found"))
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("ETag", f'"{sha256(data).hexdigest()}"')
            self.send_header("Cache-Control", "private, immutable")
            self.end_headers()
            return self.wfile.write(data)
        try:
            with org.changed:
                code, result = org.respond(self.command, path, dict(parse_qsl(url.query)), token,
                                           json.loads(raw) if raw else None)
        except Exception as error:  # noqa: BLE001 a broken fixture must fail the run
            org.errors.append((self.command, path, repr(error)))
            code, result = 500, {}
        self.answer(code, result)

    do_POST = do_PUT = do_DELETE = do_PATCH = do_GET

    def answer(self, code, result):
        data = json.dumps(result).encode()
        try:
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def stream(self, org, events, token, knows):
        """The organization's events, or those of the room. It ends with the session."""
        told = org.events if events else org.in_room
        # A newer event of a room goes only to an app that names it.
        known = {"room-stopped", *knows.split(",")}
        with org.changed:
            if not org.allowed(token):
                return self.answer(401, dict(error="unauthorized"))
            place = self.headers.get("Last-Event-ID", "")
            # A room tells these once, to those who listen.
            at = int(place) if events and place.isdigit() else len(told)
            if events:
                org.stream_places.append(place)
                org.streams += 1
            else:
                org.room_streams.append(knows)
            org.changed.notify_all()
        try:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(f"id: {at}\n\n".encode() if events else b": open\n\n")
            self.wfile.flush()
            while True:
                with org.changed:
                    org.changed.wait_for(lambda: org.lapsed or self.server.closing or at < len(told), 1)
                    if org.lapsed or self.server.closing or token != f"Bearer {org.access}":
                        return
                    fresh, at = told[at:], len(told)
                for ident, kind, data in fresh:
                    if events or kind in known:
                        self.wfile.write(f"id: {ident}\nevent: {kind}\ndata: {json.dumps(data)}\n\n".encode())
                self.wfile.write(b": keep-alive\n\n")
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass
        finally:
            if events:
                with org.changed:
                    org.streams -= 1
                    org.changed.notify_all()


class Server(ThreadingHTTPServer):
    daemon_threads = True
    closing = False

    def __init__(self, org):
        super().__init__(("127.0.0.1", 0), Handler)
        self.org = org
        self.url = f"http://127.0.0.1:{self.server_port}{org.path}"


def direct(scratch, alpha, beta, failures):
    """Does on the servers what the walk asks for, each thing once."""
    def live(*orgs):
        for org in orgs:
            org.wait(lambda org=org: org.streams == 1, "one open event stream")

    def update():
        live(alpha, beta)
        beta.revise("plan", "Org Beta plan, revised", "The beta plan, second draft")
        alpha.revise("plan", "Org Alpha plan, revised", "The alpha plan, second draft")

    def panel():
        live(beta)
        beta.revise("plan", "Org Beta plan, revised", "The beta plan, third draft")

    def picture():
        live(beta)
        beta.revise("guide", "Org Beta guide, revised", beta.guide("How to get here"))

    def expire():
        live(alpha, beta)
        for org in (alpha, beta):
            org.expire()
        for org in (alpha, beta):
            org.wait(lambda org=org: org.turn == 2, "the access was renewed")
        live(alpha, beta)
        beta.revise("plan", "Org Beta plan, final", "The beta plan, fourth draft")
        alpha.revise("photo", "Org Alpha photo, renamed", "")

    def in_room(stopped):
        alpha.wait(lambda: alpha.room_streams, "an open stream of the room")
        alpha.stop(stopped)

    steps = {"update": update, "panel": panel, "picture": picture, "expire": expire,
             "room-stopped": lambda: in_room(True), "room-resumed": lambda: in_room(False)}
    while not (scratch / "over").exists():
        for name in [name for name in steps if (scratch / name).exists()]:
            try:
                steps.pop(name)()
            except Exception as error:  # noqa: BLE001 told to the walk and the caller
                failures.append((name, repr(error)))
                (scratch / "failed").write_text(repr(error))
                return
        time.sleep(.05)


def check_left_behind(scratch, alpha, beta, alpha_url, beta_url):
    """What the app wrote: both memberships known by address, no secret in the settings."""
    settings = json.loads((scratch / "settings.json").read_text())
    text = json.dumps(settings)
    for secret in ("access-", "refresh-", "invite-", "scim-"):
        assert secret not in text, f"{secret} was written to the settings"
    listed = {(row["org_id"], row["base_url"]): row for row in settings["org/connections"]}
    # The walk signed out of org-beta and ended in org-alpha.
    assert set(listed) == {(ALPHA, alpha_url)}, listed
    assert listed[ALPHA, alpha_url]["user_id"] == "alice"
    assert (settings["org/orgId"], settings["org/baseUrl"]) == (ALPHA, alpha_url)

    saved = json.loads((scratch / "credentials.json").read_text())
    text = json.dumps(saved)
    assert "org-session:" not in text, "the older version's saved sign-in was moved"
    assert alpha.access in text and alpha.refresh in text, "the renewed sign-in was saved"
    assert "alice-1" not in text, "the used tokens are gone"
    assert "bob" not in text and BETA not in text, "signing out removes the saved sign-in"

    copies = [path.read_bytes() for path in (scratch / "Downloads").iterdir()]
    assert copies == [beta.media["file-1"][1]], "the downloaded file is the organization's own"


def check_requests(alpha, beta):
    for org in (alpha, beta):
        assert not org.errors, (org.org_id, org.errors)
        count = lambda *call: sum(1 for method, path, _ in org.calls if (method, path) == call)  # noqa: B023
        assert count("POST", "/v1/auth/refresh") == 1, f"{org.org_id}: one renewal for one expiry"
        assert count("GET", "/v1/media/file-2") == 1, f"{org.org_id}: a picture is read once for all it is drawn in"
        assert org.stream_places[0] == "", "the first stream starts from now"
        assert all(place.isdigit() for place in org.stream_places[1:]), "and later ones where it stopped"
        assert set(org.room_streams) <= {"room-resumed"}, "in a room the app names what it knows"
    assert sum(1 for _, path, _ in alpha.calls if path == "/v1/auth/join") == 0
    assert sum(1 for _, path, _ in beta.calls if path == "/v1/auth/join") == 1
    assert not alpha.published, "nothing was shared in the wrong organization"
    assert [note["title"] for note in beta.published] == ["Org Beta note"]
    assert alpha.resolved == [{"approved": True, "decision": "approved"}] and not beta.resolved
    beta.wait(lambda: beta.ended == ["device-bob"], "signing out ends the computer's sign-in there too")
    assert not alpha.ended, "and only there"
    for org in (alpha, beta):
        asked = {path for _, path, _ in org.calls}
        assert not asked & {"/v1/dms", "/v1/members", "/v1/me/devices"}, "an older organization is not asked for people"
    media = [token for method, path, token in beta.calls if path.startswith("/v1/media/")]
    assert media and all(token.startswith("Bearer access-bob") for token in media)


def run(out, size, lang):
    out.mkdir(parents=True, exist_ok=True)
    failures = []
    with tempfile.TemporaryDirectory() as temp, socket.socket() as closed:
        # The desktop's own Host is not part of this: nothing answers there.
        closed.bind(("127.0.0.1", 0))
        scratch = Path(temp)
        (scratch / "Downloads").mkdir()
        alpha = Org(scratch, ALPHA, "alpha", "alice", "org_owner", "")
        beta = Org(scratch, BETA, "beta", "bob", "member", "/team")
        first, second = Server(alpha), Server(beta)
        # What the version before this one left: one organization, a key for
        # each field, and its tokens together in the credential store.
        (scratch / "settings.json").write_text(json.dumps({
            "org/baseUrl": first.url, "org/orgName": alpha.name, "org/orgId": ALPHA, "org/userId": "alice",
            "org/role": "org_owner", "org/deviceId": "device-alice"}))
        saved = scratch / "credentials.json"
        saved.write_text(json.dumps({f"org-session:{first.url}": json.dumps(
            dict(access_token=alpha.access, refresh_token=alpha.refresh, scim_token=""))}))
        saved.chmod(0o600)
        workers = [Thread(target=server.serve_forever) for server in (first, second)]
        workers.append(Thread(target=direct, args=(scratch, alpha, beta, failures)))
        for worker in workers:
            worker.start()
        try:
            env = dict(PATH=os.environ["PATH"], HOME=temp, LANG="C.UTF-8",
                       CLARP_TEST_ORG=second.url, CLARP_TEST_INVITE="invite-beta", CLARP_ORG_CONTROL=temp,
                       CLARP_BASE_URL=f"http://127.0.0.1:{closed.getsockname()[1]}",
                       CLARP_SETTINGS=str(scratch / "settings.json"), CLARP_CREDENTIALS_BACKEND="file",
                       CLARP_CREDENTIALS_FILE=str(saved), CLARP_AUDIO_OUTPUT="null", CLARP_HEADLESS_SIZE=size,
                       CLARP_OUTAGE_GRACE_MS="300", CLARP_LANGUAGE=lang)
            result = subprocess.run(["dbus-run-session", "--config-file=tests/private-bus.conf", "--",
                                     f"target/{os.environ.get('CLARP_CHECK_PROFILE', 'debug')}/clarp-slint",
                                     "--check", "org-multi", "--out", str(out)],
                                    env=env, capture_output=True, text=True, timeout=150)
            log = result.stdout + result.stderr
            (out / "app.log").write_text(log)
            for line in result.stdout.splitlines():
                if line.startswith("ok"):
                    print(line)
            assert not failures, failures
            assert result.returncode == 0 and "E2E_PASS" in result.stdout, \
                (alpha.errors, beta.errors, log[-2400:])
            check_requests(alpha, beta)
            check_left_behind(scratch, alpha, beta, first.url, second.url)
            for secret in ("access-alice", "access-bob", "refresh-alice", "refresh-bob", "invite-beta"):
                assert secret not in log, f"{secret} was logged"
            print("ok  each server saw only its own member, one renewal each and no secret was written")
        finally:
            (scratch / "over").touch()
            for server in (first, second):
                server.closing = True
                server.shutdown()
                server.server_close()
            for worker in workers:
                worker.join()


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve(), sys.argv[2] if len(sys.argv) > 2 else "1280x800",
        sys.argv[3] if len(sys.argv) > 3 else "en")
