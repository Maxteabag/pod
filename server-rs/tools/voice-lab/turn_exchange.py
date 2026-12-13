"""Time a synthetic online conversation through the production Realtime adapter.

Only local processes and anonymous pipes are used. The provider is an offline
decoder with a rule-based reply. The exercise includes the Rust protocol state
machine and Swift playback buffer, without network or audio device latency.
"""

import argparse
import base64
import hashlib
import itertools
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
        self.setup()

    def setup(self):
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

    def forward(self, pcm):
        payload = base64.b64encode(pcm).decode("ascii")
        result = self.event("phone", "session.input_audio.append", audio=payload)
        forwarded = self.only(result, "microphone", "input_audio_buffer.append")
        packet = base64.b64decode(forwarded["audio"], validate=True)
        require(packet == pcm.tobytes(), "changed microphone bytes")
        self.mic.update(packet)
        return packet

    def microphone(self, samples, clock=None):
        start = time.monotonic_ns()
        # Causal at packet granularity. The final interpolation point
        # holds the last sample instead of reading the next packet early.
        pcm = (
            np.rint(np.interp(WIRE_TICKS, MIC_TICKS, samples) * 32767)
            .clip(-32768, 32767)
            .astype("<i2")
        )
        packet = self.forward(pcm)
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


class Capture:
    """Look up complete, precomputed Apple microphone captures by fixture offset."""

    def __init__(self, root, folder, rate, delays, *, tap_ms=40):
        from transport import SCENES, apple_wire, read

        self.packets = {}
        all_cases = [r for r in read(root / "cases.jsonl") if r["noise"] in SCENES]
        timed = [
            r
            for r in all_cases
            if r["speech"] and r["language"] == "en" and r["snr"] in (None, 0, 10, 20)
        ]
        for delay in [None, *delays]:
            labels = all_cases if delay is None else timed
            name = str(rate) if delay is None else f"{rate}-done-{delay}"
            records = read(folder / f"{name}.jsonl")
            wires = apple_wire(folder, rate, labels, delay, tap_ms=tap_ms)
            for label, info, (data, drain) in zip(labels, records, wires, strict=True):
                key = (label["offset"], delay)
                require(key not in self.packets, "duplicate capture")
                if delay is not None:
                    # A controller release supplies its own final converter
                    # output. The shared packet prefix must be identical.
                    full, continuous = self.packets[label["offset"], None]
                    prefix = len(data) - drain
                    require(
                        full["packets"][: len(info["packets"])] == info["packets"]
                        and np.array_equal(data[:prefix], continuous[:prefix]),
                        "native capture changed before Done",
                    )
                self.packets[key] = (info, data)

    def session(self, worker, row, delay):
        info, data = self.packets[row["offset"], delay]
        return CapturedExchange(worker, info, data)


class CapturedExchange(Exchange):
    """Submit original 24 kHz packets at the source tap cadence."""

    def __init__(self, worker, info, pcm):
        done = (
            info["sourceFrames"] * 1000 / info["rate"]
            if info.get("doneDelayMs") is not None
            else None
        )
        super().__init__(worker, done)
        self.info = info
        self.pcm = pcm
        self.parts = iter([*info["packets"], info["drain"]])
        self.chunks = 0
        self.frames = 0
        self.used = 0
        self.lag = 0.0
        self.due = 0.0
        self.buffered = bytearray()

    def microphone(self, samples, clock=None):
        from transport import returned

        require(clock is not None, "missing input clock")
        # Wait until every sample of this detector frame has physically
        # arrived on the simulated tap, including converter priming.
        size = 2 * (OUTPUT_RATE // 50)
        while len(self.buffered) < size:
            packet = next(self.parts, None)
            require(packet is not None, "capture ran out before the DSP")
            self.chunks += 1
            source = min(
                self.chunks * self.info["tapFrames"], self.info["sourceFrames"]
            )
            self.due = source * 1000 / self.info["rate"]
            time.sleep(max(0.0, self.due - clock()) / 1000)
            now = clock()
            require(now >= self.due, "microphone packet arrived early")
            self.lag = max(self.lag, now - self.due)
            if packet:
                started = time.monotonic_ns()
                self.buffered.extend(
                    self.forward(self.pcm[self.frames : self.frames + packet])
                )
                self.cost.append((time.monotonic_ns() - started) / 1e6)
                self.frames += packet
        piece = np.frombuffer(bytes(self.buffered[:size]), dtype="<i2")
        del self.buffered[:size]
        self.used += 20
        require(self.used <= self.due, "detector consumed future samples")
        return returned(piece, False)

    def stats(self):
        require(
            self.used * 24 + len(self.buffered) // 2 == self.frames, "wire lost frames"
        )
        return {
            **super().stats(),
            "captureRate": self.info["rate"],
            "wireFrames": self.frames,
            "dspEndMs": self.used,
            "latestTapMs": self.due,
            "maxTapLagMs": round(self.lag, 3),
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


def main(
    root,
    detector,
    bridge,
    speaker,
    model_path,
    limit,
    done_delay_ms,
    offset,
    capture,
    rate,
    include_automatic,
):
    require((capture is None) == (rate is None), "choose capture and rate together")
    delays = done_delay_ms or []
    if include_automatic:
        require(len(delays) == 2, "the crossover needs two separate Done delays")
        orders = list(itertools.permutations([None, *delays]))
    else:
        orders = [delays or [None], list(reversed(delays)) or [None]]
    data, rows = inputs(root)
    selected = [r for r in rows if r["language"] == "en"][offset : offset + limit]
    require(offset >= 0, "negative offset")
    if done_delay_ms:
        require(
            len(done_delay_ms) == len(set(done_delay_ms)) and min(done_delay_ms) >= 0,
            "expected distinct nonnegative delays",
        )
    require(0 < limit == len(selected), "invalid trial count")
    captured = Capture(root, capture, rate, delays) if capture else None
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
            # Counterbalance over complete cases, including on resumption.
            for delay in orders[index % len(orders)]:
                if captured:
                    session = captured.session(adapter, row, delay)
                else:
                    when = None
                    if delay is not None:
                        when = row["end"] * 1000 / RATE + delay
                        require(when <= len(mic) * 1000 / RATE, "Done beyond fixture")
                    session = Exchange(adapter, when)
                voice.session = session
                result = trial(
                    model, pool, detector, row, mic, voice, "stream", session
                )
                if delay is not None or include_automatic:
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
    parser.add_argument(
        "--capture", type=Path, help="Folder of native PCM and per-tap receipt files."
    )
    parser.add_argument(
        "--rate",
        type=int,
        choices=[8000, 16000, 24000, 44100, 48000],
        help="Native capture rate before conversion to 24 kHz.",
    )
    parser.add_argument(
        "--include-automatic",
        action="store_true",
        help="Rotate through all orders of the automatic arm and two Done delays.",
    )
    main(**vars(parser.parse_args()))
