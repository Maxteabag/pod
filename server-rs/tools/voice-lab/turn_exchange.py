"""Time a synthetic online conversation through the production Realtime adapter.

Only local processes and anonymous pipes are used. The provider is an offline
decoder with a rule-based reply. The exercise includes the Rust protocol state
machine and Swift playback buffer, without network or audio device latency.
"""

import argparse
import base64
import hashlib
import json
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from queue import SimpleQueue

import numpy as np
import vosk
from conversation import inputs
from fixtures import FRAME, RATE
from overlap import decode, trial
from rendered import OUTPUT_RATE, RingVoice

MIC_TICKS = np.arange(FRAME)
WIRE_TICKS = np.arange(OUTPUT_RATE // 50) * RATE / OUTPUT_RATE
REPLY_PACKET = OUTPUT_RATE // 25


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


class Exchange:
    def __init__(self, worker, done_at_ms=None):
        self.done_at_ms = done_at_ms
        self.started = False
        self.boundary = None
        self.worker = worker
        self.mic = hashlib.sha256()
        self.cost = []
        self.packets = 0
        self.metadata = None
        empty = self.event(
            "begin", "session.start", session={"instructions": "Be brief."}
        )
        require(not empty["ready"], "early capture")
        created = self.provider(
            "session.created", session={"type": "realtime", "model": "gpt-realtime-2.1"}
        )
        update = self.only(created, "send", "session.update")["session"]
        require(not created["ready"], "capture before confirmation")
        for side in ("input", "output"):
            require(
                update["audio"][side]["format"]
                == {"type": "audio/pcm", "rate": OUTPUT_RATE},
                "unexpected audio format",
            )
        ack = self.provider(
            "session.updated", session={**update, "model": "gpt-realtime-2.1"}
        )
        require(ack["ready"], "setup rejected")

    def event(self, direction, kind, **fields):
        entry = [direction, {"type": kind, **fields}]
        self.worker.stdin.write(
            json.dumps(entry, separators=(",", ":")).encode() + b"\n"
        )
        self.worker.stdin.flush()
        response = self.worker.stdout.readline()
        if not response:
            raise RuntimeError(f"adapter ended at {kind}")
        return json.loads(response)

    def provider(self, kind, **fields):
        return self.event("provider", kind, **fields)

    @staticmethod
    def only(result, sink, kind):
        effects = result["effects"]
        if len(effects) != 1 or effects[0][0] != sink or effects[0][1]["type"] != kind:
            raise ValueError(
                f"expected {sink} {kind}, received {[e['type'] for _, e in effects]}"
            )
        return effects[0][1]

    def microphone(self, samples):
        start = time.monotonic_ns()
        # Causal at packet granularity. The final interpolation point
        # holds the last sample instead of reading the next packet early.
        pcm = (
            np.rint(np.interp(WIRE_TICKS, MIC_TICKS, samples) * 32767)
            .clip(-32768, 32767)
            .astype("<i2")
        )
        payload = base64.b64encode(pcm).decode("ascii")
        result = self.event("phone", "session.input_audio.append", audio=payload)
        forwarded = self.only(result, "microphone", "input_audio_buffer.append")
        packet = base64.b64decode(forwarded["audio"], validate=True)
        require(packet == pcm.tobytes(), "changed microphone bytes")
        self.mic.update(packet)
        aligned = (
            np.interp(MIC_TICKS, WIRE_TICKS, np.frombuffer(packet, dtype="<i2")) / 32767
        )
        self.cost.append((time.monotonic_ns() - start) / 1e6)
        return aligned

    def start_speech(self, ms):
        onset = self.provider(
            "input_audio_buffer.speech_started",
            item_id="speech",
            audio_start_ms=max(0, ms - 1000),
        )
        require(
            onset["ready"] and not onset["effects"], "unexpected initial onset action"
        )
        self.started = True

    def done_due(self, ms):
        return self.done_at_ms is not None and ms >= self.done_at_ms

    def end_speech(self, ms, manual=False):
        if manual:
            result = self.event("phone", "oracle_v2.input_ended")
            if not self.started:
                require(not result["effects"], "Done committed without speech")
                self.boundary = "no speech"
                return
            commit_request = self.only(result, "send", "input_audio_buffer.commit")
            require(commit_request.get("event_id"), "unidentified manual commit")
            self.boundary = "Done"
        else:
            self.automatic_stop(ms)
            self.boundary = "automatic"
        self.confirm()

    def automatic_stop(self, ms):
        stop = self.provider(
            "input_audio_buffer.speech_stopped", item_id="speech", audio_end_ms=ms
        )
        require(stop["ready"] and not stop["effects"], "unexpected speech end action")

    def confirm(self):
        commit = self.provider("input_audio_buffer.committed", item_id="speech")
        request = self.only(commit, "send", "response.create")["response"]
        self.metadata = request["metadata"]
        require(self.metadata.get("oracle_item_id") == "speech", "unbound reply")

    def transcript(self, words):
        heard = self.provider(
            "conversation.item.input_audio_transcription.completed",
            item_id="speech",
            event_id="heard",
            content_index=0,
            transcript=words,
        )
        require(
            heard["item"] == "speech" and heard["ready"], "transcript lost its turn"
        )
        opened = self.provider(
            "response.created",
            response={
                "id": "reply",
                "status": "in_progress",
                "metadata": self.metadata,
            },
        )
        require(opened["ready"], "reply rejected")

    def packet(self, pcm, response="reply"):
        return self.provider(
            "response.output_audio.delta",
            response_id=response,
            item_id="part",
            content_index=0,
            output_index=0,
            delta=base64.b64encode(pcm).decode("ascii"),
        )

    def output(self, pcm, words):
        result = bytearray()
        for i in range(0, len(pcm), REPLY_PACKET):
            event = self.packet(pcm[i : i + REPLY_PACKET])
            part = self.only(event, "phone", "session.output_audio.delta")
            result.extend(base64.b64decode(part["delta"], validate=True))
            self.packets += 1
        require(result == pcm.tobytes(), "changed reply bytes")
        done = self.provider(
            "response.done",
            event_id="finished",
            response={
                "id": "reply",
                "status": "completed",
                "output": [
                    {
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "output_audio", "transcript": words}],
                    }
                ],
            },
        )
        complete = [
            e
            for sink, e in done["effects"]
            if sink == "phone" and e["type"] == "oracle_v2.realtime_audio_complete"
        ]
        require(len(complete) == 1, "missing or duplicate drain")
        return np.frombuffer(result, dtype="<i2")

    def stats(self):
        return {
            "microphoneSha": self.mic.hexdigest(),
            "microphonePackets": len(self.cost),
            "replyPackets": self.packets,
            "inputCostMs": np.percentile(self.cost, [50, 95, 100]).round(3).tolist(),
        }


class ReturnedVoice(RingVoice):
    def render(self, language, reply, clock, actual_end, recognized):
        self.reply = reply
        return super().render(language, reply, clock, actual_end, recognized)

    def compare(self, audio, first, limit, clock, actual_end):
        before = clock()
        returned = self.session.output(audio, self.reply)
        transport = clock() - before
        result = super().compare(returned, first, limit, clock, actual_end)
        result["replyExchangeMs"] = round(transport, 3)
        return result


def control(adapter, voice):
    session = Exchange(adapter)
    for _ in range(15):
        require(
            not session.microphone(np.zeros(FRAME, dtype="<f4")).any(),
            "silence was altered",
        )
    session.start_speech(180)
    session.end_speech(300)
    session.transcript("Please repeat.")
    signal = np.arange(1919, dtype="<i2")
    require(not session.packet(signal, "other")["effects"], "foreign response leaked")
    require(
        np.array_equal(signal, session.output(signal, "Ready.")), "loopback changed PCM"
    )
    require(not session.packet(signal)["effects"], "late replay reached the phone")
    print("protocol control", json.dumps(session.stats()), file=sys.stderr, flush=True)
    # Separate the cold start from all scheduled speech. This idle control
    # validates the same return path before any scored audio arrives.
    begin = time.monotonic_ns()

    def elapsed():
        return (time.monotonic_ns() - begin) / 1e6

    voice.session = Exchange(adapter)
    for _ in range(15):
        voice.session.microphone(np.zeros(FRAME, dtype="<f4"))
    voice.session.start_speech(180)
    voice.session.end_speech(300)
    voice.session.transcript("Test the audio.")
    warm = voice.render("en", "Ready.", elapsed, 0, elapsed())
    require(warm["timed"], "no audible warm-up")
    print("unscored warm-up", json.dumps(warm), file=sys.stderr, flush=True)


def main(root, detector, bridge, speaker, model_path, limit, done_delay_ms, offset):
    data, rows = inputs(root)
    selected = [r for r in rows if r["language"] == "en"][offset : offset + limit]
    require(offset >= 0, "negative offset")
    if done_delay_ms:
        require(
            len(done_delay_ms) == len(set(done_delay_ms)) and min(done_delay_ms) >= 0,
            "expected distinct nonnegative delays",
        )
    require(0 < limit == len(selected), "invalid trial count")
    vosk.SetLogLevel(-1)
    model = vosk.Model(str(model_path))
    with (
        subprocess.Popen(
            [bridge], stdin=subprocess.PIPE, stdout=subprocess.PIPE
        ) as adapter,
        subprocess.Popen(
            [speaker], stdin=subprocess.PIPE, stdout=subprocess.PIPE
        ) as worker,
        ThreadPoolExecutor(max_workers=1) as pool,
    ):
        require(worker.stdout.readline().strip() == b"ready", "speaker unavailable")
        warm = SimpleQueue()
        warm.put(np.zeros(RATE, dtype="<f4"))
        warm.put(None)
        _, words = pool.submit(decode, vosk.KaldiRecognizer(model, RATE), warm).result()
        require(not words, "recognition on silence")
        voice = ReturnedVoice(worker)
        control(adapter, voice)
        for index, row in enumerate(selected, offset):
            pos = row["offset"] // 8
            mic = data[pos : pos + row["samples"], 0]
            delays = done_delay_ms or [None]
            # Alternate the order. The acoustic stem is identical for each
            # arm. Only the scripted button has the labelled end time.
            for delay in delays if index % 2 == 0 else reversed(delays):
                when = None
                if delay is not None:
                    when = row["end"] * 1000 / RATE + delay
                    require(when <= len(mic) * 1000 / RATE, "Done beyond fixture")
                session = Exchange(adapter, when)
                voice.session = session
                result = trial(
                    model, pool, detector, row, mic, voice, "stream", session
                )
                if delay is not None:
                    result.update(doneDelayMs=delay, boundary=session.boundary)
                print(json.dumps({**result, **session.stats()}), flush=True)
        for process in (adapter, worker):
            process.stdin.close()
            require(process.wait() == 0, "worker failed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("detector")
    parser.add_argument("bridge")
    parser.add_argument("speaker")
    parser.add_argument("model_path", type=Path)
    parser.add_argument("--limit", type=int, default=64)
    parser.add_argument(
        "--offset",
        type=int,
        default=0,
        help="Skip previously recorded cases in the deterministic shuffled order.",
    )
    parser.add_argument(
        "--done-delay-ms",
        type=int,
        nargs="+",
        help="Script Done after the labelled end unless VAD closes first.",
    )
    main(**vars(parser.parse_args()))
