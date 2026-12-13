"""Portable neural comparison, not a reproduction of the iOS CoreML weights."""

import argparse
import json
import sys
from pathlib import Path

import numpy as np
import onnxruntime as ort


def probabilities(root):
    (path,) = Path(sys.prefix).glob(
        "lib/python*/site-packages/silero_vad/data/silero_vad.onnx"
    )
    opts = ort.SessionOptions()
    opts.intra_op_num_threads = opts.inter_op_num_threads = 1
    model = ort.InferenceSession(str(path), opts, providers=["CPUExecutionProvider"])
    pcm = np.memmap(root / "audio.f32", mode="r", dtype="<f4").reshape(-1, 2)
    rate = np.array(16000, dtype=np.int64)
    with (root / "neural.jsonl").open("w") as out:
        for line in (root / "cases.jsonl").read_text().splitlines():
            case = json.loads(line)
            offset = case["offset"] // 8
            x = pcm[offset : offset + case["samples"], 0]
            state = np.zeros((2, 1, 128), dtype="f")
            x = np.pad(x, (64, 0))
            scores = []
            for i in range(0, len(x) - 575, 512):
                score, state = model.run(
                    None, {"input": x[None, i : i + 576], "state": state, "sr": rate}
                )
                scores.append(round(float(score.item()), 6))
            print(json.dumps(scores), file=out)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("root", type=Path)
    probabilities(p.parse_args().root)
