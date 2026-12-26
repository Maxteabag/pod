"""tools/build without a build machine: local cargo, also under the bash 3.2 of macOS."""
import os
from pathlib import Path
import re
import shutil
import subprocess

BUILD = Path(__file__).resolve().parents[1] / "build"


def build(tmp_path, *args, **env):
    """The script in a tree of its own with a stand-in cargo; what cargo was asked, one call a line."""
    tools = tmp_path / "server-rs/tools"
    tools.mkdir(parents=True)
    shutil.copy(BUILD, tools / "build")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    cargo = bin_dir / "cargo"
    cargo.write_text('#!/bin/sh\necho "${PROBE:-unset}|$*" >> "$CALLS"\n')
    cargo.chmod(0o755)
    calls = tmp_path / "calls"
    ran = subprocess.run(["bash", str(tools / "build"), *args], capture_output=True, text=True, timeout=30,
                         env={"PATH": f"{bin_dir}:/usr/bin:/bin", "HOME": str(tmp_path), "CALLS": str(calls), **env})
    assert ran.returncode == 0, ran.stderr
    return calls.read_text().splitlines()


def test_no_jobs_and_no_extra_environment_add_no_argument(tmp_path):
    assert build(tmp_path, "test", "one_test") == ["unset|build -p clarp-shim --bins", "unset|test --workspace one_test"]


def test_jobs_and_extra_environment_reach_cargo(tmp_path):
    assert build(tmp_path, "check", CLARP_BUILD_JOBS="3", CLARP_BUILD_ENV="PROBE=yes OTHER=1") == [
        "yes|check --workspace --all-targets -j 3"]


def test_an_array_that_may_be_empty_is_never_expanded_bare():
    # bash before 4.4 calls "${name[@]}" of an empty array unbound under `set -u`; the bash here does not.
    text = BUILD.read_text()
    for name in re.findall(r"^\s*(\w+)=\(\)$", text, re.M):
        bare = text.replace('${%s[@]+"${%s[@]}"}' % (name, name), "").count('"${%s[@]}"' % name)
        guarded = f"${{#{name}[@]}} -eq 0" in text
        assert bare == 0 or guarded, name
