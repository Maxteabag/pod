"""Optional offline alignment worker. No recognized text leaves this process."""

import hashlib
import json
import re
import sys

import numpy as np
from faster_whisper import WhisperModel


def align(model, row, samples):
    segments, _ = model.transcribe(
        samples,
        beam_size=1,
        temperature=0.0,
        condition_on_previous_text=False,
        language=row["language"],
        word_timestamps=True,
        vad_filter=False,
    )
    words = [
        word
        for part in segments
        for word in part.words or []
        if re.search(r"\w", word.word)
    ]
    tokens = re.findall(r"\w+", " ".join(w.word for w in words).casefold())
    suffix = hashlib.sha256(" ".join(tokens[-2:]).encode()).hexdigest()
    return {
        "words": len(words),
        "matched": len(tokens) > 1 and suffix == row["suffix"],
        "modelEnd": round(words[-1].end * 16000) if words else None,
        "prob": round(float(words[-1].probability), 4) if words else None,
    }


if __name__ == "__main__":
    local = WhisperModel(
        "tiny",
        device="cpu",
        compute_type="int8",
        cpu_threads=1,
        download_root="asr",
        local_files_only=True,
    )
    print("ready", flush=True)
    while line := sys.stdin.buffer.readline():
        header = json.loads(line)
        count = header["samples"]
        if not 0 < count < 16_000 * 20:
            raise ValueError("invalid recording length")
        raw = sys.stdin.buffer.read(count * 4)
        if len(raw) != count * 4:
            raise ValueError("truncated speech")
        print(
            json.dumps(align(local, header, np.frombuffer(raw, dtype="<f4"))),
            flush=True,
        )
