"""Personal Realtime audio test peers. Run only in the disposable loopback fixture."""

import base64
import contextlib
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import unquote

from audio_central_loopback import OWNER, Host
from oracle_live_loopback import Socket, accept, dial

MODEL = "gpt-realtime-2.1"
SECRET = "only-for-this-local-test"
GEMINI = "gemini-4-live"
BIN = Path("/opt/bin/clarp-host")


def require(test, failure):
    if not test:
        raise ValueError(failure)


def connect_listener(listener, gemini):
    stream, peer = listener.accept()
    require(peer[0] == "127.0.0.1", "unrecognized fixture peer")
    stream.settimeout(20)
    stream.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    reader = stream.makefile("rb")
    first = reader.readline().decode("ascii").split()
    if gemini:
        require(
            first[0] == "GET" and unquote(first[1]) == "/live?key=" + SECRET,
            "unexpected Gemini endpoint",
        )
    else:
        require(
            first[:2] == ["GET", "/v1/realtime?model=" + MODEL],
            "unexpected Realtime endpoint",
        )
    headers = {}
    for _ in range(64):
        s = reader.readline()
        if s == b"\r\n":
            break
        name, value = s.decode("ascii").split(":", 1)
        headers[name.lower()] = value.strip()
    else:
        raise ValueError("bad fixture upgrade")
    require(
        (gemini or headers.get("authorization") == "Bearer " + SECRET)
        and headers.get("upgrade", "").lower() == "websocket",
        "missing local credentials or upgrade",
    )
    response = accept(headers["sec-websocket-key"])
    stream.sendall(
        (
            "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: "
            + response
            + "\r\n\r\n"
        ).encode("ascii")
    )
    return Socket(stream, reader, False)


def wait_for(peer, kind, *, allow=()):
    for _ in range(64):
        item = peer.read()
        require(item is not None, f"early EOF before {kind}")
        if item["type"] == kind:
            return item
        if item["type"] not in allow:
            raise ValueError(f"received {item['type']} while expecting {kind}")
    raise ValueError("no matching event")


@contextlib.contextmanager
def host_fixture(port, gemini):
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        config = root / "speech.toml"
        config.write_text('[oracle]\nopenai_model="gpt-realtime-2.1"\n')
        work = root / "work"
        work.mkdir()
        loop = f"127.0.0.1:{port}"
        child_env = {
            "HOME": temp,
            "PATH": "/usr/bin:/bin",
            "CLARP_HOST_TOKEN": OWNER,
            "CLARP_LIVE_ENDPOINT": "ws://" + loop,
            "CLARP_ROUTER_ENDPOINT": "http://" + loop,
            "OPENAI_API_KEY": SECRET,
            "CLARP_HEARTBEATS_DISABLED": "1",
        }
        if gemini:
            config.write_text('[oracle]\nvoice_provider="gemini"\n')
            child_env["CLARP_GEMINI_LIVE_ENDPOINT"] = "ws://" + loop + "/live"
            child_env["GEMINI_API_KEY"] = SECRET
        args = [
            BIN,
            "--listen",
            "127.0.0.1:0",
            "--accounts",
            "none",
            "--launcher",
            "direct",
            "--shim",
            BIN.with_name("clarp-shim"),
            "--data",
            root / "data",
            "--run",
            root / "run",
            "--cwd",
            work,
            "--speech-keys",
            config,
        ]
        path = root / "host.log"
        with path.open("xb") as log:
            process = subprocess.Popen(
                args,
                cwd=work,
                env=child_env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=log,
            )
            try:
                deadline = time.monotonic() + 60
                while time.monotonic() < deadline:
                    match = re.search(
                        rb"clarp-host listens on 127\.0\.0\.1:(\d+)", path.read_bytes()
                    )
                    if match:
                        break
                    require(
                        process.poll() is None,
                        "fixture process exited before listening",
                    )
                    time.sleep(0.04)
                else:
                    raise TimeoutError("fixture did not listen")
                h = Host(int(match[1]))
                require(h.request("/peers") == [], "fixture unexpectedly has peers")
                phone = h.pair("full")
                status = h.request("/oracle/status")["v2"]
                require(
                    status["available"]
                    and status["voice_provider"] == ("gemini" if gemini else "openai")
                    and status["model"] == (GEMINI if gemini else MODEL),
                    "status did not select the configured Realtime path",
                )
                yield (
                    h,
                    SimpleNamespace(
                        phone=phone, explicit=False, closed=threading.Event()
                    ),
                )
            finally:
                process.terminate()
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                    raise
                require(
                    OWNER.encode() not in path.read_bytes()
                    and SECRET.encode() not in path.read_bytes(),
                    "private fixture value in Host logs",
                )


@contextlib.contextmanager
def session(gemini):
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.settimeout(20)
        listener.listen(1)
        with (
            host_fixture(listener.getsockname()[1], gemini) as (host, fixture),
            ThreadPoolExecutor(max_workers=1) as pool,
        ):
            future = pool.submit(connect_listener, listener, gemini)
            with dial(host, fixture, ready=False) as phone:
                phone.stream.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                voice = future.result(timeout=25)
                try:
                    if gemini:
                        setup = voice.read()
                        require(
                            setup is not None
                            and setup["setup"]["model"] == "models/" + GEMINI,
                            "missing Gemini model confirmation",
                        )
                        voice.send({"setupComplete": {}})
                    else:
                        voice.send(
                            {
                                "type": "session.created",
                                "session": {
                                    "id": "local-test",
                                    "model": MODEL,
                                    "type": "realtime",
                                },
                            }
                        )
                        setup = wait_for(voice, "session.update")["session"]
                        for key in ("input", "output"):
                            require(
                                setup["audio"][key]["format"]
                                == {"type": "audio/pcm", "rate": 24000},
                                "wrong format",
                            )
                        require(
                            setup["audio"]["input"]["turn_detection"]["create_response"]
                            is False,
                            "provider creates unsolicited responses",
                        )
                        voice.send(
                            {
                                "type": "session.updated",
                                "session": {
                                    **setup,
                                    "id": "local-test",
                                    "model": MODEL,
                                },
                            }
                        )
                    details = wait_for(
                        phone, "session.started", allow=("oracle_v2.usage",)
                    )["session"]
                    require(
                        details["model"] == (GEMINI if gemini else MODEL)
                        and details["provider"] == ("gemini" if gemini else "openai"),
                        "no setup proof on device",
                    )
                    context = wait_for(
                        phone, "oracle_v2.context", allow=("oracle_v2.usage",)
                    )
                    require("thread_id" in context, "missing conversation identity")
                    yield phone, voice
                finally:
                    voice.reader.close()
                    voice.stream.close()


def delta(s):
    raw = base64.b64decode(s, validate=True)
    require(0 < len(raw) <= 8192 and not len(raw) % 2, "bad test packet")
    return raw


EXTRA = ("oracle_v2.usage", "oracle_v2.notice", "oracle_v2.agent_status")


class Turn:
    def __init__(self, phone, provider):
        self.device, self.provider = phone, provider
        self.started = self.text = self.finished = False
        self.metadata = None
        self.inbound = self.outbound = 0

    def perform(self, kind, data):
        if kind == "input":
            actual = delta(data)
            self.device.send({"type": "session.input_audio.append", "audio": data})
            item = wait_for(self.provider, "input_audio_buffer.append")
            require(delta(item["audio"]) == actual, "audio differs at provider")
            self.inbound += 1
            return item["audio"]
        if kind == "speech":
            require(not self.started, "repeated onset")
            self.started = True
            self.provider.send(
                {
                    "type": "input_audio_buffer.speech_started",
                    "item_id": "speech",
                    "audio_start_ms": max(0, int(data) - 1000),
                }
            )
            return True
        if kind in ("automatic", "manual"):
            require(self.metadata is None, "repeated commit")
            if kind == "manual":
                self.device.send({"type": "oracle_v2.input_ended"})
                if not self.started:
                    return "no speech"
                event = wait_for(self.provider, "input_audio_buffer.commit")
                require(bool(event.get("event_id")), "manual close without event id")
            else:
                self.provider.send(
                    {
                        "type": "input_audio_buffer.speech_stopped",
                        "item_id": "speech",
                        "audio_end_ms": int(data),
                    }
                )
            self.provider.send(
                {"type": "input_audio_buffer.committed", "item_id": "speech"}
            )
            self.metadata = wait_for(self.provider, "response.create")["response"][
                "metadata"
            ]
            require(self.metadata.get("oracle_item_id") == "speech", "unbound response")
            return "Done" if kind == "manual" else "automatic"
        if kind == "transcript":
            require(
                self.metadata is not None and data and not self.text,
                "transcript before commit",
            )
            self.provider.send(
                {
                    "type": "conversation.item.input_audio_transcription.completed",
                    "event_id": "spoken",
                    "item_id": "speech",
                    "content_index": 0,
                    "transcript": data,
                }
            )
            heard = wait_for(self.device, "session.input_transcript.delta", allow=EXTRA)
            require(heard["delta"] == data, "transcript mismatch")
            self.provider.send(
                {
                    "type": "response.created",
                    "response": {
                        "id": "reply",
                        "status": "in_progress",
                        "metadata": self.metadata,
                    },
                }
            )
            self.text = True
            return True
        if kind == "packet":
            require(self.text and not self.finished, "audio out of order")
            raw = delta(data)
            self.provider.send(
                {
                    "type": "response.output_audio.delta",
                    "response_id": "reply",
                    "item_id": "part",
                    "output_index": 0,
                    "content_index": 0,
                    "delta": data,
                }
            )
            # The Host admits silence only after speech begins. Still send
            # the leading zero packet. Any unexpected forwarded zeros
            # will fail the byte comparison on the next audible packet.
            if not self.outbound and raw == bytes(1920):
                return None
            item = wait_for(self.device, "session.output_audio.delta", allow=EXTRA)
            require(delta(item["delta"]) == raw, "audio differs at phone")
            self.outbound += 1
            return item["delta"]
        if kind == "complete":
            require(
                self.text and self.outbound and not self.finished,
                "completion without audio",
            )
            self.provider.send(
                {
                    "type": "response.done",
                    "event_id": "finished",
                    "response": {
                        "id": "reply",
                        "status": "completed",
                        "output": [
                            {
                                "type": "message",
                                "role": "assistant",
                                "content": [
                                    {"type": "output_audio", "transcript": data}
                                ],
                            }
                        ],
                    },
                }
            )
            transcript = wait_for(
                self.device, "session.output_transcript.delta", allow=EXTRA
            )
            require(transcript["delta"] == data, "assistant words differ")
            wait_for(self.device, "oracle_v2.quiet", allow=EXTRA)
            self.finished = True
            return True
        if kind == "close":
            require(not self.text or self.finished, "incomplete trial")
            self.device.send({"type": "session.close"})
            wait_for(self.device, "session.closed", allow=EXTRA)
            return {
                "microphone": self.inbound,
                "response": self.outbound,
                "drained": self.finished,
            }
        raise ValueError("unknown test instruction")


class GeminiTurn(Turn):
    """Local Gemini peer. Only the simulated peer chooses its automatic end."""

    def __init__(self, phone, provider):
        super().__init__(phone, provider)
        self.ended = False

    def content(self, **fields):
        self.provider.send({"serverContent": fields})

    def perform(self, kind, data):
        if kind == "input":
            expected = delta(data)
            self.device.send({"type": "session.input_audio.append", "audio": data})
            event = self.provider.read()
            require(
                event is not None and "realtimeInput" in event, "missing Gemini input"
            )
            audio = event["realtimeInput"]["audio"]
            require(
                audio["mimeType"] == "audio/pcm;rate=24000"
                and delta(audio["data"]) == expected,
                "Gemini input was changed",
            )
            self.inbound += 1
            return audio["data"]
        if kind == "speech":
            require(not self.started, "repeated automatic attack")
            self.started = True
            return True
        if kind == "automatic":
            require(not self.ended and self.started, "unmatched automatic end")
            self.ended = True
            return "automatic"
        if kind == "transcript":
            require(self.ended and not self.text and data, "unbound transcript")
            self.content(inputTranscription={"text": data})
            transcript = wait_for(
                self.device, "session.input_transcript.delta", allow=EXTRA
            )
            require(transcript["delta"] == data, "caller words differ")
            self.text = True
            return True
        if kind == "packet":
            require(self.text and not self.finished, "audio out of order")
            raw = delta(data)
            pcm = {"data": data, "mimeType": "audio/pcm;rate=24000"}
            self.content(modelTurn={"parts": [{"inlineData": pcm}]})
            if not self.outbound and raw == bytes(1920):
                return None
            received = wait_for(self.device, "session.output_audio.delta", allow=EXTRA)
            require(delta(received["delta"]) == raw, "phone received different PCM")
            self.outbound += 1
            return received["delta"]
        if kind in ("complete", "turn"):
            require(
                self.text and not self.finished and self.outbound,
                "unmatched provider completion",
            )
            self.content(
                outputTranscription={"text": data},
                **{
                    (
                        "generationComplete" if kind == "complete" else "turnComplete"
                    ): True
                },
            )
            heard = wait_for(
                self.device, "session.output_transcript.delta", allow=EXTRA
            )
            require(heard["delta"] == data, "output words differ")
            wait_for(self.device, "oracle_v2.quiet", allow=EXTRA)
            if kind == "complete":
                self.content(turnComplete=True)
            self.finished = True
            return True
        if kind == "cut":
            require(
                self.outbound and not self.finished, "missing audio before interruption"
            )
            self.content(interrupted=True, turnComplete=True)
            wait_for(self.device, "oracle_v2.playback_flush", allow=EXTRA)
            wait_for(self.device, "oracle_v2.quiet", allow=EXTRA)
            self.finished = True
            return True
        if kind == "idle":
            require(
                self.inbound and not self.started,
                "idle control needs pure microphone input",
            )
            event = self.provider.read()
            require(
                event == {"realtimeInput": {"audioStreamEnd": True}},
                "microphone idle did not end",
            )
            return True
        require(kind == "close", "unrecognized Gemini instruction")
        return super().perform(kind, data)


def reply(value):
    print(json.dumps(value, separators=(",", ":")), flush=True)


def main():
    require(
        {name for _, name in socket.if_nameindex()} == {"lo"}
        and Path.cwd() == Path("/tmp")
        and os.geteuid() != 0,
        "requires an unprivileged loopback-only fixture",
    )
    reply("ready")
    for row in sys.stdin:
        op, model = json.loads(row)
        require(op == "open" and model in [None, MODEL, GEMINI], "expected open")
        gemini = model == GEMINI
        with session(gemini) as peers:
            actor = (GeminiTurn if gemini else Turn)(*peers)
            reply("open")
            for instruction in sys.stdin:
                kind, payload = json.loads(instruction)
                answer = actor.perform(kind, payload)
                if kind == "close":
                    break
                reply(answer)
            else:
                raise ValueError("trial ended without close")
        reply(answer)


if __name__ == "__main__":
    main()
