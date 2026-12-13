#!/usr/bin/env python3
"""Stage a frozen build for a one-shot, isolated native UI integration test.

The launcher accepts image and daemon identities, never a Host URL or token.
It does not start a service until it has inspected the exact container and both
fresh mount paths. Only the non-secret receipts leave the fixture.
"""

import argparse
import hashlib
import json
import os
import re
import secrets
import shutil
import socket
import subprocess
import tempfile
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[2]
DOCKER = ["/usr/bin/docker", "--host=unix:///var/run/docker.sock"]


def docker(*args):
    return subprocess.check_output(
        [*DOCKER, *args],
        text=True,
        env={
            "PATH": "/usr/bin:/bin",
            "HOME": "/nonexistent",
            "DOCKER_CONFIG": "/nonexistent",
        },
    ).strip()


def verify_vm(args):
    if not __debug__:
        raise RuntimeError("fixture checks require Python assertions")
    assert socket.gethostname() == args.machine
    assert Path("/etc/machine-id").read_text().strip() == args.machine_id
    assert Path("/var/run/docker.sock").is_socket()
    assert (
        docker("info", "--format", "{{.ID}} {{.Name}}")
        == f"{args.daemon} {args.machine}"
    )
    assert re.fullmatch(r"sha256:[a-f0-9]{64}", args.image)
    assert docker("image", "inspect", "--format", "{{.Id}}", args.image) == args.image


def stage(root, ui):
    root.mkdir()
    lib = root / "lib"
    lib.mkdir()
    files = [
        "server-rs/target/debug/clarp-host",
        "server-rs/target/debug/clarp-shim",
        "org-rs/target/debug/pod-org-host",
        "scripts/pod-ctl",
        "contract/fixtures/pod-labs-command.json",
        "server-rs/tools/native-ui-lab.py",
    ]
    if ui:
        files.append("desktop-rs/target/debug/clarp-slint")
        shutil.copytree("/usr/share/fonts/truetype/dejavu", root / "fonts")
        (root / "fonts.conf").write_text("""<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig><dir>/opt/pod/fonts</dir><cachedir>/tmp/fonts</cachedir></fontconfig>""")
    hashes = {}
    for path in files:
        src = SOURCE / path
        dest = root / src.name
        shutil.copy2(src, dest)
        with dest.open("rb") as f:
            hashes[path] = hashlib.file_digest(f, "sha256").hexdigest()
        if "/target/" not in path:
            continue
        lines = subprocess.check_output(["ldd", str(dest)], text=True)
        assert "not found" not in lines
        for match in re.finditer(r"\s(\S+) => (/\S+) ", lines):
            name, location = match.groups()
            if name in {
                "libc.so.6",
                "libm.so.6",
                "libpthread.so.0",
                "libdl.so.2",
                "librt.so.1",
            }:
                continue
            assert "/" not in name and Path(location).resolve().is_relative_to(
                "/usr/lib"
            )
            if not (lib / name).exists():
                shutil.copy2(location, lib / name)
    return hashes


def attest(cid, nonce, image, build, data):
    row = json.loads(docker("inspect", cid))[0]
    host = row["HostConfig"]
    assert row["Id"] == cid and row["Image"] == image
    assert (
        row["Name"] == "/native-ui-" + nonce
        and row["Config"]["Labels"]["pod.native-lab"] == nonce
    )
    assert row["Config"]["User"] == f"{os.getuid()}:{os.getgid()}"
    assert row["Config"]["Cmd"] == ["python3", "-I", "-B", "/opt/pod/native-ui-lab.py"]
    assert (
        host["NetworkMode"] == "none"
        and host["ReadonlyRootfs"]
        and not host["Privileged"]
    )
    assert not host["PidMode"] and not host["Devices"] and not host["VolumesFrom"]
    mounts = {
        m["Destination"]: (m["Type"], m["Source"], m["RW"]) for m in row["Mounts"]
    }
    assert mounts == {
        "/opt/pod": ("bind", str(build), False),
        "/data": ("bind", str(data), True),
    }


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for key in ["machine", "machine-id", "daemon", "image"]:
        cli.add_argument("--" + key, required=True)
    cli.add_argument("--out", type=Path, required=True)
    cli.add_argument("--host-only", action="store_true")
    args = cli.parse_args()
    verify_vm(args)
    assert os.getuid() != 0 and not args.out.exists()
    os.umask(0o077)
    args.out.mkdir()
    name = secrets.token_hex(12)
    with tempfile.TemporaryDirectory(
        prefix="pod-native-" + name + "-", dir="/var/tmp"
    ) as temp:
        work = Path(temp)
        assert work.resolve() == work and work.stat().st_uid == os.getuid()
        build, data = work / "build", work / "data"
        data.mkdir()
        hashes = stage(build, not args.host_only)
        (args.out / "sha256.json").write_text(json.dumps(hashes, indent=2))
        cid = docker(
            "create",
            "--name",
            "native-ui-" + name,
            "--label",
            "pod.native-lab=" + name,
            "--read-only",
            "--network",
            "none",
            "--init",
            "--tmpfs",
            "/tmp:rw,nosuid,nodev,mode=1777",
            "--ulimit",
            "nofile=65536:65536",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--user",
            f"{os.getuid()}:{os.getgid()}",
            "--mount",
            f"type=bind,src={build},dst=/opt/pod,readonly",
            "--mount",
            f"type=bind,src={data},dst=/data",
            args.image,
            "python3",
            "-I",
            "-B",
            "/opt/pod/native-ui-lab.py",
        )
        assert re.fullmatch("[a-f0-9]{64}", cid)
        try:
            attest(cid, name, args.image, build, data)
            print(
                json.dumps(
                    {
                        "fixture": cid,
                        "network": "none",
                        "mode": "host" if args.host_only else "slint",
                    }
                ),
                flush=True,
            )
            with (args.out / "steps.jsonl").open("w") as log:
                run = subprocess.run(
                    [*DOCKER, "start", "-a", cid],
                    check=False,
                    env={
                        "PATH": "/usr/bin:/bin",
                        "HOME": "/nonexistent",
                        "DOCKER_CONFIG": "/nonexistent",
                    },
                    stdout=log,
                    timeout=180,
                )
            attest(cid, name, args.image, build, data)
            for file in (data / "receipts").glob("*.png"):
                if file.is_file() and not file.is_symlink():
                    shutil.copy2(file, args.out / file.name)
            desktop = data / "receipts/desktop.log"
            if desktop.exists():
                checked = [
                    s
                    for s in desktop.read_text(errors="replace").splitlines()
                    if s.startswith(
                        (
                            "ok  ",
                            "FAIL",
                            "E2E_",
                            "thread '",
                            "panicked",
                            "error:",
                            "clarp-slint:",
                        )
                    )
                ]
                (args.out / "desktop.log").write_text("\n".join(checked))
                print("\n".join(checked[-25:]))
            report = (args.out / "steps.jsonl").read_text()
            print(report, flush=True)
            if (
                run.returncode
                or docker("inspect", "--format", "{{.State.ExitCode}}", cid) != "0"
            ):
                for log in (data / "receipts").glob("*.log"):
                    # Keep credentials within the disposable fixture.
                    lines = log.read_text(errors="replace").splitlines()
                    print(
                        log.name,
                        [
                            re.sub(r"[a-zA-Z0-9_-]{20,}", "[redacted]", x[:250])
                            for x in lines[-5:]
                        ],
                    )
                raise RuntimeError("lab did not finish successfully")
            assert json.loads(report.splitlines()[-1]) == {"step": "passed"}
            wire = data / "receipts/wire.json"
            assert wire.is_file() and not wire.is_symlink()
            shutil.copy2(wire, args.out / "wire.json")
        finally:
            if (
                docker(
                    "inspect",
                    "--format",
                    '{{index .Config.Labels "pod.native-lab"}}',
                    cid,
                )
                == name
            ):
                docker("rm", "-fv", cid)


if __name__ == "__main__":
    main()
