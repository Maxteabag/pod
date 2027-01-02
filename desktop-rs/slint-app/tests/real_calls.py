#!/usr/bin/env python3
"""The app calls a teammate over the real servers: `--check people` with the pass `calls_real`.

The organization server, the media server, the transcriber and the simulated teammate are those of
org-rs/scribe/sim, where one organization lives in networks of its own. The app is the real one, drawn without a
screen, and its calls go through the same process as in a release. Only the microphone and the camera are made up:
what alice says is played into a sound server for that alone, and the camera draws.

    python3 slint-app/tests/real_calls.py OUT --app PROGRAM --media PROGRAM --images NAME --tools IMAGE

  --app     the app, built with the feature `e2e`
  --media   the process that carries a call, `call-media` of the crate clarp-calls, built with `media,fake`
  --images  what the names of the images begin with that org-rs/scribe/sim/calls_pair.py --build made
  --tools   an image with what the app and its media process need, PulseAudio, D-Bus and Python
  --mount   a folder that the app reads at the same place, as often as needed
  --unread  for a server with a newer text about calls than the app can show: alice has not read it anywhere, so
            nobody asks about the call, and nothing of it may be kept

The app is told where its organization is by an address on its own computer: behind it is a small proxy that also
takes what the walk asks the teammate to do (`/__control/…`), and hands it to this script by files.
"""
import argparse
import contextlib
import http.client
import json
import os
from pathlib import Path
import shutil
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parents[min(2, len(Path(__file__).resolve().parents) - 1)]
SIM = ROOT.parent / "org-rs/scribe/sim"
ORGANIZATION, MEDIA = 8789, 7880
# Where the server says that calls are, and where they are for this app.
TOLD, MEANT = b"ws://livekit:7880", b"ws://127.0.0.1:7880"


# ---- beside the app, in its container


class Proxy(BaseHTTPRequestHandler):
    """The organization, at an address that an app may send a code to."""
    protocol_version = "HTTP/1.1"
    shared, front, lock, count = Path("/shared"), "", threading.Lock(), 0

    def log_message(self, *_):
        pass

    def pass_on(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.path.startswith("/__control/"):
            return self.reply(*self.ask_script(self.path.rpartition("/")[2], json.loads(body or b"{}")))
        told = json.loads(body) if body and "json" in self.headers.get("Content-Type", "") else None
        with self.lock, open(self.shared / "alpha.log", "a", encoding="utf-8") as log:
            log.write(json.dumps(dict(method=self.command, path=self.path.split("?")[0], body=told, away=False)) + "\n")
        line = http.client.HTTPConnection(self.front, ORGANIZATION, timeout=None)
        line.request(self.command, self.path, body or None, {
            name: value for name, value in self.headers.items() if name.lower() not in ("host", "connection", "accept-encoding")})
        answer = line.getresponse()
        if "event-stream" not in answer.getheader("Content-Type", ""):
            return self.reply(answer.status, answer.read().replace(TOLD, MEANT), answer.getheaders())
        self.send_response(answer.status)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True
        with contextlib.suppress(OSError):
            while piece := answer.read1(65536):
                self.wfile.write(piece)
                self.wfile.flush()

    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = pass_on

    def reply(self, status, body, headers=()):
        self.send_response(status)
        for name, value in headers:
            if name.lower() not in ("content-length", "transfer-encoding", "connection"):
                self.send_header(name, value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def ask_script(self, what, ask):
        with self.lock:
            Proxy.count += 1
            number = self.count
        new = self.shared / "asks" / f"{number}.new"
        new.write_text(json.dumps(dict(what=what, ask=ask)))
        new.rename(new.with_suffix(".json"))
        answer, until = self.shared / "answers" / f"{number}.json", time.monotonic() + 90
        while not answer.exists():
            if time.monotonic() > until:
                return 504, b'{"error":"the script did not answer"}'
            time.sleep(0.02)
        told = json.loads(answer.read_text())
        return told["status"], json.dumps(told["body"]).encode()


class Pipe(socketserver.BaseRequestHandler):
    """A way to the media server, which the app finds on its own computer."""

    def handle(self):
        with socket.create_connection((Proxy.front, MEDIA)) as there:
            back = threading.Thread(target=self.carry, args=(there, self.request), daemon=True)
            back.start()
            self.carry(self.request, there)
            back.join()

    @staticmethod
    def carry(one, other):
        with contextlib.suppress(OSError):
            while piece := one.recv(65536):
                other.sendall(piece)
        with contextlib.suppress(OSError):
            other.shutdown(socket.SHUT_WR)


def sound_server():
    """What alice says goes into `mouth`, and what alice hears comes out at `room`."""
    subprocess.run(["pulseaudio", "--start", "--exit-idle-time=-1", "--disallow-exit=1"], check=True)
    for place in ("mouth", "room"):
        subprocess.run(["pactl", "load-module", "module-null-sink", f"sink_name={place}", "rate=48000", "channels=1"], check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["pactl", "load-module", "module-remap-source", "master=mouth.monitor", "source_name=microphone"], check=True, stdout=subprocess.DEVNULL)


def inside(front, invite, size):
    """Runs the app, and ends with it."""
    Proxy.front = front
    shared = Proxy.shared
    socketserver.ThreadingTCPServer.allow_reuse_address = True
    for server in (ThreadingHTTPServer(("127.0.0.1", ORGANIZATION), Proxy), socketserver.ThreadingTCPServer(("127.0.0.1", MEDIA), Pipe)):
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, daemon=True).start()
    places = {name: shared / name for name in ("home", "config", "cache", "data", "state", "people", "tmp")}
    for place in places.values():
        place.mkdir()
    run = Path("/tmp/run")
    run.mkdir(mode=0o700, exist_ok=True)
    os.environ["XDG_RUNTIME_DIR"] = str(run)
    sound_server()
    settings, credentials = shared / "settings.json", shared / "credentials.json"
    settings.write_text("{}")
    credentials.write_text("{}")
    credentials.chmod(0o600)
    with socket.socket() as closed:
        closed.bind(("127.0.0.1", 0))
        env = dict(
            PATH=os.environ["PATH"], HOME=str(places["home"]), LANG="C.UTF-8", TZ="UTC", TMPDIR=str(places["tmp"]),
            XDG_RUNTIME_DIR=str(run), XDG_CONFIG_HOME=str(places["config"]), XDG_CACHE_HOME=str(places["cache"]),
            XDG_DATA_HOME=str(places["data"]), XDG_STATE_HOME=str(places["state"]),
            # There is no Host in this, as for somebody who only talks with people.
            CLARP_BASE_URL=f"http://127.0.0.1:{closed.getsockname()[1]}", CLARP_TOKEN="probe-token",
            CLARP_SETTINGS=str(settings), CLARP_CREDENTIALS_BACKEND="file", CLARP_CREDENTIALS_FILE=str(credentials),
            CLARP_PEOPLE=str(places["people"]), CLARP_AUDIO_OUTPUT="null", CLARP_AUDIO_INPUT="none",
            CLARP_TEST_NOTIFY_LOG=str(shared / "notify.log"), CLARP_TEST_OPEN_URL=str(shared / "urls"), CLARP_TEST_FOREGROUND="1",
            CLARP_TEST_CALL_SOUNDS=str(shared / "sounds.log"), CLARP_TEST_INVITE=invite,
            CLARP_TEST_ORGS=json.dumps(dict(alpha=dict(url=f"http://127.0.0.1:{ORGANIZATION}", log=str(shared / "alpha.log")))),
            CLARP_HEADLESS_SIZE=size, CLARP_LANGUAGE="en", CLARP_OUTAGE_GRACE_MS="300", RUST_BACKTRACE="1",
            CLARP_CHECK_PASS="calls_real", CLARP_CHECK_CALL_MEDIA="/call-media", CLARP_CALL_DRAWS="1",
            PULSE_SOURCE="microphone", PULSE_SINK="room")
        for name in ("SLINT_LIVE_PREVIEW", "CARGO_MANIFEST_DIR", "CLARP_TEST_UNREAD"):
            if name in os.environ:
                env[name] = os.environ[name]
        with open(shared / "app.log", "wb") as log:
            done = subprocess.run(
                ["dbus-run-session", "--config-file=/private-bus.conf", "--", "/app", "--check", "people", "--out", str(shared / "pictures")],
                env=env, stdout=log, stderr=subprocess.STDOUT, cwd="/tmp")
    return done.returncode


# ---- outside: the organization, and what the teammate does


def parted(name, number, images, work, certs, unread):
    """A sandbox whose containers have this name, made of images that have another one. `unread`: alice has said
    nothing about calls."""
    sys.path.insert(0, str(SIM))
    import sandbox

    class Parted(sandbox.Sandbox):
        def __init__(self):
            super().__init__(images, number, work, certs)
            self.name = f"{name}-{number}"
            for device in self.devices:
                device.container = f"{self.name}-{device.name}"

        def expect(self, status, device, method, path, body=None):
            if (method, path) == ("PUT", "/v1/me/transcription-consent"):
                if unread and device.person == "alice":
                    return {}
                # Whichever text that organization has.
                body = dict(body, text_version=device.ask("GET", path)[1]["current_text_version"])
            return super().expect(status, device, method, path, body)

    return sandbox, Parted()


class Teammate:
    """Does what the walk asks bob to do, and says what bob saw."""

    def __init__(self, sandbox, box, alice):
        self.sandbox, self.box, self.alice = sandbox, box, alice
        self.room, self.call_id, self.mark = box.dm(box.alice, box.bob), "", 0
        # The call in which something was said, and when each line began.
        self.spoken_in, self.began = "", {}
        self.lines = json.loads((sandbox.SPEECH / "speech.json").read_text())["lines"]

    def does(self, what, ask):
        bob = self.box.bob
        if what == "approve":
            # This computer is new, and another device of alice's says that it is alice's too.
            waiting = [one for one in self.box.alice.ask("GET", "/v1/me/devices")[1]["devices"] if one["kind"] == "app" and not one["approved"]]
            return [self.box.alice.ask("POST", f"/v1/me/devices/{one['device_id']}/approve", {})[0] for one in waiting]
        if what == "writes":
            sent = bob.ask("POST", f"/v1/rooms/{self.room}/messages", {"body": ask["text"], "client_message_id": f"bob-{time.time_ns()}"})
            if sent[0] != 201:
                raise ValueError(f"bob cannot write: {sent}")
            return sent[0]
        if what == "rings":
            # Somebody at this computer has just called.
            rang = bob.wait("ring", 15, self.mark)
            self.call_id, self.mark = rang["call_id"], bob.here()
            return rang
        if what == "calls":
            self.mark = bob.here()
            called = bob.tell("call", room_id=self.room, media=ask["media"])
            self.call_id = called["call_id"]
            return called
        if what in ("answer", "decline", "end", "cancel"):
            return bob.tell(what, call_id=self.call_id)
        if what == "consent":
            return bob.tell("consent", call_id=self.call_id, answer=ask["answer"])
        if what in ("mute", "camera"):
            return bob.tell(what, on=ask["on"])
        if what == "says":
            # Each says a line, and the other one is quiet meanwhile.
            self.spoken_in = self.call_id
            for line in ask["lines"]:
                self.began[line] = time.time_ns() // 1_000_000
                if line.startswith("bob"):
                    bob.tell("speak", line=line)
                    time.sleep(self.lines[line]["ms"] / 1000 + 1.6)
                else:
                    self.sandbox.docker("exec", "--user", f"{os.getuid()}:{os.getgid()}", self.alice, "env", "XDG_RUNTIME_DIR=/tmp/run", "HOME=/tmp",
                                        "paplay", "--device=mouth", f"/speech/{line}.flac")
                    time.sleep(1.6)
            return {line: self.lines[line]["text"] for line in ask["lines"]}
        if what == "measure":
            return bob.tell("measure")
        if what == "call":
            return bob.ask("GET", f"/v1/calls/{self.call_id}")[1]["call"]
        if what == "cut":
            # Nothing goes in or out of the app's computer, but for its own.
            began = self.meddle("iptables -I INPUT ! -i lo -j DROP; iptables -I OUTPUT ! -o lo -j DROP; date +%s%3N; "
                                f"sleep {ask['seconds']}; iptables -D INPUT 1; iptables -D OUTPUT 1")
            return int(began)
        if what == "drops":
            # The same where bob is.
            return bob.cut(ask["seconds"])
        raise ValueError(what)

    def meddle(self, command):
        return self.sandbox.docker("run", "--rm", "--network", f"container:{self.alice}", "--cap-add", "NET_ADMIN",
                                   f"{self.box.images}-stand-ins", "sh", "-euc", command)

    def was_written(self):
        """What the organization has of it, line by line, beside what was said."""
        status, text = self.box.bob.ask("GET", f"/v1/calls/{self.spoken_in}/transcript")
        if status != 200:
            return dict(status=status)
        names = {one.user_id: one.person for one in (self.box.alice, self.box.bob)}
        return dict(
            said=[[line, at - text["started_at"], self.lines[line]["ms"]] for line, at in self.began.items()],
            written=[[names.get(part["speaker"]), part["start_ms"], part["text"]] for part in text["segments"]],
            gaps=text["gaps"])

    def answer(self, shared, number):
        asked = json.loads((shared / "asks" / f"{number}.json").read_text())
        try:
            told = dict(status=200, body=self.does(asked["what"], asked["ask"]))
        except Exception as error:  # the walk says it
            told = dict(status=500, body=dict(error=f"{type(error).__name__}: {error}"))
        print(f"     bob: {asked['what']} {asked['ask']} -> {json.dumps(told['body'])[:300]}", flush=True)
        new = shared / "answers" / f"{number}.new"
        new.write_text(json.dumps(told))
        new.rename(new.with_suffix(".json"))


def code_for(box, person):
    """Another device of somebody who is in the organization already."""
    made = box.expect(201, box.dave, "POST", "/v1/invites", {"email": f"{person}@example.test", "display_name": person, "role": "member"})
    return made["code"]


def outside(args):
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="real-calls-", dir=args.work))
    sys.path.insert(0, str(SIM))
    from calls_pair import make_certs
    make_certs(work / "certs")
    sandbox, box = parted(args.name, args.number, args.images, work, work / "certs", args.unread)
    given = args.env + ["CLARP_TEST_UNREAD=1"] * args.unread
    shared = work / "shared"
    for name in ("", "asks", "answers", "pictures"):
        (shared / name).mkdir()
    alice, app = f"{box.name}-alice-desktop", None
    failed = True
    try:
        box.up()
        org_id = box.ask("GET", "/healthz")[1]["org_id"]
        invite = f"http://127.0.0.1:{ORGANIZATION}/join#org_id={org_id}&code={code_for(box, 'alice')}"
        mounts = [f"{args.app}:/app:ro", f"{args.media}:/call-media:ro", f"{__file__}:/real_calls.py:ro", f"{shared}:/shared",
                  f"{ROOT / 'tests/private-bus.conf'}:/private-bus.conf:ro", f"{sandbox.SPEECH}:/speech:ro",
                  *(f"{place}:{place}:ro" for place in args.mount)]
        app = subprocess.Popen(
            ["docker", "run", "--rm", "--name", alice, "--network", f"{box.name}_alice", "--user", f"{os.getuid()}:{os.getgid()}", "--env", "HOME=/tmp",
             *(part for mount in mounts for part in ("--volume", mount)), *(part for one in given for part in ("--env", one)),
             args.tools, "sh", "-c", 'while ! [ -e /shared/go ]; do sleep 0.05; done; exec python3 /real_calls.py inside "$@"', "-",
             f"{box.net}.{sandbox.NETWORKS['alice'] + sandbox.FRONT}", invite, args.size],
            stdout=subprocess.DEVNULL)
        teammate = Teammate(sandbox, box, alice)
        until = time.monotonic() + 30
        while "true" not in sandbox.docker("inspect", "--format", "{{.State.Running}}", alice, may_fail=True):
            assert time.monotonic() < until, "the app's computer did not start"
            time.sleep(0.1)
        # Sound and pictures go to the address that the media server gives.
        teammate.meddle(f"ip route replace {box.front} via {box.net}.{sandbox.NETWORKS['alice'] + sandbox.FRONT}")
        (shared / "go").touch()
        number, until = 1, time.monotonic() + args.seconds
        while app.poll() is None and time.monotonic() < until:
            if (shared / "asks" / f"{number}.json").exists():
                teammate.answer(shared, number)
                number += 1
            time.sleep(0.02)
        log = (shared / "app.log").read_text(errors="replace")
        (out / "calls_real.log").write_text(log)
        print("\n".join(line for line in log.splitlines() if line.startswith(("ok", "FAIL", "     ", "stuck", "E2E_"))))
        if teammate.spoken_in:
            for what, lines in teammate.was_written().items():
                print(f"     {what}:", *(lines if isinstance(lines, list) else [lines]), sep="\n       ")
        for name, text in box.logs().items():
            (out / f"{name}.log").write_text(text)
        failed = app.poll() != 0 or "E2E_PASS" not in log
        # The sign-in, a way into a call, and the code of an invitation are secrets.
        for secret in ("pod_at_", "pod_rt_", "eyJ", invite.rpartition("=")[2]):
            fine = secret not in log
            failed |= not fine
            print("ok  " if fine else "FAIL", f"{secret[:7]}… is not in what the app wrote out")
        for picture in (shared / "pictures").glob("*.png"):
            shutil.copy(picture, out)
    finally:
        if app and app.poll() is None:
            sandbox.docker("kill", alice, may_fail=True)
        if not args.keep:
            box.down()
            shutil.rmtree(work, ignore_errors=True)
    print("REAL_CALLS_FAIL" if failed else "REAL_CALLS_PASS")
    return int(failed)


def main():
    if sys.argv[1:2] == ["inside"]:
        return inside(*sys.argv[2:])
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=Path)
    for name in ("--app", "--media", "--images", "--tools"):
        parser.add_argument(name, required=True)
    parser.add_argument("--mount", action="append", default=[])
    parser.add_argument("--env", action="append", default=[], help="NAME=VALUE for the app, as often as needed")
    parser.add_argument("--name", default="pod-real-calls", help="what the names of its containers begin with")
    parser.add_argument("--number", type=int, default=91, help="its networks are 10.213.NUMBER.0/24")
    parser.add_argument("--size", default="1280x800")
    parser.add_argument("--seconds", type=int, default=420, help="how long all of it may take")
    parser.add_argument("--work", type=Path, default=Path("/var/tmp"))
    parser.add_argument("--unread", action="store_true", help="alice has not read the organization's text about calls")
    parser.add_argument("--keep", action="store_true", help="leaves the servers running, to look at them")
    return outside(parser.parse_args())


if __name__ == "__main__":
    sys.exit(main())
