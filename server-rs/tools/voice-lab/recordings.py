"""Prepare optional published vehicle sounds and read speech in private scratch.

Only fetch URLs from the pinned source list. Verify a file before decoding
it, and never extract paths supplied by an archive. The speech selections
exclude repeated prompts within each language across both cohorts.
"""

import argparse
import csv
import hashlib
import json
import os
import re
import shutil
import subprocess
import tarfile
import tempfile
import wave
import zipfile
from pathlib import Path

SOURCES = json.loads(Path(__file__).with_suffix(".json").read_text())
RATE = 16_000


def check(path, expected):
    with path.open("rb") as f:
        actual = hashlib.file_digest(f, "sha256").hexdigest()
    if actual != expected:
        raise ValueError(f"{path} has SHA256 {actual}, expected {expected}")


def put(path, raw):
    """Write a new file whole or not at all: a run stopped halfway leaves nothing the next one refuses."""
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".part-") as part:
        part.write(raw)
        part.flush()
        os.link(part.name, path)


def acquire(path, url, expected, offline, *, limit=300_000_000):
    if not path.exists():
        if offline:
            raise FileNotFoundError(path)
        with tempfile.TemporaryDirectory(dir=path.parent) as folder:
            tmp = Path(folder) / "download"
            subprocess.run(
                [
                    "curl",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "-fsSL",
                    "--retry",
                    "2",
                    "--connect-timeout",
                    "15",
                    # A minute without a byte is a dead connection, however large the file.
                    "--speed-limit",
                    "1",
                    "--speed-time",
                    "60",
                    "--max-filesize",
                    str(limit),
                    url,
                    "-o",
                    tmp,
                ],
                check=True,
            )
            check(tmp, expected)
            os.link(tmp, path)
    else:
        check(path, expected)


def check_samples(path, expected):
    with wave.open(str(path)) as audio:
        if (audio.getnchannels(), audio.getsampwidth(), audio.getframerate()) != (
            1,
            2,
            RATE,
        ):
            raise ValueError(f"unexpected sample format in {path}")
        raw = audio.readframes(audio.getnframes())
        if (
            len(raw) != 2 * audio.getnframes()
            or hashlib.sha256(raw).hexdigest() != expected
        ):
            raise ValueError(f"sample digest changed for {path}, check decoder version")


def ambient(root, offline, *, group="ambient"):
    for name, record in SOURCES[group].items():
        archive = name == "cabin"
        source = root / (name + (".zip" if archive else ".mp3"))
        acquire(source, record["source"], record["sha256"], offline)
        wav = root / (name + ".wav")
        if not wav.exists():
            with tempfile.TemporaryDirectory(dir=root) as folder:
                tmp = Path(folder) / "audio.wav"
                if archive:
                    with zipfile.ZipFile(source) as file:
                        item = file.getinfo("TCAR/ch01.wav")
                        if item.file_size > 20_000_000:
                            raise ValueError("unexpected channel length")
                        with file.open(item) as src, tmp.open("xb") as dest:
                            shutil.copyfileobj(src, dest)
                else:
                    subprocess.run(
                        [
                            "ffmpeg",
                            "-nostdin",
                            "-n",
                            "-loglevel",
                            "error",
                            "-threads",
                            "1",
                            "-i",
                            source,
                            "-map",
                            "0:a:0",
                            "-ar",
                            str(RATE),
                            "-ac",
                            "1",
                            "-c:a",
                            "pcm_s16le",
                            tmp,
                        ],
                        check=True,
                    )
                check_samples(tmp, record["samples"])
                os.link(tmp, wav)
        else:
            check_samples(wav, record["samples"])
        print(wav.name, record["credit"], record["license"])


def select(path, locale, salt, excluded, strata):
    with path.open(encoding="utf-8", newline="") as f:
        rows = list(csv.reader(f, delimiter="\t", quoting=csv.QUOTE_NONE))
    if any(len(row) != 7 for row in rows):
        raise ValueError(f"unexpected columns in {path}")
    rows.sort(key=lambda row: hashlib.sha256((salt + "/" + row[1]).encode()).digest())
    for lo, hi, size in strata:
        for label in ["MALE", "FEMALE"]:
            taken = 0
            for row in rows:
                count = int(row[5])
                if (
                    not lo * RATE <= count < hi * RATE
                    or row[6] != label
                    or row[0] in excluded
                ):
                    continue
                if not re.fullmatch(r"[0-9]+[.]wav", row[1]):
                    raise ValueError("unexpected speech filename")
                yield {
                    "language": locale,
                    "file": row[1],
                    "prompt": row[0],
                    "samples": count,
                    "bin": [lo, hi],
                    "label": label,
                }
                excluded.add(row[0])
                taken += 1
                if taken == size:
                    break
            if taken != size:
                raise ValueError(f"incomplete duration stratum in {path}")


def extract(archive, output, selected):
    output.mkdir(exist_ok=True)
    wanted = {record["file"]: record["samples"] for record in selected}
    if len(wanted) != len(selected):
        raise ValueError("repeated speech file")
    with tarfile.open(archive, "r|gz") as file:
        for item in file:
            name = Path(item.name).name
            if name not in wanted:
                continue
            samples = wanted.pop(name)
            if not item.isfile() or item.size > samples * 4 + 4096:
                raise ValueError(f"unexpected member for {name}")
            with file.extractfile(item) as src:
                raw = src.read()
            if len(raw) != item.size or raw[:4] != b"RIFF" or raw[8:12] != b"WAVE":
                raise ValueError(f"invalid WAV for {name}")
            path = output / name
            if path.exists():
                if path.read_bytes() != raw:
                    raise ValueError(f"recording changed at {path}")
            else:
                put(path, raw)
    if wanted:
        raise ValueError(f"{len(wanted)} missing recordings")


def additional(root, offline, *, drives=False):
    """Keep the dev and training checks separate from the first two sets."""
    revision = SOURCES["fleursRevision"]
    if drives:
        group, name, split = "driveSpeech", "unseen", "train"
        salt, upper = "voice-continuous-59", 12
        expected = "f85ef14f72559bb4b8fcded7e26b74fe8784046eecb1c8b1a46a14254ad54bfe"
    else:
        group, name, split = "additionalSpeech", "independent", "dev"
        salt, upper = "voice-independent-53", 16
        expected = "0cfa2631e6f474e5ed0c4a9d7adc4ab47e5c83da41afec2c903f14304566ee66"
    rows = []
    excluded = set()
    for locale, checksums in SOURCES[group].items():
        url = f"https://huggingface.co/datasets/google/fleurs/resolve/{revision}/data/{locale}"
        labels = root / f"{locale}-{split}.tsv"
        archive = root / f"{locale}-{split}.tar.gz"
        acquire(labels, f"{url}/{split}.tsv", checksums["tsv"], offline)
        acquire(
            archive,
            f"{url}/audio/{split}.tar.gz",
            checksums["archive"],
            offline,
            limit=checksums.get("bytes", 300_000_000),
        )
        selected = list(select(labels, locale, salt, excluded, [(3, upper, 12)]))
        extract(archive, root / locale, selected)
        rows.extend(selected)
        print(locale, len(selected), "verified audio files", flush=True)
    dst = root / f"{name}.json"
    encoded = json.dumps(rows, indent=2).encode()
    if hashlib.sha256(encoded).hexdigest() != expected:
        raise ValueError("speech selection changed")
    if not dst.exists():
        put(dst, encoded)
    check(dst, expected)
    print(len(rows), "verified FLEURS recordings", split)


# Additional training-set selections exclude every prompt ID used in
# earlier groups, including IDs that appear in both language archives.
COHORTS = {
    "transfer": (
        "voice-transfer-105",
        [(3, 6, 4), (6, 9, 4), (9, 12, 4)],
        "aa094bab497a2edc386381ffd00ac64985ff0c05594d258130436a714459970a",
    ),
    "gust": (
        "voice-gust-115",
        [(3, 6, 4), (6, 9, 4), (9, 12, 4)],
        "c216e4da15117e54be9958b7bc6cc27f41703649d4a3494b19f805274c22aed1",
    ),
    "correction": (
        "voice-shared-road-134",
        [(3, 7, 4), (7, 9, 4), (9, 12, 4)],
        "54f62f3729b038641aca87d85ea138b84b63ccab49098e4b8af5e465e4b39fd7",
    ),
}


def transfer(root, offline, name="transfer"):
    """Draw a frozen group after all of its prerequisites are present."""
    salt, strata, expected = COHORTS[name]
    earlier = {
        "discovery.json": "e488f71c170f6613376ce2366f5052db311e76165fb9d0738711817931c2c3cb",
        "validation.json": "8372886c5ab2c0011330d66b94d0d5194276572c3787aee858c1d47bb854c382",
        "independent.json": "0cfa2631e6f474e5ed0c4a9d7adc4ab47e5c83da41afec2c903f14304566ee66",
        "unseen.json": "f85ef14f72559bb4b8fcded7e26b74fe8784046eecb1c8b1a46a14254ad54bfe",
    }
    for previous, (_, _, checksum) in COHORTS.items():
        if previous == name:
            break
        earlier[previous + ".json"] = checksum
    excluded = set()
    for key, checksum in earlier.items():
        manifest = root / key
        check(manifest, checksum)
        excluded.update(item["prompt"] for item in json.loads(manifest.read_text()))
    selected = []
    for locale in ("nb_no", "en_us"):
        labels = root / (locale + "-train.tsv")
        archive = root / (locale + "-train.tar.gz")
        source = SOURCES["driveSpeech"][locale]
        check(labels, source["tsv"])
        check(archive, source["archive"])
        group = list(select(labels, locale, salt, excluded, strata))
        extract(archive, root / locale, group)
        selected.extend(group)
    destination = root / (name + ".json")
    encoded = json.dumps(selected, indent=2).encode()
    if hashlib.sha256(encoded).hexdigest() != expected:
        raise ValueError(f"unexpected {name} selection")
    if not destination.exists():
        put(destination, encoded)
    check(destination, expected)
    if name == "transfer":
        ambient(root, offline, group="transferAmbient")
    print(len(selected), "previously unused FLEURS clips")


def speech(root, offline):
    revision = SOURCES["fleursRevision"]
    cohorts = {"discovery": "voice-holdout-36", "validation": "voice-validation-40"}
    manifests = {name: [] for name in cohorts}
    for locale, checksums in SOURCES["speech"].items():
        url = f"https://huggingface.co/datasets/google/fleurs/resolve/{revision}/data/{locale}"
        labels = root / (locale + "-test.tsv")
        archive = root / (locale + "-test.tar.gz")
        acquire(labels, url + "/test.tsv", checksums["tsv"], offline)
        acquire(archive, url + "/audio/test.tar.gz", checksums["archive"], offline)
        excluded = set()
        subset = []
        for name, salt in cohorts.items():
            # The discovery set balances duration as well as language and
            # the two corpus labels. Few long Norwegian male clips remain.
            # Preserve disjoint prompts, with a single 3–16 s validation bin.
            strata = (
                [(3, 7, 4), (7, 11, 4), (11, 16, 4)]
                if name == "discovery"
                else [(3, 16, 12)]
            )
            selected = list(select(labels, locale, salt, excluded, strata))
            manifests[name].extend(selected)
            subset.extend(selected)
        extract(archive, root / locale, subset)
    for name, rows in manifests.items():
        path = root / f"{name}.json"
        encoded = json.dumps(rows, indent=2).encode()
        if not path.exists():
            put(path, encoded)
        check(path, hashlib.sha256(encoded).hexdigest())
        print(name, len(rows), "FLEURS clips", hashlib.sha256(encoded).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument(
        "source",
        choices=["speech", "ambient", "both", "independent", "drives", *COHORTS],
    )
    parser.add_argument(
        "--offline", action="store_true", help="use verified local archives only"
    )
    args = parser.parse_args()
    os.umask(0o077)
    args.root.mkdir(exist_ok=True)
    if args.source in ("ambient", "both"):
        ambient(args.root, args.offline)
    if args.source in ("speech", "both"):
        speech(args.root, args.offline)
    if args.source in ("independent", "drives"):
        additional(args.root, args.offline, drives=args.source == "drives")
    if args.source in COHORTS:
        transfer(args.root, args.offline, args.source)
