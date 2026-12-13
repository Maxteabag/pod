"""Exercise short responses, interruption and silence in an isolated Host."""

import argparse
import base64
import json
import math
import struct
import subprocess
import time
from pathlib import Path


def tone(frames, frequency):
    pcm = [
        round(5000 * math.sin(2 * math.pi * frequency * i / 24000))
        for i in range(frames)
    ]
    return base64.b64encode(struct.pack(f"<{frames}h", *pcm)).decode()


def request(peer, command, data=None, expected=True):
    peer.stdin.write(json.dumps([command, data]) + "\n")
    peer.stdin.flush()
    line = peer.stdout.readline()
    if not line or json.loads(line) != expected:
        raise RuntimeError(f"unexpected receipt at {command}")


def exercise(peer, case):
    model = "gpt-realtime-2.1" if case == "openai" else "gemini-4-live"
    request(peer, "open", model, "open")
    mic = tone(960, 525)
    for i in range(5):
        request(peer, "input", mic, mic)
        if case != "idle" and i == 3:
            request(peer, "speech", 160)
    if case == "idle":
        start = time.monotonic()
        request(peer, "idle")
        elapsed = time.monotonic() - start
        if elapsed < 0.9:
            raise RuntimeError("premature stream end")
        print("inactivity signal ms", round(elapsed * 1000, 2))
    else:
        request(peer, "automatic", 200, "automatic")
        request(peer, "transcript", "Les den neste meldingen.")
        silence = tone(960, 0)
        request(peer, "packet", silence, None)
        for packet in (tone(960, 750), silence, tone(480, 830)):
            request(peer, "packet", packet, packet)
        request(peer, "complete" if case == "openai" else case, "Ingen meldinger.")
    request(
        peer,
        "close",
        expected={
            "microphone": 5,
            "response": 0 if case == "idle" else 3,
            "drained": case != "idle",
        },
    )
    print(model, case, "verified", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("peers", type=Path)
    parser.add_argument("image")
    args = parser.parse_args()
    worker = Path(__file__).with_name("socket-worker").resolve()
    with subprocess.Popen(
        [worker, args.host, args.peers, args.image],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    ) as peer:
        if json.loads(peer.stdout.readline()) != "ready":
            raise RuntimeError("fixture unavailable")
        for case in ("complete", "turn", "cut", "idle", "openai"):
            exercise(peer, case)
        peer.stdin.close()
        if peer.wait(timeout=30) != 0:
            raise RuntimeError("fixture exited with an error")


if __name__ == "__main__":
    main()
