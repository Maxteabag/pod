"""install-host keeps the last release that ran steady and rolls back to it (issue 853).

Every run here installs into a disposable home of its own. systemctl, journalctl, curl and
coredumpctl are stand-ins on the front of the path, so no live install, unit or data is touched:
each test checks that before it runs install-host. Each installs on a free port of its own too:
install-host waits up to 30 seconds for its port, and a live Host on this computer holds the
default one.
"""
import hashlib
import json
import os
import pathlib
import shutil
import socket
import sqlite3
import subprocess
import time

import pytest

ROOT = pathlib.Path(__file__).resolve().parents[3]
INSTALL_HOST = ROOT / "server-rs/tools/install-host"

SYSTEMCTL = """#!/bin/sh
# Stand-in systemctl: records each call, answers `show` from files in $STANDIN.
echo "$*" >> "$STANDIN/systemctl.log"
case "$*" in
    *"show clarp-host.service -p NRestarts --value"*) cat "$STANDIN/restarts" ;;
    *"show clarp-host.service -p ActiveState --value"*) echo active ;;
    *"-p LoadState"*) echo not-found ;;
    *is-active*) echo inactive ;;
    *is-enabled*) echo disabled ;;
esac
exit 0
"""
CURL = """#!/bin/sh
# Stand-in curl: the Host answers, and has opened every agent: as a Host from before issue 935
# answers /host/start once its start is done.
echo '{"agents": 0, "opening": 0, "broken": 0}'
"""
COREDUMPCTL = """#!/bin/sh
# Stand-in coredumpctl: lists what $STANDIN/cores holds.
echo "$*" >> "$STANDIN/coredumpctl.log"
[ -s "$STANDIN/cores" ] || exit 1
cat "$STANDIN/cores"
"""
CLAUDE = """#!/bin/sh
echo "--thinking-display: expected one of summarized, omitted"
"""


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class Machine:
    """A disposable home with stand-ins for systemd, and builds to install from."""

    def __init__(self, base: pathlib.Path):
        self.base = base
        self.home = base / "home"
        self.standin = base / "standin"
        self.share = self.home / ".local/share/clarp-host"
        self.units = self.home / ".config/systemd/user"
        self.releases = self.share / "releases"
        for path in (self.home, self.standin):
            path.mkdir(parents=True)
        for name, text in (("systemctl", SYSTEMCTL), ("journalctl", "#!/bin/sh\nexit 0\n"),
                           ("curl", CURL), ("coredumpctl", COREDUMPCTL), ("claude", CLAUDE)):
            (self.standin / name).write_text(text)
            (self.standin / name).chmod(0o755)
        (self.standin / "restarts").write_text("0\n")
        skills = base / "skills"
        skills.mkdir()
        (skills / "manifest.json").write_text("{}\n")
        self.skills = skills
        self.listen = f"127.0.0.1:{free_port()}"
        self.env = {
            "HOME": str(self.home),
            "XDG_DATA_HOME": str(self.home / ".local/share"),
            "XDG_CONFIG_HOME": str(self.home / ".config"),
            "PATH": f"{self.standin}:/usr/local/bin:/usr/bin:/bin",
            "STANDIN": str(self.standin),
            "LANG": "C.UTF-8",
        }

    def build(self, letter: str) -> str:
        """A build whose binaries say which one they are; returns its version."""
        commit = letter * 40
        dist = self.base / f"dist-{letter}"
        dist.mkdir()
        sums = []
        for binary in ("clarp-host", "clarp-shim"):
            text = f"#!/bin/sh\necho {binary} {letter}\n".encode()
            (dist / binary).write_bytes(text)
            (dist / binary).chmod(0o755)
            sums.append(f"{hashlib.sha256(text).hexdigest()}  {binary}\n")
        (dist / "SHA256SUMS").write_text("".join(sums))
        (dist / "COMMIT").write_text(commit + "\n")
        return commit[:12]

    def run(self, *args: str, check: bool = True) -> subprocess.CompletedProcess:
        # Nothing runs unless every systemd command it can reach is a stand-in and every path is here.
        for name in ("systemctl", "journalctl", "curl", "coredumpctl"):
            assert shutil.which(name, path=self.env["PATH"]) == str(self.standin / name)
        for key in ("HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME"):
            assert self.env[key].startswith(str(self.base))
        done = subprocess.run(["bash", str(INSTALL_HOST), *args], env=self.env, capture_output=True,
                              text=True, timeout=120)
        if check:
            assert done.returncode == 0, done.stdout + done.stderr
        return done

    def install(self, letter: str) -> subprocess.CompletedProcess:
        return self.run("--from", str(self.base / f"dist-{letter}"), "--skills-from", str(self.skills),
                        "--claude", str(self.standin / "claude"),
                        "--seats-tool", "off", "--whisper", "off", "--speech-keys", "off",
                        "--push-keys", "off", "--push-relay", "off", "--listen", self.listen, "--start")

    def backdate(self, minutes: int):
        """The release installed now has been current for this many minutes."""
        current = self.releases / "current"
        lines = current.read_text().splitlines()
        since = int(time.time()) - minutes * 60
        current.write_text("\n".join(f"since={since}" if line.startswith("since=") else line
                                     for line in lines) + "\n")

    def kept(self):
        return sorted(p.name for p in self.releases.iterdir() if p.is_dir())

    def steady(self):
        record = self.releases / "steady"
        if not record.exists():
            return None
        return next(line[8:] for line in record.read_text().splitlines() if line.startswith("version="))

    def running_binary(self) -> str:
        return (self.share / "bin/clarp-host").read_text()


@pytest.fixture
def machine(tmp_path):
    return Machine(tmp_path)


def builds(machine, letters):
    return {letter: machine.build(letter) for letter in letters}


def test_the_steady_release_survives_two_installs_and_the_rollback_starts_it(machine):
    v = builds(machine, "abcd")
    # A Host that ran says which releases its agents' skills are linked into: none here. Where none
    # has said so, every release is kept.
    record = machine.share / "data/install.json"
    record.parent.mkdir(parents=True)
    record.write_text('{"linked_releases": []}\n')
    machine.install("a")
    machine.backdate(31)
    said = machine.install("b").stdout
    assert f"{v['a']} ran steady for 31 minutes" in said
    assert machine.steady() == v["a"]

    # Two installs after it, neither of which ran long enough to be judged: a is kept all along.
    machine.install("c")
    assert machine.kept() == sorted([v["a"], v["b"], v["c"]])
    said = machine.install("d").stdout
    assert "not judged yet" in said
    assert machine.kept() == sorted([v["a"], v["c"], v["d"]]), "b is neither current, previous nor steady"
    assert machine.steady() == v["a"]
    assert "echo clarp-host d" in machine.running_binary()

    # Started or restarted: which of the two depends on whether its socket holds the port.
    started = "start clarp-host.service"
    calls_before = (machine.standin / "systemctl.log").read_text().count(started)
    said = machine.run("--rollback").stdout
    assert f"rolled back: left {v['d']}, started {v['a']}" in said
    assert "echo clarp-host a" in machine.running_binary()
    assert "echo clarp-shim a" in (machine.share / "bin/clarp-shim").read_text()
    assert (machine.share / "data/DEPLOYED_VERSION").read_text().strip() == v["a"]
    unit = (machine.units / "clarp-host.service").read_text()
    assert unit == (machine.releases / v["a"] / "clarp-host.service").read_text()
    assert f"releases/{v['a']}/skills" in unit
    log = (machine.standin / "systemctl.log").read_text()
    assert log.count(started) == calls_before + 1
    # The release started is the one on record as current now.
    assert f"version={v['a']}" in (machine.releases / "current").read_text()

    # The copy every install leaves rolls back as well: here, a is installed and steady, so it refuses.
    copy = machine.share / "libexec/install-host"
    assert copy.exists()
    done = subprocess.run(["bash", str(copy), "--rollback"], env=machine.env, capture_output=True,
                          text=True, timeout=60)
    assert done.returncode == 1
    assert "is the one installed now" in done.stderr


def test_a_rollback_with_no_steady_release_refuses_and_changes_nothing(machine):
    builds(machine, "ab")
    machine.install("a")
    machine.install("b")
    before = machine.running_binary()
    restarts = (machine.standin / "systemctl.log").read_text().count("restart")
    done = machine.run("--rollback", check=False)
    assert done.returncode == 1
    assert "no release is known to have run steady" in done.stderr
    assert "Nothing was changed" in done.stderr
    assert machine.running_binary() == before
    assert (machine.standin / "systemctl.log").read_text().count("restart") == restarts


def test_a_release_that_restarted_is_not_steady(machine):
    v = builds(machine, "ab")
    machine.install("a")
    machine.backdate(45)
    (machine.standin / "restarts").write_text("3\n")
    said = machine.install("b").stdout
    assert f"{v['a']} did not run steady" in said
    assert "restarts 0 at its start and 3 now" in said
    assert machine.steady() is None


def test_a_release_with_a_core_dump_is_not_steady(machine):
    v = builds(machine, "ab")
    machine.install("a")
    machine.backdate(45)
    (machine.standin / "cores").write_text(
        "Wed 2026-11-25 16:55:25 CET 2867829 1000 1000 SIGBUS present /x/clarp-host 262.3M\n")
    said = machine.install("b").stdout
    assert f"{v['a']} did not run steady" in said
    assert "core dumps since: 1" in said
    assert "COREDUMP_USER_UNIT=clarp-host.service" in (machine.standin / "coredumpctl.log").read_text()
    assert machine.steady() is None


def test_judge_says_how_long_is_left(machine):
    v = builds(machine, "a")
    machine.install("a")
    machine.backdate(10)
    assert f"{v['a']} has run 10 of 30 minutes: not judged yet" in machine.run("--judge").stdout
    machine.backdate(30)
    assert f"{v['a']} ran steady for 30 minutes" in machine.run("--judge").stdout
    record = (machine.releases / "steady").read_text()
    assert "restarts_at_start=0" in record and "core_dumps=0" in record
    assert os.stat(machine.releases / "steady").st_mode & 0o077 == 0


def test_pre_upgrade_python_fallback_rebuilds_a_log_with_a_bad_freelist(machine):
    builds(machine, "a")
    data = machine.share / "data"
    db = data / "agents/example/log.db"
    db.parent.mkdir(parents=True)
    conn = sqlite3.connect(db)
    conn.executescript("""
        PRAGMA journal_mode=WAL;
        CREATE TABLE t(id INTEGER PRIMARY KEY, body BLOB);
        INSERT INTO t VALUES (1, zeroblob(65536)), (2, zeroblob(65536));
        DELETE FROM t WHERE id=2;
    """)
    conn.close()
    raw = bytearray(db.read_bytes())
    free = int.from_bytes(raw[36:40], "big")
    assert free > 0
    raw[36:40] = (free + 1).to_bytes(4, "big")
    db.write_bytes(raw)

    machine.install("a")
    manifest, = (data / "backups").glob("pre-upgrade-*/manifest.json")
    entry, = json.loads(manifest.read_text())["databases"]
    snapshot = manifest.parent / "agents/example/log.db"
    assert hashlib.sha256(snapshot.read_bytes()).hexdigest() == entry["sha256"]
    conn = sqlite3.connect(snapshot.as_uri() + "?mode=ro", uri=True)
    try:
        assert conn.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        assert conn.execute("SELECT id FROM t").fetchall() == [(1,)]
    finally:
        conn.close()
    assert db.read_bytes() == raw


def test_pre_upgrade_db_backup_snapshots_stores_and_retains_last_three(machine):
    builds(machine, "abcd")
    data = machine.share / "data"
    (data / "agents/a1").mkdir(parents=True)
    manual = data / "backups/backup-manual"
    manual.mkdir(parents=True)
    (manual / "keep.txt").write_text("manual")

    def seed(rel: str, val: str):
        conn = sqlite3.connect(str(data / rel))
        conn.execute("PRAGMA journal_mode=WAL")
        conn.execute("CREATE TABLE IF NOT EXISTS t (k TEXT PRIMARY KEY, v TEXT)")
        conn.execute("INSERT OR REPLACE INTO t (k, v) VALUES ('ver', ?)", (val,))
        conn.commit()
        conn.close()

    for rel in ("fleet.db", "playback-receipts.sqlite", "accepted.db", "agents/a1/log.db"):
        seed(rel, "v0")

    paths = []
    for idx, letter in enumerate("abcd", start=1):
        seed("fleet.db", f"before-{letter}")
        out = machine.install(letter).stdout
        line = next((l for l in out.splitlines() if l.startswith("pre-upgrade backup: ")), None)
        assert line is not None, out
        snap = pathlib.Path(line.split("pre-upgrade backup: ", 1)[1].strip())
        assert snap.is_dir(), snap
        paths.append(snap)
        time.sleep(0.01)

    backups = data / "backups"
    pre_upgrades = sorted(p for p in backups.iterdir() if p.is_dir() and p.name.startswith("pre-upgrade-"))
    assert len(pre_upgrades) == 3, pre_upgrades
    assert not paths[0].exists(), "oldest pre-upgrade snapshot should be pruned"
    assert pre_upgrades == paths[1:], (pre_upgrades, paths)
    assert (manual / "keep.txt").read_text() == "manual"

    latest = pre_upgrades[-1]
    assert os.stat(latest).st_mode & 0o777 == 0o700
    manifest_path = latest / "manifest.json"
    assert os.stat(manifest_path).st_mode & 0o777 == 0o600
    manifest = json.loads(manifest_path.read_text())
    assert manifest["format"] == 2
    assert manifest["includes_files"] is False
    rels = {entry["relpath"]: entry for entry in manifest["databases"]}
    assert set(rels) == {"fleet.db", "playback-receipts.sqlite", "accepted.db", "agents/a1/log.db"}
    for rel, entry in rels.items():
        fp = latest / rel
        assert os.stat(fp).st_mode & 0o777 == 0o600
        raw = fp.read_bytes()
        assert len(raw) == entry["bytes"]
        assert hashlib.sha256(raw).hexdigest() == entry["sha256"]
        assert entry["integrity"] == "ok"

    conn = sqlite3.connect(str(latest / "fleet.db"))
    assert conn.execute("SELECT v FROM t WHERE k = 'ver'").fetchone()[0] == "before-d"
    conn.close()


def test_install_host_writes_primary_pod_cli_wrappers_and_silent_clarp_aliases(machine):
    builds(machine, "a")
    # Seed an unrelated user binary in ~/.local/bin to prove install-host never clobbers it.
    local_bin = machine.home / ".local/bin"
    local_bin.mkdir(parents=True, exist_ok=True)
    custom = local_bin / "pod-memory"
    custom.write_text("#!/bin/sh\necho custom-user-tool\n")
    custom.chmod(0o755)
    # What an earlier install left: a refusal stub that hid the user's own tool of that name, and
    # a wrapper that led to it.
    stubs = machine.share / "tools"
    stubs.mkdir(parents=True, exist_ok=True)
    (stubs / "pod-memory").write_text("#!/bin/sh\nexit 69\n")
    (stubs / "clarp-memory").symlink_to("pod-memory")
    stale = local_bin / "clarp-memory"
    stale.write_text("#!/bin/sh\n# managed-by-clarp\nexit 69\n")

    out = machine.run(
        "--from", str(machine.base / "dist-a"),
        "--skills-from", str(machine.skills),
        "--claude", str(machine.standin / "claude"),
        "--seats-tool", "off", "--whisper", "off", "--speech-keys", "off",
        "--push-keys", "off", "--push-relay", "off", "--files-only",
    ).stdout
    assert "the agents' own tools: 18 names" in out

    suffixes = (
        "admin", "goal", "sub-agent", "agent-artifacts", "agent-bg", "agent-tasks",
        "media-publish", "story", "status-fork", "adopt", "tui", "app", "connectors", "recordings",
        "message-watch", "podcast-history", "github-workflow-artifact", "ctl",
    )
    tools = machine.share / "tools"
    assert not (tools / "pod").exists(), "never install a bare `pod` binary (CocoaPods collision)"
    assert not (local_bin / "pod").exists(), "never install a bare `pod` binary (CocoaPods collision)"

    for suffix in suffixes:
        pod_tool = tools / f"pod-{suffix}"
        clarp_tool = tools / f"clarp-{suffix}"
        assert pod_tool.is_file() and os.access(pod_tool, os.X_OK), pod_tool
        assert clarp_tool.is_symlink() and os.readlink(clarp_tool) == f"pod-{suffix}", clarp_tool

        clarp_bin = local_bin / f"clarp-{suffix}"
        assert clarp_bin.is_file() and os.access(clarp_bin, os.X_OK), clarp_bin
        assert "# managed-by-clarp" in clarp_bin.read_text()

        pod_bin = local_bin / f"pod-{suffix}"
        assert pod_bin.is_file() and os.access(pod_bin, os.X_OK), pod_bin
        assert "# managed-by-clarp" in pod_bin.read_text()

    assert custom.read_text() == "#!/bin/sh\necho custom-user-tool\n"
    assert not os.path.lexists(stale), "a wrapper that led to the stub goes with it"
    for name in ("pod-memory", "clarp-memory"):
        assert not os.path.lexists(tools / name), "no stub hides the user's own tool"

    # Exercise the installed script without the checkout or a real Host.
    # A different Host's tool on PATH must not receive the call.
    shadow = machine.standin / "pod-agent-artifacts"
    shadow.write_text("#!/bin/sh\nexit 91\n")
    shadow.chmod(0o755)
    for cli in ["pod-ctl", "clarp-ctl"]:
        path = local_bin / cli
        help_text = subprocess.check_output([path, "create-ui", "--help"], env=machine.env, text=True)
        assert "--validate-only" in help_text and "--json" in help_text
        result = subprocess.check_output([path, "list-types"], env=machine.env, text=True)
        assert result.strip() == "clarp-host a"


def test_pre_upgrade_prefers_incoming_binary_and_falls_back_to_installed(machine):
    def backup_binary(letter, working):
        binary = machine.base / f"dist-{letter}/clarp-host"
        script = f"""#!/bin/sh
[ "$1" = pre-upgrade-backup ] || exit 0
echo {letter} >> "$STANDIN/backup-order"
[ ! -e "$3" ] || exit 87
mkdir "$3"
"""
        if working:
            script += f"""printf '{{"source":"{letter}"}}' > "$3/manifest.json"
"""
        else:
            script += "exit 1\n"
        binary.write_text(script)
        binary.chmod(0o755)
        sums = binary.parent / "SHA256SUMS"
        sums.write_text("".join(
            f"{hashlib.sha256((binary.parent / name).read_bytes()).hexdigest()}  {name}\n"
            for name in ("clarp-host", "clarp-shim")
        ))

    for letter in "abc":
        machine.build(letter)
        backup_binary(letter, working=(letter != "c"))
    machine.install("a")
    (machine.share / "data/fleet.db").touch()

    machine.install("b")
    machine.install("c")
    assert (machine.standin / "backup-order").read_text().splitlines() == ["b", "c", "b"]
    manifests = sorted((machine.share / "data/backups").glob("pre-upgrade-*/manifest.json"))
    assert [json.loads(path.read_text())["source"] for path in manifests] == ["b", "b"]


def bundled(machine, letter):
    version = machine.build(letter)
    dist = machine.base / f"dist-{letter}"
    for name, content in (("pod-hotseat", f"#!/bin/sh\necho {letter}\n"), ("hotseat.LICENSE", f"MIT {letter}\n"), ("hotseat.NOTICES", f"notice {letter}\n")):
        (dist / name).write_text(content)
        (dist / name).chmod(0o755 if name == "pod-hotseat" else 0o644)
        with (dist / "SHA256SUMS").open("a") as sums:
            sums.write(f"{hashlib.sha256(content.encode()).hexdigest()}  {name}\n")
    return version


def install_default(machine, letter, *extra, check=True):
    return machine.run("--from", str(machine.base / f"dist-{letter}"), "--skills-from", str(machine.skills),
                       "--claude", str(machine.standin / "claude"), "--whisper", "off", "--speech-keys", "off",
                       "--push-keys", "off", "--push-relay", "off", "--listen", machine.listen, "--start",
                       *extra, check=check)


def test_private_hotseat_follows_host_in_both_directions(machine):
    machine.build("a")
    version = bundled(machine, "b")
    bundled(machine, "c")
    install_default(machine, "a")
    install_default(machine, "b")
    private = machine.share / "bin/pod-hotseat"
    unit = machine.units / "clarp-host.service"
    assert f'--bundled-seats-tool "{private}"' in unit.read_text()
    assert not (machine.home / ".local/bin/hotseat").exists()
    assert not (machine.share / "tools/hotseat").exists()
    machine.backdate(45)
    install_default(machine, "c")
    assert machine.steady() == version
    assert "echo c" in private.read_text()
    machine.run("--rollback")
    assert "echo b" in private.read_text()
    assert (private.parent / "hotseat.LICENSE").read_text() == "MIT b\n"
    install_default(machine, "a")
    assert not private.exists()
    assert not (private.parent / "hotseat.LICENSE").exists()


@pytest.mark.parametrize("choice", ["off", "auto", "explicit"])
def test_saved_tool_and_path_win_over_private_hotseat(machine, choice):
    bundled(machine, "a")
    bundled(machine, "b")
    own = machine.home / ".local/bin/hotseat"
    own.parent.mkdir(parents=True)
    own.write_text("#!/bin/sh\nexit 88\n")
    own.chmod(0o755)
    named = machine.standin / "custom"
    shutil.copy2(own, named)
    options = {"off": ["--seats-tool", "off"], "auto": [], "explicit": ["--seats-tool", str(named)]}
    install_default(machine, "a", "--accounts", "select", *options[choice])
    install_default(machine, "b")
    unit = (machine.units / "clarp-host.service").read_text()
    assert "--accounts select" in unit and "--bundled-seats-tool" not in unit
    if choice == "off":
        assert "--seats-tool" not in unit
    else:
        assert f'--seats-tool "{own if choice == "auto" else named}"' in unit
    assert own.read_text().endswith("exit 88\n")


def test_truncated_or_unlisted_hotseat_cannot_replace_a_running_release(machine):
    bundled(machine, "a")
    bundled(machine, "b")
    install_default(machine, "a")
    dist = machine.base / "dist-b"
    (dist / "pod-hotseat").write_text("corrupt")
    assert install_default(machine, "b", check=False).returncode != 0
    sums = dist / "SHA256SUMS"
    sums.write_text("".join(line for line in sums.read_text().splitlines(True) if "hotseat" not in line))
    assert install_default(machine, "b", check=False).returncode != 0
    assert "echo a" in (machine.share / "bin/pod-hotseat").read_text()


def test_private_hotseat_launchd_pair_and_rollback(machine):
    # Run the real installer with the platform tools replaced inside the fake home.
    for name, text in {
        "uname": '#!/bin/sh\nif [ "$1" = -s ]; then echo Darwin; else /usr/bin/uname "$@"; fi\n',
        "launchctl": """#!/bin/sh
case "$1" in
    bootstrap)
        if [ -f "$STANDIN/retry" ]; then rm "$STANDIN/retry"; exit 5; fi
        touch "$STANDIN/loaded" ;;
    bootout) rm -f "$STANDIN/loaded" ;;
    print) test -f "$STANDIN/loaded" || exit 1; printf 'runs = 1\\nstate = running\\n' ;;
esac
""",
        "shasum": '#!/bin/sh\nsha256sum --quiet -c "$5"\n',
    }.items():
        (machine.standin / name).write_text(text)
        (machine.standin / name).chmod(0o755)
    first = bundled(machine, "a")
    bundled(machine, "b")
    install_default(machine, "a")
    machine.backdate(45)
    install_default(machine, "b")
    assert machine.steady() == first
    (machine.standin / "retry").touch()
    machine.run("--rollback")
    binaries = machine.share / "bin"
    assert "echo a" in (binaries / "pod-hotseat").read_text()
    assert (binaries / "hotseat.LICENSE").read_text() == "MIT a\n"
    assert "--bundled-seats-tool" in (binaries / "clarp-host-launch").read_text()
