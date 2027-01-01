"""Calls with agents and with Oracle, as far as a check needs them: the Host takes the call, says one sentence,
hears what the microphone brings, and ends when the app says goodbye."""
import base64
import hashlib
import json
import struct

GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
AGENT, ORACLE = "/calls/ring/live", "/oracle/v2"
IDS = ("call_id", "call_epoch", "attempt_id")
# Half a second of a tone that can be seen on the stage, 24 kHz mono.
TONE = base64.b64encode(b"".join(struct.pack("<h", 9000 if n // 40 % 2 else -9000) for n in range(12_000))).decode()


class Voices:
    def __init__(self, record, frame, read):
        self.record, self.frame, self.read = record, frame, read
        self.group, self.calls = None, 0

    def asks(self, method, path, body):
        """What the app asks for besides the line itself. None when that is no call of these."""
        if method == "GET":
            return {"call": self.group} if path == "/calls" else None
        if path == "/calls/live":
            self.calls += 1
            return {"live": dict(protocol=1, host_id="host", ring_id="ring", call_id=f"voice-{self.calls}", call_epoch=1,
                                 attempt_id="attempt", context_digest="digest", owner_nonce="nonce", join_ticket="ticket")}
        if path == "/calls":
            self.group = dict(call_id=f"group-{self.calls}", state="live",
                              participants=[dict(session=session, state="active") for session in body["agents"]])
        elif path == "/calls/end" and self.group:
            self.group["state"] = "ended"
        elif not path.startswith("/calls/"):
            return None
        return {"call": self.group}

    def serve(self, handler, path):
        """The line of one call."""
        handler.close_connection = True
        key = handler.headers.get("Sec-WebSocket-Key", "").strip().encode()
        accept = base64.b64encode(hashlib.sha1(key + GUID).digest()).decode()
        handler.wfile.write(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                            f"Sec-WebSocket-Accept: {accept}\r\n\r\n".encode())
        say = lambda what: handler.wfile.write(self.frame(0x1, json.dumps(what).encode()))
        opened = path == ORACLE
        if opened:
            say({"type": "oracle_v2.session"})
            self.speak(say, "Who would you like to talk to?")
        heard = 0
        while True:
            frame = self.read(handler.rfile)
            if frame is None or frame[0] == 0x8:
                self.record({"method": "WS", "path": path, "closed": True, "heard": heard})
                return
            if frame[0] != 0x1:
                continue
            told = json.loads(frame[1])
            if told["type"] == "session.input_audio.append":
                heard += 1
                continue
            self.record({"method": "WS", "path": path, "text": {"type": told["type"]}})
            ids = {name: told.get(name) for name in IDS}
            if told["type"] == "agent_live.join":
                say({"type": "agent_live.session", **ids})
                say({"type": "agent_live.provider_ready", **ids})
            elif told["type"] == "agent_live.client_ready":
                say({"type": "agent_live.opening_admitted", **ids})
                self.speak(say, "The tests are running.")

    def speak(self, say, words):
        say({"type": "session.output_transcript.delta", "delta": words})
        say({"type": "session.output_audio.delta", "delta": TONE})
