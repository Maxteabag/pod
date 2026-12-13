"""Compare English recognition during speech with recognition at the endpoint.

Each CPU decoder receives the same 20 ms frames in the same order. Neither
arm can synthesize before a valid acoustic endpoint and a final transcript.
The conversion and decoding run on a separate lab worker. Queue depth is
bounded by the length of the current fixture, never a live microphone.
"""

import argparse
import hashlib
import json
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from queue import SimpleQueue

import numpy as np
import vosk
from conversation import ResponseVoice, inputs, turn
from fixtures import FRAME, RATE


def decode(recognizer, incoming):
    """Finalize every internal segment, then any remainder at the VAD edge."""
    digest = hashlib.sha256()
    pieces = []
    while (chunk := incoming.get()) is not None:
        digest.update(chunk)
        pcm = np.rint(np.clip(chunk, -1, 1) * 32767).astype("<i2").reshape(-1, FRAME)
        for frame in pcm:
            if recognizer.AcceptWaveform(frame.tobytes()):
                pieces.append(json.loads(recognizer.Result())["text"])
    pieces.append(json.loads(recognizer.FinalResult())["text"])
    return digest.hexdigest(), " ".join(pieces).strip()


def trial(model, pool, binary, row, mic, synth, mode, exchange=None):
    incoming = SimpleQueue()
    decoder = vosk.KaldiRecognizer(model, RATE)
    future = pool.submit(decode, decoder, incoming)
    streamed = mode == "stream"
    finished = False

    def recognize(clip):
        nonlocal finished
        if not streamed:
            incoming.put(clip.copy())
        incoming.put(None)
        finished = True
        _, text = future.result()
        return {"text": text, "language": "en"}

    def push(chunk):
        # Make a bounded copy of the samples that have arrived by now. The
        # decoder never sees the remainder of the memory-mapped fixture.
        incoming.put(chunk.copy())

    try:
        answer = turn(
            binary, row, mic, recognize, synth, push if streamed else None, exchange
        )
    finally:
        if not finished:
            incoming.put(None)
    digest, _ = future.result()
    return dict(answer, mode=mode, clipSha=digest)


def main(root, binary, model_path, limit):
    data, rows = inputs(root)
    selected = [r for r in rows if r["language"] == "en"][:limit]
    if not selected:
        raise ValueError("no English cases selected")
    vosk.SetLogLevel(-1)
    model = vosk.Model(str(model_path))
    synth = ResponseVoice()
    with ThreadPoolExecutor(max_workers=1) as pool:
        # Warm the decoder and synthesizer once on non-fixture input. The
        # same workers and model then serve both arms in alternating order.
        begin = time.monotonic()
        warm = SimpleQueue()
        warm.put(np.zeros(RATE, dtype="<f4"))
        warm.put(None)
        _, words = pool.submit(decode, vosk.KaldiRecognizer(model, RATE), warm).result()
        if words:
            raise ValueError("decoder returned words on silence")
        synth.render("en", "Ready.", lambda: (time.monotonic() - begin) * 1000, 0, 0)
        print("warmup seconds", round(time.monotonic() - begin, 2), file=sys.stderr)
        for index, row in enumerate(selected):
            offset = row["offset"] // 8
            mic = data[offset : offset + row["samples"], 0]
            modes = ["batch", "stream"]
            if index % 2:
                modes.reverse()
            pair = [trial(model, pool, binary, row, mic, synth, mode) for mode in modes]
            a, b = pair
            if a["validEndpoint"] != b["validEndpoint"] or (
                a["validEndpoint"] and a["clipSha"] != b["clipSha"]
            ):
                raise ValueError("paired PCM mismatch")
            print(json.dumps(pair), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("binary")
    parser.add_argument("model_path", type=Path)
    parser.add_argument("--limit", type=int)
    main(**vars(parser.parse_args()))
