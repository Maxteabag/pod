#!/usr/bin/env python3
"""A browser handoff from end to end, with a real Host and a real browser.

A page on this machine lets through only a person who moves the mouse to a box and clicks it. An
agent has that page open in Chromium on a private display and cannot get past it. It hands the
browser over; the owner, who knows nothing but the Host's address and their own token, sees the
page, drags its slider to the end, finds the box in the picture, moves to it and clicks, and says
they are done. Then the agent reads VERIFIED and the page's session cookie from the browser it had open all along.

    server-rs/tools/browser-handoff-e2e/run.py --host-binary server-rs/dist/clarp-host --out DIR

It needs Chromium and a private display with a VNC server, one of:

    --vnc wayvnc    a headless sway of its own, shown by wayvnc (what is used where both are there)
    --vnc x11vnc    Xvfb, shown by x11vnc
    --vnc builtin   Xvfb, shown by the small RFB server below, which reads Xvfb's own framebuffer
                    and hands input to the display with the XTest extension

Everything runs on loopback,
in a folder of its own that is removed at the end. Standard library only. Exits 0 when every step
held; DIR gets what the owner saw, before and after, and report.json.
"""

import argparse
import base64
import ctypes
import ctypes.util
import hashlib
import http.server
import json
import mmap
import os
import secrets
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
WIDTH, HEIGHT = 1280, 800
MARK = (0xD6, 0x00, 0x6E)  # page.html's #tick
HANDLE = (0x0A, 0x58, 0xD0)  # and its #handle
steps = []


def step(name, held, detail=""):
    steps.append({"step": name, "held": bool(held), "detail": str(detail)})
    print(f"{'ok  ' if held else 'FAIL'} {name}{f': {detail}' if detail != '' else ''}", flush=True)
    if not held:
        raise SystemExit(1)


def until(what, look, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        found = look()
        if found:
            return found
        time.sleep(0.05)
    raise SystemExit(f"FAIL waited {seconds} s for {what}")


# ---- the page


class Page(http.server.BaseHTTPRequestHandler):
    challenges, sessions = set(), set()

    def log_message(self, *_):
        pass

    def answer(self, body, kind="application/json", cookie=""):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        if cookie:
            self.send_header("Set-Cookie", f"local_session={cookie}; HttpOnly; SameSite=Strict; Path=/")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/":
            challenge = secrets.token_hex(16)
            self.challenges.add(challenge)
            page = (HERE / "page.html").read_text().replace("@CHALLENGE@", challenge)
            self.answer(page.encode(), "text/html; charset=utf-8")
        else:
            held = (self.headers.get("Cookie") or "").removeprefix("local_session=")
            state = "VERIFIED" if held in self.sessions else "NOT VERIFIED"
            self.answer(json.dumps({"state": state}).encode())

    def do_POST(self):
        said = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))))
        path = said.get("path") or []
        travelled = sum(abs(a[0] - b[0]) + abs(a[1] - b[1]) for a, b in zip(path, path[1:]))
        fresh = said.get("challenge") in self.challenges
        if fresh and len({tuple(spot) for spot in path}) >= 5 and travelled >= 100:
            self.challenges.discard(said["challenge"])
            cookie = secrets.token_hex(16)
            self.sessions.add(cookie)
            return self.answer(b'{"state": "VERIFIED"}', cookie=cookie)
        self.answer(b'{"state": "NOT VERIFIED"}')


# ---- the private display's VNC server, where there is no x11vnc


class Display:
    """Xvfb's framebuffer file, and input through XTest."""

    def __init__(self, name, folder):
        self.x11 = ctypes.CDLL(ctypes.util.find_library("X11"))
        self.xtst = ctypes.CDLL(ctypes.util.find_library("Xtst"))
        self.x11.XOpenDisplay.restype = ctypes.c_void_p
        self.connection = ctypes.c_void_p(self.x11.XOpenDisplay(name.encode()))
        if not self.connection.value:
            raise SystemExit(f"FAIL no X display {name}")
        with open(folder / "Xvfb_screen0", "rb") as file:
            self.memory = mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ)
        head = struct.unpack(">25I", self.memory[:100])
        self.offset = head[0] + head[19] * 12
        self.width, self.height, self.line = head[4], head[5], head[12]
        assert head[11] == 32 and head[7] == 0, "a 32 bit little-endian screen"
        self.buttons, self.lock = 0, threading.Lock()

    def pixels(self):
        """Blue, green, red and a spare byte for each pixel."""
        whole = self.memory[self.offset : self.offset + self.line * self.height]
        if self.line == self.width * 4:
            return whole
        return b"".join(whole[y * self.line :][: self.width * 4] for y in range(self.height))

    def pointer(self, mask, x, y):
        with self.lock:
            self.xtst.XTestFakeMotionEvent(self.connection, -1, x, y, ctypes.c_ulong(0))
            for button in range(1, 8):
                bit = 1 << (button - 1)
                if (mask ^ self.buttons) & bit:
                    self.xtst.XTestFakeButtonEvent(self.connection, button, bool(mask & bit), ctypes.c_ulong(0))
            self.buttons = mask
            self.x11.XFlush(self.connection)

    def key(self, down, symbol):
        with self.lock:
            code = self.x11.XKeysymToKeycode(self.connection, ctypes.c_ulong(symbol))
            if code:
                self.xtst.XTestFakeKeyEvent(self.connection, code, bool(down), ctypes.c_ulong(0))
                self.x11.XFlush(self.connection)


def whole(sock, count):
    got = b""
    while len(got) < count:
        piece = sock.recv(count - len(got))
        if not piece:
            raise ConnectionError("closed")
        got += piece
    return got


def serve_screen(display, sock):
    """RFB 3.8 to one viewer: no password, raw pixels in the order red, green, blue, spare or as
    the display has them."""
    try:
        sock.sendall(b"RFB 003.008\n")
        whole(sock, 12)
        sock.sendall(b"\x01\x01")
        whole(sock, 1)
        sock.sendall(struct.pack(">I", 0))
        whole(sock, 1)
        native = struct.pack(">BBBBHHHBBB3x", 32, 24, 0, 1, 255, 255, 255, 16, 8, 0)
        sock.sendall(struct.pack(">HH", display.width, display.height) + native + struct.pack(">I", 7) + b"private")
        red_first, sent = False, None
        while True:
            kind = whole(sock, 1)[0]
            if kind == 0:
                red_first = whole(sock, 19)[3:][10] == 0
            elif kind == 2:
                whole(sock, struct.unpack(">xH", whole(sock, 3))[0] * 4)
            elif kind == 3:
                incremental = whole(sock, 9)[0]
                pixels = display.pixels()
                while incremental and pixels == sent:
                    # Still the same: wait, but not while the viewer says something.
                    sock.settimeout(0.05)
                    try:
                        if sock.recv(1, socket.MSG_PEEK) == b"":
                            return
                        break
                    except TimeoutError:
                        pixels = display.pixels()
                    finally:
                        sock.settimeout(None)
                sent = pixels
                if red_first:
                    pixels = bytearray(pixels)
                    pixels[0::4], pixels[2::4] = pixels[2::4], pixels[0::4]
                sock.sendall(struct.pack(">BxHHHHHi", 0, 1, 0, 0, display.width, display.height, 0) + pixels)
            elif kind == 4:
                down, symbol = struct.unpack(">BxxI", whole(sock, 7))
                display.key(down, symbol)
            elif kind == 5:
                display.pointer(*struct.unpack(">BHH", whole(sock, 5)))
            elif kind == 6:
                whole(sock, struct.unpack(">3xI", whole(sock, 7))[0])
            else:
                return
    except (ConnectionError, OSError):
        pass
    finally:
        sock.close()


# ---- a WebSocket, for the owner's view and for the agent's own hold on its browser


class Refused(Exception):
    pass


class Socket:
    def __init__(self, address, path, headers=()):
        host, port = address.rsplit(":", 1)
        self.sock = socket.create_connection((host, int(port)), 10)
        key = base64.b64encode(secrets.token_bytes(16)).decode()
        lines = [f"GET {path} HTTP/1.1", f"Host: {address}", "Upgrade: websocket", "Connection: Upgrade",
                 f"Sec-WebSocket-Key: {key}", "Sec-WebSocket-Version: 13", *headers]
        self.sock.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            head += whole(self.sock, 1)
        status = int(head.split()[1])
        if status != 101:
            self.sock.close()
            raise Refused(status)
        self.held, self.closed = b"", None

    def send(self, data, kind=2):
        mask, size = secrets.token_bytes(4), len(data)
        head = bytes([0x80 | kind]) + (bytes([0x80 | size]) if size < 126 else
                                       b"\xfe" + struct.pack(">H", size) if size < 65536 else
                                       b"\xff" + struct.pack(">Q", size))
        self.sock.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def frame(self):
        while True:
            first, size = whole(self.sock, 2)
            if size == 126:
                size = struct.unpack(">H", whole(self.sock, 2))[0]
            elif size == 127:
                size = struct.unpack(">Q", whole(self.sock, 8))[0]
            data = whole(self.sock, size)
            if first & 15 == 8:
                self.closed = struct.unpack(">H", data[:2])[0] if data else 1005
                raise ConnectionError(f"closed with {self.closed}")
            if first & 15 == 9:
                self.send(data, 10)
            elif first & 15 != 10:
                return data

    def take(self, count):
        while len(self.held) < count:
            self.held += self.frame()
        taken, self.held = self.held[:count], self.held[count:]
        return taken


class Owner:
    """Sees and works the browser through the Host's socket, and through nothing else."""

    def __init__(self, sock):
        self.sock = sock
        assert sock.take(12).startswith(b"RFB 003.")
        sock.send(b"RFB 003.008\n")
        assert 1 in sock.take(sock.take(1)[0]), "a screen without a password"
        sock.send(b"\x01")
        assert sock.take(4) == bytes(4)
        sock.send(b"\x01")
        self.width, self.height = struct.unpack(">HH", sock.take(4))
        sock.take(16)
        sock.take(struct.unpack(">I", sock.take(4))[0])
        sock.send(struct.pack(">BxxxBBBBHHHBBB3x", 0, 32, 24, 0, 1, 255, 255, 255, 0, 8, 16))
        sock.send(struct.pack(">BxHi", 2, 1, 0))
        self.pixels = bytearray(self.width * self.height * 4)
        self.look(incremental=False)

    def look(self, incremental=True):
        self.sock.send(struct.pack(">BBHHHH", 3, incremental, 0, 0, self.width, self.height))
        while (kind := self.sock.take(1)[0]) != 0:
            if kind == 3:
                self.sock.take(struct.unpack(">3xI", self.sock.take(7))[0])
            else:
                assert kind == 2, f"message {kind}"
        for _ in range(struct.unpack(">xH", self.sock.take(3))[0]):
            x, y, width, height, encoding = struct.unpack(">HHHHi", self.sock.take(12))
            assert encoding == 0
            data = self.sock.take(width * height * 4)
            for row in range(height):
                at = ((y + row) * self.width + x) * 4
                self.pixels[at : at + width * 4] = data[row * width * 4 : (row + 1) * width * 4]

    def marked(self, colour):
        """The middle of what is painted in this colour."""
        spots = [i // 4 for i in range(0, len(self.pixels), 4) if tuple(self.pixels[i : i + 3]) == colour]
        if len(spots) < 200:
            return None
        across, down = [i % self.width for i in spots], [i // self.width for i in spots]
        return (min(across) + max(across)) // 2, (min(down) + max(down)) // 2

    def point(self, x, y, buttons=0):
        self.sock.send(struct.pack(">BBHH", 5, buttons, x, y))

    def click(self, x, y):
        for part in range(1, 31):
            self.point(40 + (x - 40) * part // 30, 700 + (y - 700) * part // 30)
            time.sleep(0.01)
        self.point(x, y, 1)
        time.sleep(0.05)
        self.point(x, y, 0)

    def drag(self, x, y, to):
        """A finger on a phone: no pointer before it, then the button held in every move."""
        self.point(x, y)
        self.point(x, y, 1)
        for part in range(1, 31):
            self.point(x + (to - x) * part // 30, y + part % 3, 1)
            time.sleep(0.01)
        self.point(to, y, 0)

    def picture(self, path):
        rows = b"".join(
            b"\0" + bytes(v for i in range(y * self.width * 4, (y + 1) * self.width * 4, 4) for v in self.pixels[i : i + 3])
            for y in range(self.height))
        chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
        head = struct.pack(">IIBBBBB", self.width, self.height, 8, 2, 0, 0, 0)
        path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))


class Agent:
    """The agent's hold on its browser. It reads; it sends the page no input."""

    def __init__(self, port):
        self.address = f"127.0.0.1:{port}"
        pages = json.load(urllib.request.urlopen(f"http://{self.address}/json/list", timeout=10))
        self.page = next(page for page in pages if page["type"] == "page")
        self.sock = Socket(self.address, "/" + self.page["webSocketDebuggerUrl"].split("/", 3)[3])
        self.count = 0

    def ask(self, method, **params):
        self.count += 1
        self.sock.send(json.dumps({"id": self.count, "method": method, "params": params}).encode(), 1)
        while True:
            said = json.loads(self.sock.frame())
            if said.get("id") == self.count:
                return said["result"]

    def state(self):
        look = "document.getElementById('state')?.textContent"
        return self.ask("Runtime.evaluate", expression=look)["result"].get("value")

    def slid(self):
        look = "document.getElementById('handle').dataset.slid + ' ' + document.getElementById('handle').style.left"
        return self.ask("Runtime.evaluate", expression=look)["result"].get("value")

    def cookie(self):
        cookies = self.ask("Network.getCookies")["cookies"]
        return next((cookie for cookie in cookies if cookie["name"] == "local_session"), None)


# ---- the run


def ask(address, token, method, path, body=None):
    request = urllib.request.Request(f"http://{address}{path}", method=method,
                                     data=None if body is None else json.dumps(body).encode(),
                                     headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(request, timeout=20) as answer:
            return answer.status, json.load(answer)
    except urllib.error.HTTPError as refused:
        return refused.code, json.loads(refused.read() or b"null")


def refused(address, path, headers=()):
    try:
        Socket(address, path, headers).sock.close()
        return 101
    except Refused as why:
        return why.args[0]


def run(options, root, started):
    def start(command, **more):
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL, **more)
        started.append(process)
        return process

    plain = {"PATH": os.environ["PATH"], "HOME": str(root / "home"), "LANG": "C.UTF-8"}
    for folder in ["home", "screen", "profile", "data", "run", "work"]:
        (root / folder).mkdir()

    page = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
    threading.Thread(target=page.serve_forever, daemon=True).start()

    # The agent's private browser: an offscreen display nobody sees. Nothing of the display this is
    # started from is in `plain`.
    if options.vnc == "wayvnc":
        runtime = root / "rt"
        runtime.mkdir(mode=0o700)
        (root / "sway.conf").write_text(
            f"output HEADLESS-1 resolution {WIDTH}x{HEIGHT}\ndefault_border none\nxwayland disable\n")
        shown = {"XDG_RUNTIME_DIR": str(runtime)}
        start(["sway", "-c", str(root / "sway.conf")], stdout=subprocess.DEVNULL, stderr=open(root / "sway.log", "wb"),
              env={**plain, **shown, "WLR_BACKENDS": "headless", "WLR_LIBINPUT_NO_DEVICES": "1", "WLR_RENDERER": "pixman"})
        sockets = lambda: [p.name for p in runtime.glob("wayland-*") if not p.name.endswith(".lock")]
        shown["WAYLAND_DISPLAY"] = until("the private compositor", sockets)[0]
        platform = "wayland"
    else:
        reading, writing = os.pipe()
        start(["Xvfb", "-displayfd", str(writing), "-screen", "0", f"{WIDTH}x{HEIGHT}x24", "-nolisten", "tcp",
               "-fbdir", str(root / "screen")], env=plain, pass_fds=[writing], stderr=subprocess.DEVNULL)
        os.close(writing)
        with os.fdopen(reading) as said:
            display = ":" + said.readline().strip()
        shown, platform = {"DISPLAY": display}, "x11"
    browser = start([options.chromium, f"--user-data-dir={root / 'profile'}", f"--ozone-platform={platform}",
                     "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-gpu",
                     "--password-store=basic", "--window-position=0,0", f"--window-size={WIDTH},{HEIGHT}",
                     f"--app=http://127.0.0.1:{page.server_port}/"],
                    env={**plain, **shown}, stdout=subprocess.DEVNULL, stderr=open(root / "browser.log", "wb"))
    port_file = root / "profile/DevToolsActivePort"
    port = until("the browser", lambda: port_file.exists() and port_file.read_text().split("\n")[0], 40)
    agent = Agent(port)
    until("the page", lambda: agent.state())
    step("the agent stands at the page", agent.state() == "NOT VERIFIED" and agent.cookie() is None, agent.state())
    agent.ask("Runtime.evaluate", expression="document.getElementById('box').click()")
    step("a scripted click does not get past it", agent.state() == "NOT VERIFIED", agent.state())

    if options.vnc != "builtin":
        with socket.socket() as free:
            free.bind(("127.0.0.1", 0))
            vnc_port = free.getsockname()[1]

    def show():
        """Starts the display's VNC server, as an agent does."""
        if options.vnc == "wayvnc":
            return start(["wayvnc", "127.0.0.1", str(vnc_port)], env={**plain, **shown}, stdout=subprocess.DEVNULL,
                         stderr=open(root / "vnc.log", "ab"))
        return start(["x11vnc", "-display", display, "-localhost", "-rfbport", str(vnc_port), "-nopw", "-forever", "-shared",
               "-quiet", "-noipv6"], env=plain, stdout=subprocess.DEVNULL, stderr=open(root / "vnc.log", "ab"))

    if options.vnc != "builtin":
        server = show()
    else:
        listener, screen = socket.create_server(("127.0.0.1", 0)), Display(display, root / "screen")
        vnc_port = listener.getsockname()[1]

        def serve():
            while True:
                viewer, _ = listener.accept()
                threading.Thread(target=serve_screen, args=(screen, viewer), daemon=True).start()

        threading.Thread(target=serve, daemon=True).start()

    def listening():
        with socket.socket() as knock:
            return knock.connect_ex(("127.0.0.1", vnc_port)) == 0

    until("the display's VNC server", listening)

    # A Host of its own: its data, its token, no peers, no relay, no owner's configuration.
    token = secrets.token_hex(24)
    agent_token = hashlib.sha256(f"clarp-host: the token of an agent's own tools\0{token}".encode()).hexdigest()
    host = start([options.host_binary, "--data", str(root / "data"), "--run", str(root / "run"), "--cwd",
                  str(root / "work"), "--listen", "127.0.0.1:0", "--launcher", "direct"],
                 env={**plain, "CLARP_HOST_TOKEN": token}, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    address, log = None, []
    for line in host.stderr:
        log.append(line)
        if line.startswith("clarp-host listens on "):
            address = line.split()[-1]
            break
    step("a Host of its own runs", address, address or "".join(log))
    keeping = open(root / "host.log", "w")
    threading.Thread(target=lambda: [keeping.write(line) for line in host.stderr], daemon=True).start()
    step("which knows no other Host", ask(address, token, "GET", "/peers") == (200, []))
    _, info = ask(address, token, "GET", "/server-info")
    step("and offers browser handoffs", info["contract"]["features"].get("browser_handoff") == 335)
    _, made = ask(address, token, "POST", "/agents", {"name": "Echo", "backend": "scripted"})
    session = made["session"]

    status, handoff = ask(address, agent_token, "POST", "/browser-handoffs", {
        "session": session, "title": "Local Human Verification",
        "reason": "The page wants a person to tick the box.", "vnc_port": vnc_port, "expires_in_secs": 120})
    step("the agent hands its browser over", status == 201, handoff.get("handoff_id", handoff))
    path, one = handoff["ws_path"], f"/browser-handoffs/{handoff['handoff_id']}"

    def told(words=""):
        turns = ask(address, token, "GET", f"/log?session={session}&limit=50")[1]["turns"]
        said = [json.dumps(turn) for turn in turns if turn.get("role") == "user"]
        return [turn for turn in said if handoff["handoff_id"] in turn and words in turn]

    bearer = lambda who: [f"Authorization: Bearer {who}"]
    step("an agent may not look through the Host", refused(address, path, bearer(agent_token)) == 403)
    step("nor say that the owner is done", ask(address, agent_token, "POST", one + "/done", {})[0] == 403)
    step("nor may a stranger look", refused(address, path) == 401)

    if options.vnc != "builtin":
        # The owner comes and the browser's VNC server is dead: they are told what is wrong, the
        # agent is told to bring it back, and the card they have goes on working.
        server.terminate()
        server.wait(10)
        early = Socket(address, path, bearer(token))
        try:
            early.frame()
        except ConnectionError:
            pass
        step("a browser that is gone is said to be gone", early.closed == 4502, f"code {early.closed}")
        status, why = ask(address, token, "POST", one + "/ticket", {})
        step("with the ticket too", (status, why.get("code")) == (502, "browser_closed"))
        until("the agent to be told", told)
        step("and its agent is told, once", len(told()) == 1)
        server = show()
        until("the display's VNC server again", listening)

    _, ticket = ask(address, token, "POST", one + "/ticket", {})
    owner = Owner(Socket(address, f"{path}?ticket={ticket['ticket']}"))
    step("the owner sees the browser with a ticket", (owner.width, owner.height) == (WIDTH, HEIGHT),
         f"{owner.width} by {owner.height}")
    step("which opens it once", refused(address, f"{path}?ticket={ticket['ticket']}") == 401)
    second = Owner(Socket(address, path, bearer(token)))
    owner.picture(options.out / "owner-sees-not-verified.png")
    x, y = owner.marked(HANDLE)
    owner.click(x, y)
    time.sleep(0.3)
    step("a click does not move the slider", agent.slid() == "no 0px", agent.slid())
    owner.drag(x, y, x + 200)
    time.sleep(0.3)
    step("a slider let go halfway goes back", agent.slid() == "no 0px", agent.slid())
    owner.drag(x, y, WIDTH - 1)
    until("the slider to stand at its end", lambda: agent.slid().startswith("yes"))
    step("the owner drags the slider to its end", True, agent.slid())
    box = owner.marked(MARK)
    step("the owner finds the box in the picture", box, box)
    owner.click(*box)
    until("the page to let the owner through", lambda: agent.state() == "VERIFIED")

    def verified():
        owner.look()
        return owner.marked(MARK) is None

    until("the owner to see it", verified)
    # Its colour fades from one state to the other: the last picture is the one that stays.
    time.sleep(0.3)
    owner.look(incremental=False)
    owner.picture(options.out / "owner-sees-verified.png")
    step("the click went through and the owner sees it", True)

    asked = time.monotonic()
    status, ended = ask(address, token, "POST", one + "/done", {})
    step("the owner is done", (status, ended["status"]) == (200, "done"))
    for view, name in [(owner, "the owner's view"), (second, "a second view")]:
        view.sock.sock.settimeout(5)
        try:
            while True:
                view.look()
        except (ConnectionError, OSError):
            pass
        step(f"{name} was closed by the Host", view.sock.closed == 1000,
             f"code {view.sock.closed} after {(time.monotonic() - asked) * 1000:.0f} ms")
    step("and cannot be opened again", refused(address, path, bearer(token)) == 410)
    step("nor with a new ticket", ask(address, token, "POST", one + "/ticket", {})[0] == 410)

    status, read = ask(address, agent_token, "GET", one)
    step("the agent reads that the owner is done", (status, read["status"]) == (200, "done"))
    _, cards = ask(address, token, "GET", f"/artifacts?session={session}")
    card = next(card for card in cards["artifacts"] if card["artifact_id"] == handoff["artifact_id"])
    step("so does the card in the chat", (card["status"], card["payload"]["status"]) == ("completed", "done"))

    until("the agent to be told", lambda: told("pressed Done"))
    step("and the agent was woken with it", len(told("pressed Done")) == 1)

    cookie = agent.cookie()
    step("the agent's own browser, the same one, is past the page", agent.state() == "VERIFIED" and browser.poll() is None,
         f"{agent.state()}, page {agent.page['id']}")
    step("with the session cookie the page gave it", cookie and cookie["value"] in Page.sessions and cookie["httpOnly"])
    look = "fetch('/status').then(r => r.json()).then(r => r.state)"
    said = agent.ask("Runtime.evaluate", expression=look, awaitPromise=True)["result"]["value"]
    step("and the page's server knows it", said == "VERIFIED", said)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--host-binary", required=True, type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--vnc", choices=["auto", "wayvnc", "x11vnc", "builtin"], default="auto")
    parser.add_argument("--chromium", default=next(
        (path for path in ["/usr/lib/chromium/chromium", *map(shutil.which, ["chromium", "google-chrome"])]
         if path and os.path.exists(path)), None))
    options = parser.parse_args()
    if options.vnc == "auto":
        options.vnc = ("wayvnc" if shutil.which("wayvnc") and shutil.which("sway") else
                       "x11vnc" if shutil.which("x11vnc") else "builtin")
    needs = {"wayvnc": ["sway", "wayvnc"], "x11vnc": ["Xvfb", "x11vnc"], "builtin": ["Xvfb"]}[options.vnc]
    if not options.chromium or not all(map(shutil.which, needs)):
        raise SystemExit(f"this needs Chromium and {' and '.join(needs)}")
    print(f"browser {options.chromium}, VNC server {options.vnc}")
    options.out.mkdir(parents=True, exist_ok=True)
    root, started, held = Path(tempfile.mkdtemp(prefix="browser-handoff-", dir="/var/tmp")), [], False
    try:
        run(options, root, started)
        held = True
    finally:
        for process in reversed(started):
            process.send_signal(signal.SIGTERM)
            try:
                process.wait(10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        report = {"held": held, "vnc": options.vnc, "steps": steps}
        (options.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        if not held:
            for name in ["sway.log", "browser.log", "vnc.log", "host.log"]:
                if (root / name).exists():
                    print(f"--- {name}\n" + (root / name).read_text(errors="replace")[-2000:], file=sys.stderr)
        shutil.rmtree(root, ignore_errors=True)
    print(f"{len(steps)} steps held")


if __name__ == "__main__":
    main()
