"""A fresh 16 kHz mono mSBC encoder and decoder per microphone clip.

Run with PyAV 19.1.0. Preserve the original labels and reference column.
Codec delay stays inside the sample-clock timing. No Bluetooth transport,
hardware processing or simulation of lost packets is involved.
"""

import argparse
import hashlib
import json
from fractions import Fraction
from pathlib import Path

import av
import numpy as np

RATE = 16_000
BLOCK = 120


def convert(x):
    encoder = av.CodecContext.create("sbc", "w")
    encoder.sample_rate = RATE
    encoder.layout = "mono"
    encoder.format = "s16"
    encoder.options = {"msbc": "true"}
    encoder.open()
    if encoder.options or encoder.frame_size != BLOCK:
        raise RuntimeError("mSBC mode was not applied")
    decoder = av.CodecContext.create("sbc", "r")
    # The raw payload has no container header to supply the input rate.
    decoder.sample_rate = RATE
    decoder.layout = "mono"
    padding = (-len(x)) % BLOCK + 2 * BLOCK
    samples = np.rint(np.pad(x, (0, padding)) * 32767).clip(-32768, 32767).astype("<i2")
    source = av.AudioFrame.from_ndarray(
        samples.reshape(1, -1), format="s16", layout="mono"
    )
    source.sample_rate = RATE
    source.time_base = Fraction(1, RATE)
    source.pts = 0
    pcm = np.empty_like(samples)
    sent = 0
    for packet in [*encoder.encode(source), *encoder.encode(None)]:
        payload = bytes(packet)
        if len(payload) != 57 or payload[0] != 0xAD:
            raise RuntimeError(f"non-mSBC frame: {len(payload)} bytes at {sent}")
        frames = decoder.decode(av.Packet(payload))
        if (
            len(frames) != 1
            or frames[0].samples != BLOCK
            or frames[0].sample_rate != RATE
        ):
            raise RuntimeError("unexpected decoded audio format")
        pcm[sent : sent + BLOCK] = frames[0].to_ndarray().reshape(-1)
        sent += BLOCK
    if decoder.decode(None) or sent != len(samples):
        raise RuntimeError("mSBC round trip lost samples")
    return pcm[: len(x)].astype(np.float32) / 32768


def calibrate():
    probes = []
    for seed in [25, 154, 662]:
        x = np.random.default_rng(seed).uniform(-0.4, 0.4, RATE // 2)
        y = convert(x).astype(float)
        ref = x[256:-256]
        corr = [
            np.dot(ref, block) / (np.linalg.norm(ref) * np.linalg.norm(block))
            for lag in range(241)
            for block in [y[256 + lag : len(y) - 256 + lag]]
        ]
        peak = int(np.argmax(corr))
        if not 0 < peak < 240 or not corr[peak] > 0.5:
            raise ValueError("uncertain codec delay")
        probes.append(
            {
                "seed": seed,
                "delaySamples": peak,
                "correlation": round(float(corr[peak]), 5),
            }
        )
    if len({r["delaySamples"] for r in probes}) != 1:
        raise ValueError("codec probes disagree on delay")
    return probes


def generate(source, root, limit=None):
    probes = calibrate()
    delay = probes[0]["delaySamples"]
    meta = {
        "pyav": av.__version__,
        "libavcodec": av.library_versions["libavcodec"],
        "sampleRate": RATE,
        "packetSamples": BLOCK,
        "packetBytes": 57,
        "sync": "ad",
        "calibration": probes,
    }
    print(json.dumps(meta), flush=True)
    if source is None and root is None:
        return
    if not source or not root:
        raise ValueError("supply both the source and output directories")
    cases = [
        json.loads(line) for line in (source / "cases.jsonl").read_text().splitlines()
    ]
    if limit is not None:
        cases = cases[:limit]
    if not cases or len(cases) % 2:
        raise ValueError("expected complete speech/control pairs")
    data = np.memmap(source / "audio.f32", dtype="<f4", mode="r").reshape(-1, 2)
    root.mkdir()
    digest = hashlib.sha256()
    deviations = []
    clipped = total = 0
    with (
        (root / "cases.jsonl").open("x") as manifest,
        (root / "audio.f32").open("xb") as audio,
    ):
        for idx, (pos, neg) in enumerate(zip(cases[::2], cases[1::2], strict=True)):
            if (
                not pos["speech"]
                or neg["speech"]
                or dict(pos, speech=False, offset=neg["offset"]) != neg
            ):
                raise ValueError("unpaired label")
            pair = []
            for row in (pos, neg):
                a = row["offset"] // 8
                if audio.tell() != row["offset"]:
                    raise ValueError("misaligned data")
                signal = data[a : a + row["samples"]]
                y = convert(signal[:, 0])
                pair.append(y)
                total += len(y)
                clipped += int(np.sum(np.abs(y) >= 32767 / 32768))
                output = np.column_stack((y, signal[:, 1])).astype("<f4").tobytes()
                audio.write(output)
                digest.update(output)
                print(json.dumps(row), file=manifest)
            # This difference includes nonlinear coding artifacts. Do not
            # relabel it as the original pre-codec signal-to-noise ratio.
            if pos["snr"] is not None:
                window = slice(pos["start"] + delay, pos["end"] + delay)
                a, b = [q[window].astype(float) for q in pair]
                d = 10 * np.log10(np.sum((a - b) ** 2) / np.sum(b * b))
                if not np.isfinite(d):
                    raise ValueError("nonfinite pair difference")
                deviations.append(float(d) - pos["snr"])
            if idx % 36 == 35:
                print("clips", 2 * (idx + 1), flush=True)
    meta.update(
        cases=len(cases),
        samples=total,
        railSamples=clipped,
        sha256=digest.hexdigest(),
        pairedDifferenceDeltaDb=np.round(
            np.percentile(deviations, [0, 5, 50, 95, 100]), 5
        ).tolist()
        if deviations
        else [],
    )
    (root / "codec.json").write_text(json.dumps(meta, indent=2))
    print(json.dumps(meta), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("source", type=Path, nargs="?")
    parser.add_argument("root", type=Path, nargs="?")
    parser.add_argument("--limit", type=int)
    generate(**vars(parser.parse_args()))
