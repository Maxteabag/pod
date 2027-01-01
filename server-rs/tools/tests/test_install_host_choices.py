"""install-host keeps what an installation was told, and is not held up by what it meets.

Runs in the disposable home of test_install_host_rollback: every command that could reach a live
install is a stand-in there.
"""
import os
import pathlib
import sys
import time

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).parent))
from test_install_host_rollback import Machine  # noqa: E402


@pytest.fixture
def machine(tmp_path):
    made = Machine(tmp_path)
    made.build("a")
    return made


def conf(machine):
    return machine.home / ".config/clarp-host/install.conf"


def write_conf(machine, text):
    conf(machine).parent.mkdir(parents=True)
    conf(machine).write_text(text)


def stand_in(machine, name, text):
    path = machine.standin / name
    path.write_text("#!/bin/sh\n" + text)
    path.chmod(0o755)
    return path


def test_service_keeps_other_children_on_term_and_allows_the_seat_drain(machine):
    machine.install("a")
    unit = (machine.units / "clarp-host.service").read_text()
    assert "KillMode=control-group\nTimeoutStopSec=95" in unit
    assert "--launcher systemd" in unit


def test_a_last_line_without_its_line_end_is_still_a_choice(machine):
    write_conf(machine, "accounts=none\nname=Study")
    machine.install("a")
    kept = conf(machine).read_text().splitlines()
    assert "name=Study" in kept and "accounts=none" in kept, kept


def test_the_choices_are_never_half_written(machine):
    # The file cannot be written over, only replaced: as it is while an install is cut short, what
    # stands there is either the choices from before or the new ones, whole.
    write_conf(machine, "name=Study\n")
    before = conf(machine).stat().st_ino
    with conf(machine).open() as open_before:
        machine.install("a")
        assert open_before.read() == "name=Study\n"
    assert conf(machine).stat().st_ino != before
    assert "name=Study" in conf(machine).read_text().splitlines()
    assert os.stat(conf(machine)).st_mode & 0o777 == 0o600
    assert [p.name for p in conf(machine).parent.glob(".install.conf*")] == []


def test_choices_kept_behind_a_link_stay_behind_it(machine):
    write_conf(machine, "")
    behind = machine.base / "choices"
    behind.write_text("name=Study\n")
    conf(machine).unlink()
    conf(machine).symlink_to(behind)
    machine.install("a")
    assert conf(machine).is_symlink()
    assert "name=Study" in behind.read_text().splitlines()
    assert f"listen={machine.listen}" in behind.read_text().splitlines()


def test_an_opencode_that_does_not_answer_is_asked_once_and_with_a_limit(machine):
    stand_in(machine, "timeout", 'shift\ncase "$1" in */opencode) echo limited >> "$STANDIN/asked"; exit 124 ;; esac\n'
                                 'exec "$@"\n')
    opencode = stand_in(machine, "opencode", 'echo unlimited >> "$STANDIN/asked"\n')
    machine.run("--from", str(machine.base / "dist-a"), "--skills-from", str(machine.skills),
                "--claude", str(machine.standin / "claude"), "--opencode", str(opencode),
                "--seats-tool", "off", "--whisper", "off", "--speech-keys", "off", "--push-keys", "off",
                "--push-relay", "off", "--listen", machine.listen, "--start")
    assert (machine.standin / "asked").read_text() == "limited\n"


def test_a_backup_cut_short_long_ago_is_cleared_and_one_at_work_is_left(machine):
    data = machine.share / "data"
    backups = data / "backups"
    abandoned, at_work = (backups / f".pre-upgrade-{day}T000000000Z.tmp" for day in ("20261201", "20261226"))
    named_by_hand = backups / ".mine.tmp"
    for left in (abandoned, at_work, named_by_hand):
        left.mkdir(parents=True)
        (left / "fleet.db").write_text("half")
    long_ago = time.time() - 2 * 86400
    os.utime(abandoned, (long_ago, long_ago))
    os.utime(named_by_hand, (long_ago, long_ago))
    (data / "fleet.db").write_bytes(b"")
    machine.install("a")
    assert not abandoned.exists()
    assert (at_work / "fleet.db").exists() and (named_by_hand / "fleet.db").exists()
