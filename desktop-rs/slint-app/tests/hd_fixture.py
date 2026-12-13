"""Prepare a private, reusable hd-timings clip and its checked .mp4.json sidecar.

On the Linux test worker, from desktop-rs, after staging the release test binary,

    scratch=$(mktemp -d)
    export CLARP_CHECK_PROFILE=release
    clip=$(python3 slint-app/tests/hd_fixture.py hd --dir "$scratch")
    CLARP_HD_CLIP="$clip" bash slint-app/tests/check.sh hd-timings "$scratch/run"

Use another output directory and the same input pair to compare releases.
The path printed on success names the MP4. Keep the JSON beside it.
"""

import argparse
from fractions import Fraction
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

# Width, height, fps, target video kb/s. Six seconds at 17 Mb/s leaves
# room for the VBV, audio and container within the 16 MiB slab cache.
PROFILES = {
    "hd": (1280, 720, 60, 5000),
    "fhd": (1920, 1080, 30, 9000),
    "uhd": (3840, 2160, 30, 17000),
}
SECONDS = 6
FFMPEG = ["ffmpeg", "-nostdin", "-v", "error", "-xerror",
          "-filter_threads", "2", "-filter_complex_threads", "2"]


def stamp(width):
    # 720p design units. Two complementary edges per bit plus even parity.
    def box(x, y, w, h, color):
        x, y, w, h = [v * width // 1280 for v in (x, y, w, h)]
        return f"drawbox=x={x}:y={y}:w={w}:h={h}:c={color}:t=fill"

    filters = [box(128, 312, 1024, 96, "black")]
    bits = [f"bitand(n,{1 << i})/{1 << i}" for i in range(9)]
    for i, value in enumerate(bits + ["mod(" + "+".join(bits) + ",2)"]):
        for y, enabled in [(312, value), (360, f"eq({value},0)")]:
            filters.append(box(208 + 96 * i, y, 48, 48, "white") + f":enable='{enabled}'")
    return ",".join(filters)


def encode(path, width, height, fps, kbps, gop):
    # Single fixed input clock. No wall-clock seed, devices or audio output.
    subprocess.run(FFMPEG + [
        "-threads", "1", "-f", "lavfi", "-i", f"testsrc2=size={width}x{height}:rate={fps}:duration={SECONDS}",
        "-threads", "1", "-f", "lavfi", "-i", f"sine=frequency=440:sample_rate=48000:duration={SECONDS}",
        "-vf", stamp(width), "-c:v", "libx264", "-threads:v", "4", "-preset", "veryfast",
        "-x264-params", "lookahead-threads=1:open-gop=0", "-pix_fmt", "yuv420p",
        "-g", str(gop), "-sc_threshold", "0", "-b:v", f"{kbps}k",
        "-maxrate", f"{kbps}k", "-bufsize", f"{kbps}k",
        "-af", "volume=0.05", "-c:a", "aac", "-threads:a", "1", "-b:a", "96k",
        "-movflags", "+faststart", "-n", str(path),
    ], check=True, timeout=600)


def verify(path, width, height, fps, gop):
    size = path.stat().st_size
    if not (2 * 524288 < size <= 16 << 20):
        raise ValueError(f"expected at least three slabs and <=16 MiB, got {size} bytes")
    probe = ["ffprobe", "-v", "error", "-threads", "2", "-of", "json"]
    streams = json.loads(subprocess.check_output(probe + ["-show_streams", str(path)], timeout=60))["streams"]
    video, audio = streams
    if (video["codec_name"], video["width"], video["height"], video["pix_fmt"],
            Fraction(video["avg_frame_rate"])) != ("h264", width, height, "yuv420p", fps):
        raise ValueError("unexpected video stream")
    if (audio["codec_name"], audio["sample_rate"]) != ("aac", "48000") or abs(float(audio["duration"]) - SECONDS) > .025:
        raise ValueError("unexpected audio stream")
    frames = json.loads(subprocess.check_output(probe + [
        "-select_streams", "v:0", "-show_frames", "-show_entries", "frame=pts,key_frame", str(path)
    ], timeout=300))["frames"]
    count = fps * SECONDS
    if len(frames) != count:
        raise ValueError(f"expected {count} frames, got {len(frames)}")
    tick = Fraction(video["time_base"])
    for n, frame in enumerate(frames):
        if frame["pts"] * tick != Fraction(n, fps) or frame["key_frame"] != int(n % gop == 0):
            raise ValueError(f"bad PTS or keyframe at {n}: {frame}")

    # Crop before scaling; at most 361 x 512 x 48 gray bytes (~8.5 MiB)
    # across the entire run, including one extra frame to detect overrun.
    crop = "crop=iw*4/5:ih*2/15:iw/10:ih*13/30,scale=512:48,format=gray"
    pixels = subprocess.check_output(FFMPEG + [
        "-threads:v", "2", "-i", str(path), "-map", "0:v:0", "-vf", crop,
        "-fps_mode", "passthrough", "-frames:v", str(count + 1), "-threads:v", "1", "-f", "rawvideo", "-"
    ], timeout=300)
    if len(pixels) != count * 512 * 48:
        raise ValueError("wrong decoded picture count")
    for n in range(count):
        word = n | ((bin(n).count("1") % 2) << 9)
        for bit in range(10):
            for row in range(2):
                i = (n * 48 + 12 + row * 24) * 512 + 40 + bit * 48
                white = ((word >> bit) & 1) != row
                if pixels[i - 8] > 48 or abs(pixels[i + 8] - 255 * white) > 48:
                    raise ValueError(f"bad barcode at frame {n}, bit {bit}, row {row}")
    return dict(schema="hd-timings-v1", width=width, height=height, fps=fps,
                video=video["codec_name"], audio=audio["codec_name"], time_base=str(tick),
                keyframes=[n for n, f in enumerate(frames) if f["key_frame"]],
                frames=count, gop=gop, bytes=size, sha256=hashlib.sha256(path.read_bytes()).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", choices=PROFILES)
    parser.add_argument("--gop", type=int, help="frames per GOP, default two seconds")
    parser.add_argument("--dir", type=Path, required=True, help="private directory outside the checkout")
    args = parser.parse_args()
    width, height, fps, kbps = PROFILES[args.profile]
    gop = 2 * fps if args.gop is None else args.gop
    if not 12 <= gop <= 3 * fps:
        parser.error(f"--gop must be 12..{3 * fps} frames")
    os.umask(0o077)
    folder = args.dir.resolve()
    folder.mkdir(parents=True, exist_ok=True)
    clip = folder / f"{args.profile}-g{gop}.mp4"
    sidecar = clip.with_suffix(".mp4.json")
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        staged = Path(tmp) / clip.name
        if not clip.exists():
            encode(staged, width, height, fps, kbps, gop)
        manifest = verify(clip if clip.exists() else staged, width, height, fps, gop)
        if sidecar.exists() and json.loads(sidecar.read_text()) != manifest:
            raise ValueError(f"manifest mismatch, keep paired inputs immutable: {sidecar}")
        if staged.exists():
            os.link(staged, clip)
        if not sidecar.exists():
            receipt = Path(tmp) / sidecar.name
            receipt.write_text(json.dumps(manifest, sort_keys=True) + "\n")
            os.link(receipt, sidecar)
    print(clip)


if __name__ == "__main__":
    main()
