"""Run the builder against made-up downloads. No network or real signing keys."""
import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile

import pytest
import yaml


TOOLS = Path(__file__).resolve().parents[1]
ROOT = TOOLS.parents[1]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


@pytest.mark.parametrize("host,arch,goos,goarch", [
    ("linux", "x86_64", "linux", "amd64"), ("linux", "aarch64", "linux", "arm64"),
    ("macos", "x86_64", "darwin", "amd64"), ("macos", "aarch64", "darwin", "arm64"),
])
def test_verified_pair_in_host_archive(tmp_path, host, arch, goos, goarch):
    builder = tmp_path / "bundle-hotseat"
    shutil.copy2(TOOLS / builder.name, builder)
    version = next(line.split("=")[1] for line in builder.read_text().splitlines() if line.startswith("version="))
    source = tmp_path / f"hotseat_{version}_{goos}_{goarch}.tar.gz"
    with tarfile.open(source, "w:gz") as archive:
        for name, content in (("hotseat", b"test binary"), ("LICENSE", b"test licence"), ("THIRD_PARTY_NOTICES", b"notice")):
            item = tarfile.TarInfo(name)
            item.size = len(content)
            archive.addfile(item, io.BytesIO(content))
    manifest = tmp_path / "SHA256SUMS"
    manifest.write_text(f"{sha(source)}  {source.name}\n")
    (tmp_path / "hotseat.sha256").write_text(sha(manifest))
    fake = tmp_path / "curl"
    fake.write_text("""#!/bin/bash
set -eu
url="${!#}"
[[ "$url" == "https://github.com/Maxteabag/hotseat/releases/download/v$VERSION/"* ]]
cp "$SOURCE/${url##*/}" .
""")
    fake.chmod(0o755)
    dest = tmp_path / "server-rs/target/release"
    dest.mkdir(parents=True)
    env = dict(PATH=f"{tmp_path}:/usr/bin:/bin", SOURCE=str(tmp_path), VERSION=version, TMPDIR=str(tmp_path))
    def fetch():
        return subprocess.run([builder, dest, host, arch], env=env, capture_output=True)
    assert fetch().returncode == 0
    assert os.access(dest / "pod-hotseat", os.X_OK)
    assert (dest / "hotseat.LICENSE").read_bytes() == b"test licence"
    for binary in ("clarp-host", "clarp-shim"):
        (dest / binary).write_text(binary)
    workflow = yaml.safe_load((ROOT / ".github/workflows/host-release.yml").read_text())
    steps = workflow["jobs"]["build"]["steps"]
    script = next(s["run"] for s in steps if s.get("name") == "Package")
    script = script.replace("${{ matrix.os }}", host).replace("${{ matrix.arch }}", arch)
    subprocess.run(["bash", "-ec", script], cwd=tmp_path, env=dict(env, TARGET="", GITHUB_SHA="a"*40), check=True)
    with tarfile.open(tmp_path / f"clarp-host-{arch}-{host}.tar.gz") as archive:
        sums = archive.extractfile("SHA256SUMS").read().decode()
        for binary in ("pod-hotseat", "hotseat.LICENSE","hotseat.NOTICES"):
            payload = archive.extractfile(binary).read()
            assert f"{hashlib.sha256(payload).hexdigest()}  {binary}" in sums
    source.write_bytes(b"wrong archive")
    assert fetch().returncode != 0
    manifest.write_text(f"{sha(source)}  {source.name}\n")
    assert b"SHA256SUMS: FAILED" in fetch().stdout
