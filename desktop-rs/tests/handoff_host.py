"""A Host whose agent hands over its browser: `browser_handoff` cards, and the
browser itself as RFB over the Host's WebSocket. Its two pictures are what a real
browser showed (server-rs/tools/browser-handoff-e2e): the page that asks for a
person, and the page after the click in its box."""
import base64
import hashlib
import json
import struct
import threading
import time
import zlib
from pathlib import Path
from urllib.parse import unquote, urlparse

import fake_host as host

FRAMES = Path(__file__).resolve().parent / "fixtures/browser-handoff"
MARK = bytes((0xD6, 0x00, 0x6E))
ZRLE, TILE = 16, 64
NEAR = 24
looks = {}  # handoff id -> the open Look objects
looks_lock = threading.Lock()
gone = set()  # the handoffs whose browser has closed


def picture(name):
    """(width, height, rows of RGB) of an 8-bit RGB PNG whose rows have no filter."""
    data = (FRAMES / name).read_bytes()
    at, packed, size = 8, b"", (0, 0)
    while at < len(data):
        length, kind = struct.unpack(">I4s", data[at:at + 8])
        body = data[at + 8:at + 8 + length]
        if kind == b"IHDR":
            size = struct.unpack(">II", body[:8])
            assert body[8:13] == bytes((8, 2, 0, 0, 0)), "not a plain RGB PNG"
        elif kind == b"IDAT":
            packed += body
        at += length + 12
    raw, stride = zlib.decompress(packed), size[0] * 3 + 1
    rows = [raw[y * stride:(y + 1) * stride] for y in range(size[1])]
    assert all(row[0] == 0 for row in rows), "a filtered row"
    return size[0], size[1], [row[1:] for row in rows]


def mark_of(rows):
    """The middle of the box the page asks to have clicked."""
    spots = []
    for y, row in enumerate(rows):
        x = row.find(MARK)
        while x >= 0:
            if x % 3 == 0:
                spots.append((x // 3, y))
                x += 2
            x = row.find(MARK, x + 1)
    return sum(x for x, _ in spots) // len(spots), sum(y for _, y in spots) // len(spots)


class Look:
    """One owner looking at the browser."""

    def __init__(self, handler, handoff):
        self.handler, self.handoff = handler, handoff
        self.sending = threading.Lock()
        self.held = b""
        self.zlib = zlib.compressobj(1)
        self.verified = False
        self.asked, self.drawn = False, None

    def frame(self, opcode, data):
        with self.sending:
            self.handler.wfile.write(host.ws_frame(opcode, data))

    def end(self):
        """As the Host ends every look when the handoff is over."""
        try:
            self.frame(0x8, struct.pack(">H", 1000))
        except OSError:
            pass

    def take(self, count):
        while len(self.held) < count:
            read = host.ws_read(self.handler.rfile)
            if read is None or read[0] == 0x8:
                raise EOFError
            if read[0] == 0x2:
                self.held += read[1]
        taken, self.held = self.held[:count], self.held[count:]
        return taken

    def draw(self):
        """The whole picture, once it was asked for and is not the one last sent."""
        if not self.asked or self.drawn == self.verified:
            return
        self.asked, self.drawn = False, self.verified
        width, height, rows = PICTURES[self.verified]
        tiles = []
        for top in range(0, height, TILE):
            for left in range(0, width, TILE):
                tiles.append(b"\0")
                tiles.extend(row[left * 3:min(left + TILE, width) * 3] for row in rows[top:top + TILE])
        packed = self.zlib.compress(b"".join(tiles)) + self.zlib.flush(zlib.Z_SYNC_FLUSH)
        head = struct.pack(">BxH", 0, 1) + struct.pack(">HHHHi", 0, 0, width, height, ZRLE)
        self.frame(0x2, head + struct.pack(">I", len(packed)) + packed)

    def serve(self):
        self.frame(0x2, b"RFB 003.008\n")
        assert self.take(12) == b"RFB 003.008\n"
        self.frame(0x2, b"\x01\x01")
        assert self.take(1) == b"\x01"
        self.frame(0x2, b"\0\0\0\0")
        self.take(1)
        width, height, _ = PICTURES[False]
        pixels = struct.pack(">BBBBHHHBBB3x", 32, 24, 0, 1, 255, 255, 255, 16, 8, 0)
        self.frame(0x2, struct.pack(">HH", width, height) + pixels + struct.pack(">I", 7) + b"private")
        note = {"method": "RFB", "path": self.handoff}
        while True:
            kind = self.take(1)[0]
            if kind == 0:
                body = self.take(19)
                assert body[3:16] == struct.pack(">BBBBHHHBBB", 32, 24, 0, 1, 255, 255, 255, 0, 8, 16), body
            elif kind == 2:
                count = struct.unpack(">xH", self.take(3))[0]
                wanted = struct.unpack(f">{count}i", self.take(4 * count))
                host.record({**note, "encodings": wanted})
            elif kind == 3:
                if not self.take(9)[0]:
                    self.drawn = None
                self.asked = True
                self.draw()
            elif kind == 4:
                down, symbol = struct.unpack(">BxxI", self.take(7))
                host.record({**note, "key": symbol, "down": bool(down)})
            elif kind == 5:
                buttons, x, y = struct.unpack(">BHH", self.take(5))
                host.record({**note, "x": x, "y": y, "buttons": buttons})
                if buttons & 1 and abs(x - BOX[0]) < NEAR and abs(y - BOX[1]) < NEAR:
                    self.verified = True
                    self.draw()
            elif kind == 6:
                self.take(struct.unpack(">3xI", self.take(7))[0])
            else:
                raise AssertionError(f"message {kind}")


def end(handoff, status):
    """The handoff is over: its card says how, and nobody sees the browser any more."""
    with host.state_lock:
        row = next((a for a in host.artifacts if a.get("handoff_id") == handoff), None)
        if row is None or row["status"] != "active":
            return row
        row["status"] = {"done": "completed"}.get(status, status)
        row["updated_at"] += 1
    with looks_lock:
        open_looks = list(looks.get(handoff, ()))
    for look in open_looks:
        look.end()
    host.announce([row["artifact_id"]], row["session"])
    return row


def about(row):
    status = {"completed": "done"}.get(row["status"], row["status"])
    return {**{key: row[key] for key in ("handoff_id", "artifact_id", "session", "title", "reason", "expires_at_ms", "ws_path")},
            "status": status, "created_at_ms": row["created_at"], "resolved_at_ms": row["updated_at"]}


class HandoffHandler(host.Handler):
    def do_GET(self):
        path = urlparse(self.path).path
        if not (path.startswith("/browser-handoffs/") and path.endswith("/ws")):
            return super().do_GET()
        if not self.authorized():
            return self.reply(401, {"error": "unauthorized"})
        handoff = unquote(path.split("/")[2])
        with host.state_lock:
            row = next((a for a in host.artifacts if a.get("handoff_id") == handoff), None)
        if row is None:
            return self.reply(404, {"error": "no such handoff"})
        if row["status"] != "active":
            return self.reply(410, {"error": "this browser is no longer handed over", "status": about(row)["status"]})
        key = self.headers.get("Sec-WebSocket-Key", "").strip().encode()
        accept = base64.b64encode(hashlib.sha1(key + host.WS_GUID).digest()).decode()
        self.close_connection = True
        self.wfile.write(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                          f"Sec-WebSocket-Accept: {accept}\r\n\r\n").encode())
        look = Look(self, handoff)
        if handoff in gone:
            return look.frame(0x8, struct.pack(">H", 4502) + b"the agent's browser has closed")
        with looks_lock:
            looks.setdefault(handoff, set()).add(look)
        host.record({"method": "RFB", "path": handoff, "look": "open"})
        try:
            look.serve()
        except (EOFError, OSError):
            pass
        finally:
            with looks_lock:
                looks[handoff].discard(look)
            host.record({"method": "RFB", "path": handoff, "look": "closed"})

    def do_POST(self):
        parts = urlparse(self.path).path.strip("/").split("/")
        if parts[0] == "__control" and parts[1] == "handoff-expire":
            self.rfile.read(int(self.headers.get("Content-Length", "0")))
            return self.reply(200, {"ok": end(parts[2], "expired") is not None})
        if parts[0] == "__control" and parts[1] in ("handoff-gone", "handoff-back"):
            self.rfile.read(int(self.headers.get("Content-Length", "0")))
            (gone.add if parts[1] == "handoff-gone" else gone.discard)(parts[2])
            return self.reply(200, {"ok": True})
        if len(parts) != 3 or parts[0] != "browser-handoffs" or parts[2] not in ("done", "cancel"):
            return super().do_POST()
        self.rfile.read(int(self.headers.get("Content-Length", "0")))
        if not self.authorized():
            return self.reply(401, {"error": "unauthorized"})
        host.record({"method": "POST", "path": urlparse(self.path).path, "body": {}})
        row = end(parts[1], {"cancel": "cancelled"}.get(parts[2], parts[2]))
        return self.reply(200, about(row)) if row else self.reply(404, {"error": "no such handoff"})


def handoff_chat(session, kinds, now_ms, made=()):
    """One chat, the open handoff last."""
    told = [
        ("receipt", "completed", "Sign in to the web shop", "The shop sends a code to your phone.",
         "Find the receipt for the desk lamp.", "I need you to sign in once, then I can fetch it."),
        ("visa", "expired", "Confirm the visa form", "The form asks for a signature only you can give.",
         "Send the visa form.", "It is filled in and waits for your signature."),
        ("lease", "active", "Sign the parking lease", "The lease has to be signed with BankID.",
         "Renew the parking space.", "The new lease is ready to sign."),
        ("parcel", "active", "Choose a delivery day", "The carrier wants you to confirm the address yourself.",
         "Move the parcel to Friday.", "The carrier asks who is calling."),
        ("tickets", "active", "Pass the human check", "The ticket office wants to know that a person is there. Tick the box, "
         "then press Done.", "Book two seats for Saturday's concert.", "I found two good seats, but the page wants a person to continue."),
    ]
    rows, made = [], []
    for index, (name, status, title, reason, ask, answer) in enumerate(told):
        at = now_ms - (len(told) - index) * 60_000
        made.append({"artifact_id": f"browser-handoff-{name}", "type": "browser_handoff", "status": status, "session": session,
                     "title": title, "summary": reason, "reason": reason, "handoff_id": f"bh_{name}",
                     "expires_at_ms": now_ms + 3_590_000, "ws_path": f"/browser-handoffs/bh_{name}/ws",
                     "created_at": at + 10_000, "updated_at": at + 10_000})
        rows.append({"id": f"ask-{name}", "role": "user", "text": ask, "timestamp": host.iso_at(at)})
        rows.append({"id": f"made-{name}", "role": "assistant", "text": answer, "timestamp": host.iso_at(at + 30_000)})
    return rows, made


if __name__ == "__main__":
    PICTURES = {False: picture("asks.png"), True: picture("verified.png")}
    BOX = mark_of(PICTURES[False][2])
    host.Handler = HandoffHandler
    host.artifact_chat = handoff_chat
    host.main()
