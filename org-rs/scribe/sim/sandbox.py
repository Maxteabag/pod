"""An organization in containers and four people in it, each on devices in a network of their own:
the real organization server, the real media server and the real transcriber. Nothing in it can be
reached from outside, and nothing in it reaches out."""
import base64
import collections
import contextlib
import datetime
import hashlib
import hmac
import http.client
import io
import json
import os
import pathlib
import secrets
import socket
import sqlite3
import subprocess
import tarfile
import tempfile
import threading
import time
import urllib.parse
from collections.abc import Iterator

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[2]
DEPLOY = REPO / "org-rs/deploy"
SPEECH = REPO / "contract/org/fixtures/calls-v1/speech"
# Where the server lets one person call another so often within a minute.
CALLS_A_MINUTE = 5
# Where each person's network begins. The one of the servers begins at 0.
NETWORKS = {"alice": 16, "bob": 32, "carol": 48, "dave": 64}
# How loud the rooms are in which they sit, where 1 is as loud as it can be. Speech is ten times louder.
NOISE = 0.015
# What is at which address among the servers. `FRONT` is the machine that they are behind, and has
# the same place in every other network.
ENGINE, PUSH, FRONT = 5, 6, 7


class Wrong(Exception):
    """Something did not happen, or not as it should."""


def now() -> int:
    return time.time_ns() // 1_000_000


def docker(*args: object, env: dict | None = None, text: bool = True, may_fail: bool = False) -> str | bytes:
    done = subprocess.run(["docker", *map(str, args)], capture_output=True, env=env)
    if done.returncode and not may_fail:
        raise Wrong(f"docker {args[0]}: {done.stderr.decode(errors='replace').strip()[-800:]}")
    return done.stdout.decode(errors="replace") if text else done.stdout


def kill(container: str) -> int:
    """Ends it at once, and returns when it died. On a busy machine the command itself comes back seconds later."""
    docker("kill", container)
    died = docker("inspect", "--format", "{{.State.FinishedAt}}", container)
    return int(datetime.datetime.fromisoformat(died.strip()).timestamp() * 1000)


def ask(server: tuple[str, int], method: str, path: str, token: str = "", body: object = None,
        headers: dict | None = None) -> tuple[int, object]:
    """One request, as somebody who has this token."""
    headers = dict(headers or {})
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if body is not None and not isinstance(body, bytes):
        body = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    line = http.client.HTTPConnection(*server, timeout=15)
    try:
        line.request(method, path, body, headers)
        answer = line.getresponse()
        body = answer.read()
    finally:
        line.close()
    try:
        return answer.status, json.loads(body)
    except ValueError:
        return answer.status, body.decode(errors="replace")


class Device:
    """An app on a device of somebody. It is a `pod-call-sim` that is told what to do."""

    def __init__(self, box: "Sandbox", person: str, kind: str, number: int, tones: tuple[int, int]):
        self.box, self.person, self.name = box, person, f"{person}-{kind}"
        self.number, self.tones = number, tones
        self.container = f"{box.name}-{self.name}"
        self.kept = box.work / "kept" / f"{self.name}.json"
        self.lines: list[dict] = []
        self.new = threading.Condition()
        # From here on it said what belongs to the scenario that runs.
        self.mark = 0
        self.app: subprocess.Popen | None = None
        self.user_id = self.device_id = ""

    def start(self, listen: bool = True) -> None:
        before = self.here()
        with open(self.box.work / f"{self.name}.log", "a") as log:
            self.app = subprocess.Popen(
                ["docker", "run", "--rm", "--interactive", "--name", self.container,
                 "--network", f"{self.box.name}_{self.person}", "--user", f"{os.getuid()}:{os.getgid()}",
                 "--volume", f"{SPEECH}:/speech:ro", "--volume", f"{self.kept.parent}:/kept",
                 f"{self.box.images}-sim", "--server", "http://pod-org-host:8789",
                 "--number", str(self.number), "--tone", str(self.tones[0]), "--hears", str(self.tones[1]),
                 "--noise", str(NOISE),
                 "--speech", "/speech", "--session", f"/kept/{self.kept.name}"],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, text=True, bufsize=1)
        threading.Thread(target=self._hear, args=(self.app,), daemon=True).start()
        self.wait("here", 30, before)
        self.find_front()
        if listen:
            self.listen()

    def listen(self) -> None:
        before = self.here()
        self.order("listen")
        self.wait("listening", 10, before)

    def _hear(self, app: subprocess.Popen) -> None:
        for line in app.stdout:
            with self.new:
                self.lines.append(json.loads(line))
                self.new.notify_all()

    def find_front(self) -> None:
        """The machine has one address for everybody, and each network has a way there."""
        self.meddle(f"ip route replace {self.box.front} via {self.box.net}.{NETWORKS[self.person] + FRONT}")

    def meddle(self, command: str) -> str:
        """Does something to the network of this device from outside of the app."""
        return docker("run", "--rm", "--network", f"container:{self.container}",
                      "--cap-add", "NET_ADMIN", f"{self.box.images}-stand-ins", "sh", "-euc", command)

    def cut(self, seconds: float) -> tuple[int, int]:
        """Nothing goes in or out for a while. Returns from when until when."""
        times = self.meddle(
            f"iptables -I INPUT ! -i lo -j DROP; iptables -I OUTPUT ! -o lo -j DROP; date +%s%3N; "
            f"sleep {seconds}; iptables -D INPUT 1; iptables -D OUTPUT 1; date +%s%3N")
        start, end = times.split()
        return int(start), int(end)

    def stand_still(self, ms: int) -> None:
        """Nothing on it goes on for a moment, as on a phone that has too much to do."""
        docker("pause", self.container)
        time.sleep(ms / 1000)
        docker("unpause", self.container)

    def kill(self) -> None:
        docker("kill", self.container)
        self.app.wait(20)
        self.app = None

    def stop(self) -> None:
        if self.app:
            with contextlib.suppress(OSError):
                self.app.stdin.close()
            self.app.wait(20)
            self.app = None

    def order(self, do: str, **more: object) -> None:
        self.app.stdin.write(json.dumps({"do": do, **more}) + "\n")

    def tell(self, do: str, within: float = 30, **more: object) -> dict:
        """Has it do something, and returns what came of it."""
        before = self.here()
        self.order(do, **more)
        done = self.wait(("done", "error"), within, before, do=do)
        if done["say"] == "error":
            raise Wrong(f"{self.name} could not {do}: {done['why']}")
        return done

    def ask(self, method: str, path: str, body: object = None) -> tuple[int, object]:
        done = self.tell("request", method=method, path=path, body=body)
        return done["status"], done["body"]

    def heard(self, say: str | tuple, since: int | None = None, **such: object) -> list[dict]:
        """What it said so far of this kind."""
        with self.new:
            lines = self.lines[self.mark if since is None else since:]
        return [line for line in lines if is_such(line, say, such)]

    def wait(self, say: str | tuple, within: float = 10, since: int | None = None, **such: object) -> dict:
        """The first thing of this kind that it says, or has said since then."""
        until = time.monotonic() + within
        with self.new:
            at = self.mark if since is None else since
            while True:
                for line in self.lines[at:]:
                    if is_such(line, say, such):
                        return line
                at = len(self.lines)
                left = until - time.monotonic()
                if left <= 0:
                    raise Wrong(f"{self.name} did not say {say} {such or ''} within {within} s")
                self.new.wait(left)

    def here(self) -> int:
        """Where in all that it says it is now, for what comes after."""
        with self.new:
            return len(self.lines)

    def states(self, call_id: str) -> list[str]:
        """What the call was, one after the other, as this device was told."""
        states = [line["state"] for line in self.heard("state", call_id=call_id)]
        return [state for place, state in enumerate(states) if place == 0 or states[place - 1] != state]


def is_such(line: dict, say: str | tuple, such: dict) -> bool:
    """Whether it says this. Each of `such` is what it has to say, some things of which it may be
    one, or what decides."""
    def fits(value: object, wanted: object) -> bool:
        if callable(wanted):
            return bool(wanted(value or ""))
        return value in wanted if isinstance(wanted, tuple) else value == wanted

    return fits(line["say"], say) and all(fits(line.get(name), wanted) for name, wanted in such.items())


class Sandbox:
    """`names` is what the names of its containers and of the images that it uses begin with."""

    def __init__(self, names: str, number: int, work: pathlib.Path, certs: pathlib.Path,
                 models: pathlib.Path | None = None, model: str = "", language: str = "auto"):
        self.name, self.net, self.images = f"{names}-{number}", f"10.213.{number}", names
        self.front = f"{self.net}.{FRONT}"
        self.work = work
        (work / "kept").mkdir(parents=True, exist_ok=True, mode=0o700)
        self.is_real = models is not None
        self.model = model if self.is_real else "stand-in"
        self.bootstrap = secrets.token_hex(24)
        kept = ("PATH", "HOME", "DOCKER_CONFIG", "POD_ORG_CALLS_LOG")
        self.env = {name: os.environ[name] for name in kept if name in os.environ}
        self.env |= {
            "POD_ORG_CALLS_URL": "ws://livekit:7880",
            "POD_ORG_CALLS_IP": self.front,
            "POD_ORG_STT_URL": "http://stt:8080" if models else "http://engine:8080",
            "POD_ORG_STT_MODEL": self.model,
            "POD_ORG_CALLS_STT": "1" if models else "0",
            "POD_ORG_CALLS_STT_LANGUAGE": language,
            "POD_ORG_CALLS_TURN_TLS_PORT": "5349",
            "POD_ORG_CALLS_TURN_NAME": "turn.example.test",
            "POD_ORG_CALLS_TURN_CERTS": str(certs),
            "SANDBOX_IMAGES": names,
            "SANDBOX_NET": self.net,
            "SANDBOX_BOOTSTRAP": self.bootstrap,
            "SANDBOX_MODELS": str(models or work / "kept"),
        }
        self.server, self.media = (self.front, 8789), (self.front, 7880)
        self.called: dict[tuple, collections.deque] = collections.defaultdict(collections.deque)
        self.alice = Device(self, "alice", "phone", 1, (440, 660))
        self.bob = Device(self, "bob", "phone", 2, (660, 440))
        self.desktop = Device(self, "bob", "desktop", 3, (660, 440))
        self.carol = Device(self, "carol", "phone", 4, (880, 440))
        self.dave = Device(self, "dave", "phone", 5, (440, 660))
        self.devices = [self.alice, self.bob, self.desktop, self.carol, self.dave]
        self.rooms: dict[frozenset, str] = {}

    def compose(self, *args: str) -> str:
        files = [DEPLOY / "docker-compose.yml", DEPLOY / "docker-compose.calls.yml", HERE / "docker-compose.sandbox.yml"]
        names = [part for file in files for part in ("--file", file)]
        return docker("compose", "--project-name", self.name, *names, *args, env=self.env)

    def service(self, name: str) -> str:
        return f"{self.name}-{name}-1"

    def images_used(self) -> dict[str, str]:
        """What each container was made of."""
        there = docker("ps", "--all", "--filter", f"label=com.docker.compose.project={self.name}",
                       "--format", "{{.Names}}").split()
        used = docker("inspect", "--format", "{{.Config.Image}} {{.Image}}", *there).splitlines()
        return dict(line.split() for line in used)

    def up(self) -> None:
        self.compose("up", "--detach", "--no-build", "--quiet-pull")
        self.until_there(60)
        self.key_id, self.key = self.read_key()
        starting = [threading.Thread(target=device.start, args=(False,)) for device in self.devices]
        for one in starting:
            one.start()
        for one in starting:
            one.join()
        self.move_in()

    def down(self) -> None:
        for device in self.devices:
            with contextlib.suppress(Wrong, subprocess.TimeoutExpired):
                device.stop()
        self.compose("down", "--volumes", "--timeout", "2")

    def until_there(self, within: float) -> None:
        until = time.monotonic() + within
        for what, server, path in (("organization", self.server, "/healthz"), ("media", self.media, "/")):
            while True:
                with contextlib.suppress(OSError, http.client.HTTPException):
                    if ask(server, "GET", path)[0] == 200:
                        break
                if time.monotonic() > until:
                    raise Wrong(f"the {what} server is not there after {within} s")
                time.sleep(0.2)

    # The people

    def move_in(self) -> None:
        """Signs everybody in as they would do it, dave first, who owns the organization."""
        def signed_in(device: Device, **with_what: object) -> dict:
            name = {"device_name": device.name.replace("-", " ")}
            done = device.tell("sign_in", **with_what, **name)
            if done["status"] != 200:
                raise Wrong(f"{device.name} could not sign in: {done}")
            device.user_id, device.device_id = done["user_id"], done["device_id"]
            return done

        def code(person: str, role: str) -> str:
            invite = {"email": f"{person}@example.test", "display_name": person, "role": role}
            status, body = self.dave.ask("POST", "/v1/invites", invite)
            if status != 201:
                raise Wrong(f"no invitation for {person}: {status} {body}")
            return body["code"]

        # The apps of dave and carol show above the button that calls are made into text, and so the
        # two agree to it as they join. alice and bob were here before, and are asked in each call.
        text = self.ask("GET", "/healthz")[1]["transcription"]["text_version"]
        signed_in(self.dave, bootstrap_token=self.bootstrap, display_name="dave", email="dave@example.test",
                  transcription_text_version=text)
        signed_in(self.alice, code=code("alice", "member"))
        signed_in(self.bob, code=code("bob", "member"))
        new = signed_in(self.desktop, code=code("bob", "member"))
        if new["private_from_ms"] is not None:
            raise Wrong("a new device of bob sees private things before he allowed it")
        self.expect(200, self.bob, "POST", f"/v1/me/devices/{self.desktop.device_id}/approve", {})
        signed_in(self.carol, code=code("carol", "org_admin"), transcription_text_version=text)
        for device in self.devices:
            device.listen()
        self.expect(200, self.bob, "PUT", "/v1/me/push", {
            "platform": "ios", "environment": "production", "alert_grant": "pg1.bob-alert",
            "voip_grant": "pg1.bob-voip", "features": ["org_call/1"], "origin": "https://org-alpha.example.test"})
        for one, other in ((self.alice, self.bob), (self.dave, self.bob), (self.carol, self.dave)):
            made = self.expect(201, one, "POST", "/v1/dms", {"user_id": other.user_id})
            self.rooms[frozenset((one.person, other.person))] = made["room_id"]
        for device in (self.alice, self.bob):
            self.expect(200, device, "PUT", "/v1/me/transcription-consent", {"answer": "ask", "text_version": text})

    def expect(self, status: int, device: Device, method: str, path: str, body: object = None) -> dict:
        got, body = device.ask(method, path, body)
        if got != status:
            raise Wrong(f"{method} {path} as {device.name}: {got} {body}")
        return body

    def dm(self, one: Device, other: Device) -> str:
        return self.rooms[frozenset((one.person, other.person))]

    def host_of(self, device: Device) -> tuple[str, str]:
        """A computer of this person with agents on it: its ID and its token."""
        start = self.ask("POST", "/v1/auth/device/start", "", {"host_name": "host-example", "mode": "personal"})[1]
        self.expect(200, device, "POST", "/v1/auth/device/approve", {"user_code": start["user_code"]})
        host = self.ask("POST", "/v1/auth/device/poll", "", {"device_code": start["device_code"]})[1]
        return host["host_id"], host["host_token"]

    def ask(self, method: str, path: str, token: str = "", body: object = None, **headers: str) -> tuple[int, object]:
        return ask(self.server, method, path, token, body, headers)

    @contextlib.contextmanager
    def not_too_often(self, caller: Device, callee: Device) -> Iterator[None]:
        """Waits until this person may call that one again. The call is made inside of this: when the
        server counted it is known only once it has answered."""
        lately = self.called[caller.person, callee.person]
        while len(lately) >= CALLS_A_MINUTE:
            time.sleep(max(0.0, lately[0] + 61 - time.monotonic()))
            lately.popleft()
        try:
            yield
        finally:
            lately.append(time.monotonic())

    # What an operator sees

    def pushes(self) -> list[dict]:
        """What the phones were sent so far."""
        return ask((f"{self.net}.{PUSH}", 8080), "GET", "/")[1]

    def heard_by_engine(self) -> list[dict]:
        return ask((f"{self.net}.{ENGINE}", 8080), "GET", "/")[1]

    def recordings(self) -> list[str]:
        """The files of sound that there are."""
        found = docker("exec", self.service("pod-org-host"), "find", "/audio", "-mindepth", "1")
        return found.split()

    def logs(self, *services: str) -> dict[str, str]:
        logs = {}
        for name in services or ("pod-org-host", "livekit", "scribe", "engine", "push"):
            done = subprocess.run(["docker", "logs", self.service(name)], capture_output=True)
            logs[name] = (done.stdout + done.stderr).decode(errors="replace")
        return logs

    def data(self) -> dict[str, bytes]:
        """Every file that the organization server keeps."""
        packed = docker("cp", f"{self.service('pod-org-host')}:/data", "-", text=False)
        with tarfile.open(fileobj=io.BytesIO(packed)) as files:
            return {one.name: files.extractfile(one).read() for one in files if one.isfile()}

    def sql(self, query: str, *given: object) -> list[tuple]:
        """Looks into a copy of the server's database."""
        with tempfile.TemporaryDirectory(dir=self.work) as place:
            for name, content in self.data().items():
                name = pathlib.PurePath(name).name
                if name.startswith("org.db") and not name.endswith("-shm"):
                    (pathlib.Path(place) / name).write_bytes(content)
            with contextlib.closing(sqlite3.connect(pathlib.Path(place) / "org.db")) as db:
                return db.execute(query, given).fetchall()

    # The media server

    def read_key(self) -> tuple[str, str]:
        packed = docker("cp", f"{self.service('livekit')}:/keys/key", "-", text=False)
        with tarfile.open(fileobj=io.BytesIO(packed)) as files:
            name, secret = files.extractfile(files.next()).read().decode().strip().split(": ")
        return name, secret

    def sign(self, claims: dict, secret: str | None = None, lasts: int = 60) -> str:
        """Words as the organization server signs them, or somebody who has another secret."""
        def part(said: bytes) -> str:
            return base64.urlsafe_b64encode(said).rstrip(b"=").decode()

        seconds = int(time.time())
        claims = {**claims, "iss": self.key_id, "nbf": seconds - 200, "exp": seconds + lasts}
        said = ".".join(part(json.dumps(one).encode()) for one in ({"alg": "HS256", "typ": "JWT"}, claims))
        signature = hmac.new((secret or self.key).encode(), said.encode(), hashlib.sha256).digest()
        return f"{said}.{part(signature)}"

    def at_media(self, what: str, **body: object) -> dict:
        leave = {"roomCreate": True, "roomList": True, "roomAdmin": True, "room": body.get("room", "")}
        path = f"/twirp/livekit.RoomService/{what}"
        status, answer = ask(self.media, "POST", path, self.sign({"video": leave}), body)
        if status != 200:
            raise Wrong(f"the media server answers {what} with {status} {answer}")
        return answer

    def media_rooms(self) -> list[str]:
        return [room["name"] for room in self.at_media("ListRooms").get("rooms", [])]

    def in_media_room(self, room: str) -> list[str]:
        people = self.at_media("ListParticipants", room=room).get("participants", [])
        return sorted(person["identity"] for person in people)

    def knock(self, token: str, **more: str) -> tuple[int, bytes]:
        """Goes to the media server with this way in: its answer, and the first that it says."""
        query = urllib.parse.urlencode({"access_token": token, "protocol": "16", "auto_subscribe": "1", **more})
        with socket.create_connection(self.media, 5) as line:
            line.sendall((f"GET /rtc?{query} HTTP/1.1\r\nHost: livekit:7880\r\nUpgrade: websocket\r\n"
                          "Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: "
                          f"{base64.b64encode(os.urandom(16)).decode()}\r\n\r\n").encode())
            said = b""
            while b"\r\n\r\n" not in said:
                piece = line.recv(65536)
                if not piece:
                    break
                said += piece
            head, _, rest = said.partition(b"\r\n\r\n")
            status = int(head.split()[1])
            if status == 101:
                line.settimeout(1)
                with contextlib.suppress(TimeoutError):
                    while piece := line.recv(65536):
                        rest += piece
            return status, rest
