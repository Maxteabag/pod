"""Offline recognizer worker, one little-endian Float32 clip per request."""

import json
import sys

import numpy as np
from faster_whisper import WhisperModel

model = WhisperModel(
    "tiny",
    device="cpu",
    compute_type="int8",
    cpu_threads=1,
    download_root="asr",
    local_files_only=True,
)
print("ready", flush=True)
while header := sys.stdin.buffer.readline():
    count = int(header)
    data = sys.stdin.buffer.read(count * 4)
    if len(data) != count * 4:
        raise ValueError("truncated clip")
    audio = np.frombuffer(data, dtype="<f4")
    segments, info = model.transcribe(
        audio,
        beam_size=1,
        temperature=0.0,
        condition_on_previous_text=False,
        without_timestamps=True,
        max_new_tokens=48,
    )
    print(
        json.dumps(
            {
                "text": " ".join(s.text.strip() for s in segments),
                "language": info.language,
            }
        ),
        flush=True,
    )
