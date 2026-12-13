"""Inject synthetic reference starts during a quiet or already speaking period."""

import argparse
import json
import subprocess
from itertools import product
from pathlib import Path

import numpy as np


def generate(directory):
    directory.mkdir()
    with (
        (directory / "cases.jsonl").open("x") as manifest,
        (directory / "audio.f32").open("xb") as stream,
    ):
        for delay, scale, hz, kind in product(
            [2, 3, 6, 11, 20, 49],
            [0.5, 1, 2, 4],
            [550, 830, 1200],
            ["repeat", "other", "echo"],
        ):
            idx = np.arange(80 * 320)
            voice = 0.09 * np.sin(idx * hz * 2 * np.pi / 16000)
            mic = voice.copy()
            mic[: delay * 320] *= scale
            far = (
                voice.copy()
                if kind != "other"
                else 0.12 * np.sin(idx * 365 * 2 * np.pi / 16000)
            )
            far[: delay * 320] = 0
            if kind == "echo":
                mic[: delay * 320] = 0
            mic[45 * 320 :] = 0
            r = {
                "samples": len(mic),
                "offset": stream.tell(),
                "kind": kind,
                "frequency": hz,
                "delay": delay,
                "scale": scale,
            }
            print(json.dumps(r), file=manifest)
            np.column_stack([mic, far]).astype("<f4").tofile(stream)


def compare(root, rust, swift):
    rows = [json.loads(x) for x in (root / "cases.jsonl").read_text().splitlines()]
    chunks = "".join(f"{r['samples']}\n" for r in rows).encode()

    def run(binary):
        return subprocess.check_output([binary, str(root / "audio.f32")], input=chunks)

    host = np.frombuffer(run(rust), "<f4").reshape(len(rows), 80, 5)
    phone = np.frombuffer(run(swift), "i1").reshape(len(rows), 80, 2)
    h = host[:, :, [0, 4]]
    h[:, :, 1] /= 20
    equal = (h == phone).all(axis=2)
    changes = np.flatnonzero(np.any(~equal, axis=1))
    print(
        "measure",
        len(rows),
        "cases",
        equal.size,
        "frames",
        len(changes),
        "clips differ",
        int((~equal).sum()),
        "frames differ",
        flush=True,
    )
    for i in changes[:4]:
        print(
            rows[i],
            "rust edges",
            np.flatnonzero(h[i, :, 0]),
            "swift edges",
            np.flatnonzero(phone[i, :, 0]),
            flush=True,
        )
    for case, measure in zip(rows, phone, strict=True):
        if case["kind"] == "echo" and np.any(measure[:, 0] > 0):
            raise ValueError(
                f"playback alone opened the microphone at {case['offset']}"
            )
    return len(changes)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("rust")
    p.add_argument("swift")
    p.add_argument("--make", action="store_true")
    args = p.parse_args()
    d = Path("late-reference")
    if args.make:
        generate(d)
    if compare(d, args.rust, args.swift):
        raise ValueError("cross-language mismatch on delayed reference")
