"""Pace native input through a disposable paired Host and stream its output to Swift."""

import argparse
import base64
import hashlib
import json
import struct
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from queue import SimpleQueue

import numpy as np
import vosk
from conversation import inputs
from fixtures import RATE
from overlap import decode, trial
from rendered import RingVoice
from turn_exchange import REPLY_PACKET, Capture, CapturedExchange, require


# Balance the position of every arm and all predecessor pairs. The
# optional experiment crosses three microphone cadences with two
# delivery speeds while keeping only the automatic endpoint.
def order(rows, tap_sweep, provider_sweep):
    if tap_sweep:
        arms = [(tap, None, period) for tap in (40, 20, 10) for period in (40, 0)]
        pattern = (0, 1, 5, 2, 4, 3)
    else:
        arms = [(40, delay, period) for delay in (None, 80) for period in (40, 0)]
        pattern = (0, 1, 3, 2)
    if provider_sweep:
        arms = [
            (40, None, period, model)
            for model in ("gpt-realtime-2.1", "gemini-4-live")
            for period in (40, 0)
        ]
    else:
        arms = [(*item, "gpt-realtime-2.1") for item in arms]
    return [
        (i, row, *arms[(i + k) % len(arms)])
        for i, row in enumerate(rows)
        for k in pattern
    ]


def ms(nanos):
    return round(nanos / 1e6, 3)


def send(peer, kind, value=None):
    peer.stdin.write(json.dumps([kind, value], separators=(",", ":")).encode() + b"\n")
    peer.stdin.flush()
    line = peer.stdout.readline()
    if not line:
        raise RuntimeError(f"fixture stopped during {kind}")
    return json.loads(line)


class Paired(CapturedExchange):
    def __init__(self, worker, info, pcm, profile):
        self.profile = profile
        super().__init__(worker, info, pcm)

    def setup(self):
        tick = time.monotonic_ns()
        require(
            send(self.worker, "open", self.profile) == "open",
            "personal voice did not open",
        )
        self.open_ms = ms(time.monotonic_ns() - tick)
        self.commit_ms = None
        self.transcript_ms = None

    def forward(self, pcm):
        raw = pcm.tobytes()
        forwarded = send(self.worker, "input", base64.b64encode(raw).decode("ascii"))
        actual = base64.b64decode(forwarded, validate=True)
        require(actual == raw, "provider did not receive the original mic input")
        self.mic.update(actual)
        return actual

    def start_speech(self, when):
        require(send(self.worker, "speech", when), "failed to send onset")
        self.started = True

    def end_speech(self, when, manual=False):
        start = time.monotonic_ns()
        self.boundary = send(self.worker, "manual" if manual else "automatic", when)
        self.commit_ms = ms(time.monotonic_ns() - start)
        require(
            self.boundary in ["Done", "automatic", "no speech"], "unrecognized close"
        )

    def transcript(self, words):
        start = time.monotonic_ns()
        require(send(self.worker, "transcript", words), "missing user transcript")
        self.transcript_ms = ms(time.monotonic_ns() - start)

    def packet(self, part):
        incoming = send(self.worker, "packet", base64.b64encode(part).decode("ascii"))
        if incoming is None:
            require(
                not self.packets and part == bytes(2 * REPLY_PACKET),
                "lost audible input",
            )
            return None
        self.packets += 1
        return base64.b64decode(incoming, validate=True)

    def close(self):
        result = send(self.worker, "close")
        require(
            result
            == {
                "microphone": len(self.cost),
                "response": self.packets,
                "drained": self.packets != 0,
            },
            "phone count mismatch",
        )
        return {
            **self.stats(),
            "boundary": self.boundary,
            "setupMs": self.open_ms,
            "commitMs": self.commit_ms,
            "transcriptMs": self.transcript_ms,
        }


class LiveVoice(RingVoice):
    def render(self, language, reply, clock, actual_end, recognized):
        self.reply = reply
        return super().render(language, reply, clock, actual_end, recognized)

    def compare(self, audio, first, limit, clock, actual_end):
        threshold = int(0.012 * np.max(np.abs(audio.astype(np.int32))))
        audible = np.flatnonzero(
            np.abs(audio[first:limit].astype(np.int32)) > threshold
        )
        require(len(audible) > 0, "first word silent")
        expected = [int(audible[0]) + first, int(audible[-1]) + first]
        # Preserve the provider's packet clock, including a fully silent
        # first block. Only bytes forwarded by the Host enter the ring.
        prefix = REPLY_PACKET if not np.any(audio[:REPLY_PACKET]) else 0
        require(expected[0] >= prefix and limit > prefix, "lost a first-word sample")
        expected = [i - prefix for i in expected]
        length = len(audio) - prefix
        start = time.monotonic_ns()
        relative = clock() - actual_end
        self.worker.stdin.write(
            struct.pack(
                "<4I", length, max(0, first - prefix), limit - prefix, threshold
            )
        )
        self.worker.stdin.flush()
        delivered = []

        def stamp(tick):
            return round(relative + (tick - start) / 1e6, 3)

        for i, offset in enumerate(range(0, len(audio), REPLY_PACKET)):
            due = start + i * self.pace * 1000000
            now = time.monotonic_ns()
            if now < due:
                time.sleep((due - now) / 1e9)
            emitted = time.monotonic_ns()
            part = audio[offset : offset + REPLY_PACKET].tobytes()
            received = self.session.packet(part)
            returned = time.monotonic_ns()
            if offset < prefix:
                require(
                    received is None and emitted >= due, "unexpected leading playback"
                )
                continue
            require(received == part and emitted >= due, "changed or early audio")
            self.worker.stdin.write(struct.pack("<I", len(received)) + received)
            self.worker.stdin.flush()
            delivered.append((emitted - start, returned - start))
        require(send(self.session.worker, "complete", self.reply), "missing quiet")
        completed = time.monotonic_ns()
        self.worker.stdin.write(bytes(4))
        self.worker.stdin.flush()
        header = self.worker.stdout.readline()
        require(header, "speaker stopped before drain")
        response = json.loads(header)
        rendered = self.worker.stdout.read(2 * length)
        observed = time.monotonic_ns()
        require(
            bytes(prefix * 2) + rendered == audio.tobytes(),
            "speaker PCM does not match the phone",
        )
        require(
            [response["first"], response["last"]] == expected, "incorrect word indices"
        )
        require(
            response["framesPlayed"] == length
            and response["packets"] == len(delivered),
            "incomplete playback",
        )
        t1, t2 = response["firstNs"], response["throughNs"]
        require(
            start
            <= response["beganNs"]
            <= response["firstPacketNs"]
            <= t1
            <= t2
            <= observed,
            "render clock ordering",
        )
        require(
            start + delivered[0][1] <= response["firstPacketNs"],
            "received audio before phone",
        )
        require(
            completed <= response["completedNs"] <= observed, "completion outside drain"
        )
        for field in (
            "beganNs",
            "firstPacketNs",
            "firstNs",
            "throughNs",
            "completedNs",
        ):
            response[field] -= start
        return {
            "timed": True,
            "replyFrames": length,
            "providerFrames": len(audio),
            "providerSha": hashlib.sha256(audio.tobytes()).hexdigest(),
            "silentFrames": prefix,
            "providerWordFrames": [x + prefix for x in expected],
            "wordFrames": expected,
            "replySha": hashlib.sha256(rendered).hexdigest(),
            "firstMs": stamp(t1),
            "throughWordMs": stamp(t2),
            "firstDeliveryMs": stamp(start + delivered[0][1]),
            "lastDeliveryMs": stamp(start + delivered[-1][1]),
            "originMs": round(relative, 6),
            "quietNs": completed - start,
            "returnedNs": observed - start,
            "packetNs": delivered,
            "render": response,
        }


def run(
    source,
    capture,
    detector,
    worker,
    binary,
    tests,
    image,
    speaker,
    model_path,
    offset,
    limit,
    rate,
    tap_sweep,
    provider_sweep,
):
    # Keep a local ./executable from becoming a PATH lookup after parsing.
    detector = Path(detector).resolve(strict=True)
    worker = Path(worker).resolve(strict=True)
    speaker = Path(speaker).resolve(strict=True)
    data, shuffled = inputs(source)
    rows = [r for r in shuffled if r["language"] == "en"]
    schedule = order(rows, tap_sweep, provider_sweep)
    if limit is None:
        limit = len(schedule) - offset
    require(
        len(rows) == 64 and 0 <= offset < offset + limit <= len(schedule), "bad slice"
    )
    if tap_sweep:
        from transport import digest

        folders = {t: capture / str(t) for t in [40, 20, 10]}
        require(
            len({digest(f / f"{rate}.pcm") for f in folders.values()}) == 1,
            "different wire PCM at another tap cadence",
        )
        microphones = {
            t: Capture(source, f, rate, [], tap_ms=t) for t, f in folders.items()
        }
    else:
        microphones = {
            40: Capture(source, capture, rate, [] if provider_sweep else [80])
        }
    vosk.SetLogLevel(-1)
    model = vosk.Model(str(model_path))
    with (
        subprocess.Popen(
            [worker, binary, tests, image],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        ) as peer,
        subprocess.Popen(
            [speaker], stdin=subprocess.PIPE, stdout=subprocess.PIPE
        ) as player,
        ThreadPoolExecutor(max_workers=1) as pool,
    ):
        require(json.loads(peer.stdout.readline()) == "ready", "Host test peer failed")
        require(player.stdout.readline() == b"ready\n", "speaker startup failed")
        synth = LiveVoice(player)
        warm = SimpleQueue()
        warm.put(np.zeros(RATE, dtype="<f4"))
        warm.put(None)
        _, words = pool.submit(decode, vosk.KaldiRecognizer(model, RATE), warm).result()
        require(not words, "warmup speech during silence")
        synth.words = []
        synth.speak("en", "Ready.", 165, 48)
        for attempt, (i, item, tap, delay, period, profile) in enumerate(
            schedule[offset : offset + limit], offset
        ):
            print(
                f"measuring {attempt} of {len(schedule)}", file=sys.stderr, flush=True
            )
            session = Paired(
                peer, *microphones[tap].packets[item["offset"], delay], profile=profile
            )
            synth.session, synth.pace = session, period
            pos = item["offset"] // 8
            x = data[pos : pos + item["samples"], 0]
            values = trial(model, pool, detector, item, x, synth, "stream", session)
            measured = dict(
                **values,
                **session.close(),
                index=i,
                attempt=attempt,
                periodMs=period,
                tapMs=tap,
                model=profile,
                doneDelayMs=delay,
            )
            print(
                json.dumps(measured, allow_nan=False, separators=(",", ":")), flush=True
            )
        for child in (peer, player):
            child.stdin.close()
            require(child.wait(timeout=60) == 0, "worker exit failure")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in (
        "source",
        "capture",
        "detector",
        "worker",
        "binary",
        "tests",
        "image",
        "speaker",
        "model_path",
    ):
        p.add_argument(name, type=str if name == "image" else Path)
    p.add_argument("--offset", type=int, default=0)
    p.add_argument("--limit", type=int)
    study = p.add_mutually_exclusive_group()
    study.add_argument("--tap-sweep", action="store_true")
    study.add_argument(
        "--provider-sweep",
        action="store_true",
        help="Compare the two personal paths with identical local test peers.",
    )
    p.add_argument("--rate", type=int, choices=[48000], default=48000)
    run(**vars(p.parse_args()))
