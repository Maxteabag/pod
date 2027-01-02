#!/usr/bin/env python3
"""Teammates in the real window, beside agents: `--check people`.

Starts a fake Host and two fake organizations that use the same member IDs and
names, walks through the window (slint-app/src/e2e/people_checks), and then
reads what each of them was asked for: no Host ever hears of a teammate, and no
organization of what belongs to the other one.

Such scenes are played side by side: one where everything is done in both kinds
of chat, one for what only people have, for the member's own page, and for two
more starts of the app, and eight for what is shared: every kind of it on its
card, and where it is listed, how the web view draws it on a display of its own,
while it changes and is taken back, on the Organization page, what it was
before, what the person writes in it, and who they let read it. Then there is
one each for what the person gives others of a chat, for calls, for coming into
an organization, for being signed out of it, and for what the member lets their
agents do.

    python3 slint-app/tests/people.py OUT [SIZE] [LANGUAGE] [THEME]

PEOPLE_ONLY names some of the scenes. CLARP_CHECK_PROFILE names the build under target/; without it, that is debug.
"""
from concurrent.futures import ThreadPoolExecutor
import json
import math
import os
from pathlib import Path
import re
import signal
import socket
import struct
import subprocess
import sys
import tempfile
from threading import Thread
import time
import traceback
import urllib.request
import wave

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests"))
from fake_org import START, Org, Server, png  # noqa: E402

# Words that only people wrote, and what names a person or their chat.
PRIVATE = ["usr_", "room_alice", "lakes", "heron", "half a", "the survey is done", "one more thing", "three for you",
           "only for", "half a thought", "ship on Friday", "hi carol", "after the storm", "Three so far", "Lake plan", "counts herons", "no computer here",
           "written while away", "alice@example.test"]

# What was said or written in one organization alone.
ITS_OWN = dict(alpha=["hello from alpha", "only for alpha", "after the storm", "written while away"], beta=["hello from beta", "only for beta"])


def tone(path, seconds=1.0, pitch=8):
    """What the microphone hears."""
    with wave.open(str(path), "wb") as sound:
        sound.setnchannels(1)
        sound.setsampwidth(2)
        sound.setframerate(16000)
        sound.writeframes(b"".join(struct.pack("<h", int(8000 * math.sin(n / pitch))) for n in range(int(16000 * seconds))))


def size_of(picture):
    """How wide and high a PNG or JPEG picture is, and 0 where it is neither."""
    if picture[:8] == b"\x89PNG\r\n\x1a\n":
        return struct.unpack(">II", picture[16:24])
    at = 2
    # A JPEG is made of parts that say how long they are. One of them begins with the size.
    while picture[:2] == b"\xff\xd8" and picture[at:at + 1] == b"\xff" and len(picture) >= at + 9:
        kind, length = picture[at + 1], struct.unpack(">H", picture[at + 2:at + 4])[0]
        if 0xC0 <= kind <= 0xCF and kind not in (0xC4, 0xC8, 0xCC):
            height, width = struct.unpack(">HH", picture[at + 5:at + 9])
            return width, height
        at += 2 + length
    return 0, 0


# The process groups of the walks that are going on, and the fake Hosts.
GOING = set()


def end(group):
    """A walk with everything that it started, or a fake Host."""
    try:
        os.killpg(group, signal.SIGKILL)
    except ProcessLookupError:
        pass


def end_all(*_):
    """Whoever ends this script early ends what it started too."""
    for group in list(GOING):
        end(group)
    os._exit(1)


def lines(path):
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


class Scene:
    def __init__(self, scratch, out, size, language, theme):
        self.scratch, self.out = scratch, out
        self.failed = []
        for folder in ("home", "config", "cache", "data", "state", "people", "tmp"):
            (scratch / folder).mkdir()
        (scratch / "run").mkdir(mode=0o700)
        # Longer than high, so that cutting it to a square shows.
        (scratch / "photo.png").write_bytes((ROOT / "slint-app/docs/screens/markdown-paper.png").read_bytes())
        (scratch / "notes.txt").write_text("north shore first\n")
        tone(scratch / "voice.wav")
        self.orgs = {word: Server(Org(f"org-{word}", scratch / f"{word}.log", today=True)) for word in ("alpha", "beta")}
        for server in self.orgs.values():
            Thread(target=server.serve_forever, daemon=True).start()
        with self.alpha.changed:
            self.alpha.set_picture("bob", png(8, (40, 120, 200)), "image/png")
            self.alpha.rename("bob", "bob", "Looks after the lakes")
            self.alpha.members["bob"]["revision"] = 1
            self.alpha.control("say", {"from": "bob", "body": "hello from alpha", "ts_ms": START})
        with self.beta.changed:
            self.beta.control("say", {"from": "bob", "body": "hello from beta", "ts_ms": START})
        self.host = subprocess.Popen(
            [sys.executable, "tests/fake_host.py", "--port-file", scratch / "port", "--log", scratch / "host.log"], cwd=ROOT, start_new_session=True)
        GOING.add(self.host.pid)
        self.host_url = f"http://127.0.0.1:{self.wait_for(scratch / 'port')}"
        # The Host works for org-alpha, under the name that organization has for it.
        self.ask_host("orgs", dict(rows=[dict(
            org_id="org_alpha", name="org-alpha", url=self.orgs["alpha"].url, user_id="usr_alice",
            host_id="hst_alice", agents=["rachel", "mike"])]))
        self.ask_host("message-search", dict(on=True, positions=True))
        self.settings, self.credentials, self.theme = scratch / "settings.json", scratch / "credentials.json", theme
        self.belongs_to("alpha", "beta")
        self.env = dict(
            PATH=os.environ["PATH"], HOME=str(scratch / "home"), LANG="C.UTF-8", TZ="UTC", TMPDIR=str(scratch / "tmp"),
            XDG_RUNTIME_DIR=str(scratch / "run"), XDG_CONFIG_HOME=str(scratch / "config"), XDG_CACHE_HOME=str(scratch / "cache"),
            XDG_DATA_HOME=str(scratch / "data"), XDG_STATE_HOME=str(scratch / "state"),
            CLARP_BASE_URL=self.host_url, CLARP_TOKEN="probe-token", CLARP_SETTINGS=str(self.settings),
            CLARP_CREDENTIALS_BACKEND="file", CLARP_CREDENTIALS_FILE=str(self.credentials), CLARP_PEOPLE=str(scratch / "people"),
            CLARP_AUDIO_OUTPUT="null", CLARP_AUDIO_INPUT=f"file:{scratch / 'voice.wav'}",
            CLARP_TEST_HOST_LOG=str(scratch / "host.log"), CLARP_TEST_CLIPBOARD=str(scratch / "clipboard"),
            CLARP_TEST_ATTACH_FILE=str(scratch / "photo.png"), CLARP_TEST_DROP_FILE=str(scratch / "notes.txt"),
            CLARP_TEST_NOTIFY_LOG=str(scratch / "notify.log"), CLARP_TEST_OPEN_URL=str(scratch / "urls"),
            CLARP_TEST_TERMINAL_LOG=str(scratch / "terminals"), CLARP_TEST_FOREGROUND="1",
            CLARP_TEST_CALL_SOUNDS=str(scratch / "sounds.log"), CLARP_TEST_CALL_AUDIO="1",
            CLARP_TEST_ORGS=json.dumps({word: dict(url=server.url, log=str(server.org.log_path)) for word, server in self.orgs.items()}),
            CLARP_HEADLESS_SIZE=size, CLARP_LANGUAGE=language, CLARP_OUTAGE_GRACE_MS="300")
        for name in ("CLARP_CHECK_SHOTS", "RUST_BACKTRACE", "SLINT_LIVE_PREVIEW", "CARGO_MANIFEST_DIR"):
            if name in os.environ:
                self.env[name] = os.environ[name]

    def belongs_to(self, *words):
        """The organizations the app is signed in to when it starts."""
        servers = [self.orgs[word] for word in words]
        rows = [dict(org_id=server.org.org_id, base_url=server.url, name=server.org.name, user_id="usr_alice", role="member",
                     device_id="dev_desktop", color=None) for server in servers]
        first = rows[0]
        saved = {"org/connections": rows, "org/baseUrl": first["base_url"], "org/orgName": first["name"],
                 "org/orgId": first["org_id"], "org/userId": "usr_alice", "org/role": "member", "org/deviceId": "dev_desktop"}
        if self.theme:
            saved["appearance/readingTheme"] = self.theme
        self.settings.write_text(json.dumps(saved))
        self.credentials.write_text(json.dumps({
            f"org.{server.org.org_id}.{name}@{server.url}": secret for server in servers
            for name, secret in (("accessToken", server.org.access), ("refreshToken", server.org.refresh))}))
        self.credentials.chmod(0o600)

    @property
    def alpha(self):
        return self.orgs["alpha"].org

    @property
    def beta(self):
        return self.orgs["beta"].org

    def wait_for(self, file):
        for _ in range(200):
            if file.exists() and file.read_text():
                return file.read_text().strip()
            assert self.host.poll() is None, "the fake Host ended"
            time.sleep(.05)
        raise AssertionError(f"{file.name} was never written")

    def ask_host(self, what, body):
        request = urllib.request.Request(f"{self.host_url}/__control/{what}", json.dumps(body).encode(), {"Content-Type": "application/json"})
        with urllib.request.urlopen(request, timeout=10) as answer:
            assert answer.status == 200

    def check(self, ok, what):
        print(f"{'ok  ' if ok else 'FAIL'} {what}\n", end="")
        if not ok:
            self.failed.append(what)

    def files(self, *names):
        """The bytes of files that the fake Host has, for an organization that keeps the same ones."""
        folder = self.scratch / "files"
        folder.mkdir()
        for name in names:
            ask = urllib.request.Request(f"{self.host_url}/media/{name}", headers={"Authorization": "Bearer probe-token"})
            with urllib.request.urlopen(ask, timeout=10) as answer:
                (folder / name).write_bytes(answer.read())
        # Two takes of a recording: whole, with a cover, and with a file and a picture for every chapter.
        for take, chapters in enumerate((2, 3), 1):
            tone(folder / f"v{take}.wav", chapters, 7 + take)
            (folder / f"v{take}-cover.png").write_bytes(png(8 * take, (200, 90 * take, 60)))
            for chapter in range(1, chapters + 1):
                tone(folder / f"v{take}-{chapter}.wav", 1, 10 * chapter + take)
                (folder / f"v{take}-{chapter}.png").write_bytes(png(8, (60, 40 * chapter, 90 * take)))
        # A film of one color, and both under the names by which the Host has them.
        (folder / "shore.webm").write_bytes((ROOT / "tests/fixtures/shore.webm").read_bytes())
        for name in ("shore.webm", "v1.wav"):
            (folder / name.replace(".", "-")).write_bytes((folder / name).read_bytes())
        (folder / "long.md").write_text("## Long notes\n\nEverything from the boat.\n")
        (folder / "counts").write_text("day,nests\n" + "".join(f"{day},{day * 7 % 13}\n" for day in range(1, 61)))
        # More than is read at a time.
        (folder / "film").write_bytes(b"\x00\x00\x00\x18ftypmp42" + bytes((n * 7 + n // 251) % 256 for n in range(700_000)))
        self.ask_host("files", dict(folder=str(folder)))
        return str(folder)

    def display(self):
        """A display for the walk that looks at it: what runs the app on it, and what the app has to know of it. The
        web view stands in a window of its own, which nothing but a display has."""
        keeps = self.scratch / "display"
        keeps.mkdir()
        return ["xvfb-run", "-a", f"--server-args=-screen 0 1280x800x24 -nolisten tcp -fbdir {keeps}"], dict(
            CLARP_TEST_DISPLAY=str(keeps / "Xvfb_screen0"), CLARP_TEST_PRIVATE_X11="1", GDK_BACKEND="x11", WINIT_UNIX_BACKEND="x11",
            SLINT_BACKEND="winit-software", XDG_SESSION_TYPE="x11", CLARP_NO_LIBMPV="1")

    def run(self, part, on=(), **changes):
        binary = f"target/{os.environ.get('CLARP_CHECK_PROFILE', 'debug')}/clarp-slint"
        started = time.monotonic()
        keeps, beside = self.out / f"people-{part}.log", self.scratch / f"{part}.err"
        with keeps.open("w") as says, beside.open("w") as complains:
            walk = subprocess.Popen(
                [*on, "dbus-run-session", "--config-file=tests/private-bus.conf", "--", binary, "--check", "people", "--out", str(self.out)],
                cwd=ROOT, env=dict(self.env, CLARP_CHECK_PASS=part, **changes), stdout=says, stderr=complains, start_new_session=True)
            GOING.add(walk.pid)
            try:
                ended = walk.wait(timeout=900)
            except subprocess.TimeoutExpired:
                # What it has told by then is kept.
                end(walk.pid)
                ended = walk.wait()
            GOING.remove(walk.pid)
        out = keeps.read_text(errors="replace")
        log = out + beside.read_text(errors="replace")
        keeps.write_text(log)
        told = [f"== {part}"] + [line for line in out.splitlines() if line.startswith(("ok", "FAIL", "     ", "stuck"))]
        print("\n".join(told) + "\n", end="")
        self.check(ended == 0 and "E2E_PASS" in out, f"{part}: the walk ends well ({time.monotonic() - started:.0f} s)")
        if "E2E_" not in out:
            print(log[-3000:])
        for secret in ("access-alpha", "refresh-alpha", "access-beta", "refresh-beta", "join-token", "invite-alpha", "invite-again"):
            self.check(secret not in log, f"{part}: {secret} is not in what the app wrote out")

    def told_the_host(self):
        """The Host hears nothing of teammates, but for the agent it is asked to seat, and for who is to
        read what it shares."""
        asked = lines(self.scratch / "host.log")
        self.check(len(asked) > 20, f"the Host was in use ({len(asked)} requests)")
        for entry in asked:
            text = json.dumps(entry)
            if entry["path"].startswith("/orgs/org_alpha/rooms/room_alice_bob/join"):
                self.check("usr_" not in text and "bob" not in text.replace("room_alice_bob", ""), f"seating names the chat and the agent alone: {entry['body']}")
                continue
            if re.fullmatch("/artifacts/[^/]+/share-to-org|/orgs/org_alpha/artifacts/[^/]+/sharing", entry["path"]):
                named = entry.get("body", {}).get("members", [])
                self.check(all(set(member) == {"user_id", "role"} for member in named), f"sharing names people by their IDs alone: {named}")
                text = text.replace("usr_", "")
            # The words that were looked for in every chat are asked of the Host too, as ever.
            found = [word for word in PRIVATE if word in text and not (entry["path"] == "/search" and word == "heron")]
            if entry["path"] in ("/send", "/upload") and entry["body"].get("session") == "rachel":
                continue
            if found:
                self.check(False, f"the Host was told {found}: {text[:300]}")
        self.check(True, "no request to the Host names a teammate, their chat or their words")

    def told_the_organizations(self):
        for word, server in self.orgs.items():
            other = "beta" if word == "alpha" else "alpha"
            asked = lines(server.org.log_path)
            self.check(asked and not any(entry["token"].startswith((f"access-{other}", "probe")) for entry in asked), f"org-{word} got its own sign-in alone")
            messages = [entry["body"]["client_message_id"] for entry in asked if entry["method"] == "POST" and entry["path"].endswith("/messages") and not entry["away"]]
            self.check(all(messages), f"org-{word}: every message can be told from its repetition")
            streams = [entry for entry in asked if entry["path"] == "/v1/events"]
            self.check(bool(streams), f"org-{word}: the app listened")
            theirs = [self.orgs[other].url, *ITS_OWN[other]]
            heard = [what for what in theirs if any(what in json.dumps(entry) for entry in asked)]
            self.check(not heard, f"org-{word} hears nothing of org-{other}: {heard}")

    def left_behind(self):
        """What the app keeps on this computer after org-beta was left."""
        settings = self.settings.read_text()
        for secret in ("access-", "refresh-", *PRIVATE):
            self.check(secret not in settings.replace('"usr_alice"', ""), f"the settings hold no {secret}")
        saved = [name for name in json.loads(self.credentials.read_text()) if name.startswith("org.org_beta.")]
        self.check(len(saved) == 1 and saved[0].startswith("org.org_beta.goodbye.dev_desktop@"), f"of the sign-in of org-beta only what it takes to end it there: {saved}")
        self.check([line["device"] for line in json.loads(settings).get("org/goodbyes", [])] == ["dev_desktop"], "which waits until org-beta can be reached")
        kept = b"".join(path.read_bytes() for path in (self.scratch / "people").rglob("*") if path.is_file())
        self.check(b"hello from beta" not in kept and b"only for beta" not in kept, "nothing org-beta sent is left on this computer")
        self.check(b"after the storm" in kept, "what org-alpha sent is there for the next start")
        modes = {oct(path.stat().st_mode & 0o777) for path in (self.scratch / "people").rglob("*") if path.is_file()}
        self.check(modes <= {"0o600"}, f"and only the member can read it: {modes}")

    def told_goodbye(self):
        """Org-beta heard after the next start that the member had left it."""
        saved = self.credentials.read_text()
        self.check("org_beta" not in saved and "org_alpha" in saved, "the sign-in of org-beta is gone, that of org-alpha is there")
        self.check("org/goodbyes" not in self.settings.read_text(), "and org-beta has nothing left to hear")

    def picture(self):
        """The photo was cut to a square, and says nothing of where it was taken."""
        data = self.alpha.pictures.get("alice") or b""
        width, height = size_of(data)
        self.check(0 < width == height <= 1024, f"it is a square: {width}x{height}")
        self.check(b"Exif" not in data and b"eXIf" not in data, "without the place and time of the photo")

    def close(self):
        self.host.terminate()
        self.host.wait(10)
        GOING.remove(self.host.pid)
        for server in self.orgs.values():
            with server.org.changed:
                server.org.away = True
                server.org.changed.notify_all()
            server.shutdown()
            server.server_close()


    def forget_requests(self):
        for server in self.orgs.values():
            server.org.log_path.write_text("")


def side_by_side(scene):
    """The same in a chat with an agent and in one with a teammate."""
    scene.run("both")
    scene.told_the_host()
    scene.told_the_organizations()


def people_alone(scene):
    """What only people have, the member's own page, and two more starts."""
    scene.run("person")
    scene.run("account")
    scene.told_the_host()
    scene.told_the_organizations()
    scene.left_behind()
    scene.picture()
    # The app starts again while org-alpha is away. Org-beta, which was left while it was, can be reached now.
    scene.forget_requests()
    with scene.alpha.changed:
        scene.alpha.away = True
        scene.alpha.changed.notify_all()
    with scene.beta.changed:
        scene.beta.away = False
    scene.run("again")
    scene.told_the_host()
    scene.told_goodbye()
    # And once more without a Host. A walk that ended early left it away.
    with scene.alpha.changed:
        scene.alpha.away = False
    scene.forget_requests()
    with socket.socket() as closed:
        closed.bind(("127.0.0.1", 0))
        scene.run("alone", CLARP_BASE_URL=f"http://127.0.0.1:{closed.getsockname()[1]}")


def shared(scene, *parts, on=(), **changes):
    files = scene.files("aud1", "vid1", "csv1", "csv2", "img-a", "img-chart", "pages-2.pdf", "pages-3.pdf")
    for part in parts:
        # A recording is silent here, and lasts long enough to be stopped.
        scene.run(part, on, CLARP_TEST_FILES=files, CLARP_TEST_SILENT_CLIP_MS="15000", **changes)
    scene.told_the_host()
    scene.told_the_organizations()


def shared_things(scene):
    """What is shared is drawn, opened and played like one's own."""
    shared(scene, "things")


def shared_lists(scene):
    """And listed beside the chat and in the gallery."""
    shared(scene, "lists")


def shared_drawn(scene):
    """The web view of the side panel really draws it."""
    on, changes = scene.display()
    shared(scene, "drawn", on=on, **changes)


def shared_versions(scene):
    """It changes while somebody reads or plays it, and is taken back."""
    shared(scene, "versions")


def shared_page(scene):
    """What everybody may read, on the Organization page."""
    shared(scene, "page")


def shared_history(scene):
    """What it was before, for every kind."""
    shared(scene, "history")


def shared_writing(scene):
    """The person writes in it, and the app starts again in between."""
    shared(scene, "writing", "rewriting")
    left = [name for name in json.loads(scene.settings.read_text()) if name.startswith("textDrafts/")]
    scene.check(not left, f"no text waits to be saved any more: {left}")


def own_page(scene):
    """Somebody else changes a form that the person's agent made."""
    for what in ("artifact-summary", "artifact-history"):
        scene.ask_host(what, dict(on=True))
    scene.ask_host("artifact-sharing", dict(on=True, hears_agents=True))
    scene.run("own_page")
    scene.told_the_host()
    scene.told_the_organizations()


def sharing(scene):
    """The person says who can read what their agent made. Where an agent does it for them, their computer asks them."""
    scene.ask_host("artifact-sharing", dict(on=True, hears_agents=True))
    shared(scene, "sharing")


def copying(scene):
    """The person gives others a copy of something from a chat."""
    scene.run("copying")
    scene.told_the_host()
    scene.told_the_organizations()


def calls(scene):
    """One calls the other. Nobody hears of it but their organization."""
    scene.run("calls")
    # Another window is in front now. In the end the app is gone in the middle of a call, comes back into
    # it, and then closes as ever.
    del scene.env["CLARP_TEST_FOREGROUND"]
    scene.run("calls_behind")
    scene.run("calls_back")
    last = list(scene.alpha.calls.values())[-1]
    scene.check((last["state"], last["reason"]) == ("ended", "hangup"), f"closing the app hangs up: {last['state']}, {last['reason']}")
    scene.told_the_host()
    scene.told_the_organizations()
    kept = b"".join(path.read_bytes() for folder in ("people", "state", "data", "cache") for path in (scene.scratch / folder).rglob("*") if path.is_file())
    scene.check(b"join-token" not in kept, "no way into a call is left on this computer")


def joining(scene):
    """Somebody comes into an organization by its link."""
    scene.belongs_to("beta")
    scene.run("joining")
    scene.told_the_host()
    kept = b"".join(path.read_bytes() for path in scene.scratch.rglob("*")
                    if path.is_file() and path.name not in ("alpha.log", "beta.log"))
    scene.check(b"invite-alpha" not in kept and b"invite-again" not in kept, "the codes are left nowhere on this computer")


def signed_out(scene):
    """Another device of the member's ends the sign-in of this computer."""
    scene.run("signed_out")
    scene.check("org_alpha" not in scene.credentials.read_text(), "of the sign-in of org-alpha nothing is left")
    scene.told_the_host()
    scene.told_the_organizations()


def deciding(scene):
    """What the member lets their agents do for them, and what an agent then does."""
    scene.run("deciding")
    # The computer may be told of a chat now. It is not told by the walk, which asks the app what it would say.
    scene.told_the_organizations()


def play(part, out, *look):
    """One scene from its start to its end. Answers what failed."""
    with tempfile.TemporaryDirectory(prefix="people-check-", dir="/var/tmp") as temp:
        scene = None
        try:
            scene = Scene(Path(temp), out, *look)
            part(scene)
            for name in ("host.log", "alpha.log", "beta.log", "notify.log"):
                if (scene.scratch / name).exists():
                    (out / f"people-{part.__name__}-{name}").write_text((scene.scratch / name).read_text())
        except Exception:
            print(traceback.format_exc())
            return [f"{part.__name__} came to an end", *(scene.failed if scene else [])]
        finally:
            if scene:
                scene.close()
        return scene.failed


def main(out, size="1280x800", language="en", theme=""):
    out.mkdir(parents=True, exist_ok=True)
    only = [name for name in os.environ.get("PEOPLE_ONLY", "").split(",") if name]
    scenes = (side_by_side, people_alone, shared_things, shared_lists, shared_drawn, shared_versions, shared_page, shared_history, shared_writing, own_page, sharing, copying, calls, joining, signed_out, deciding)
    if unknown := set(only) - {part.__name__ for part in scenes}:
        raise SystemExit(f"PEOPLE_ONLY names no scene: {sorted(unknown)}")
    parts = [part for part in scenes if not only or part.__name__ in only]
    with ThreadPoolExecutor() as pool:
        failed = [what for one in pool.map(lambda part: play(part, out, size, language, theme), parts) for what in one]
    print("PEOPLE_PASS" if not failed else f"PEOPLE_FAIL {len(failed)}: {failed}")
    return 1 if failed else 0


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, end_all)
    sys.exit(main(Path(sys.argv[1]).resolve(), *sys.argv[2:]))
