"""Run the actual launchd adapters with isolated tools on a macOS runner."""

import subprocess
import sys
import os
import tempfile
import time
import secrets
from pathlib import Path

if sys.platform != "darwin":
    sys.exit("This check requires a macOS runner.")

skills = Path(__file__).resolve().parents[3] / "skills"
files = {
    p.name: p.read_text()
    for p in [
        skills / "pod-sub-agents/scripts/sub_agent.py",
        skills / "pod-background-jobs/scripts/run_detached_job.sh",
    ]
}


def wait(path):
    for i in range(200):
        if path.exists() and path.read_text().strip():
            return path.read_text().strip()
        time.sleep(0.1)
    raise RuntimeError("timeout waiting for " + path.name)


def put(path, text):
    path.write_text(text)
    path.chmod(0o700)


with tempfile.TemporaryDirectory(prefix="pod-workers-") as t:
    root = Path(t)
    stamp = "podcheck" + secrets.token_hex(6)
    env = {
        "PATH": t + ":/usr/bin:/bin:/usr/sbin:/sbin",
        "HOME": t,
        "TMPDIR": t,
        "CLARP_SUB_AGENT_DIR": t,
        "CLARP_SESSION": "parent",
        "CLARP_TOOL_TOKEN": "fake-auth",
        "CLARP_PROVIDER_TURN": "fake-turn",
    }
    for f, c in files.items():
        put(root / f, c)
    put(
        root / "codex",
        """#!/bin/bash
test "$CLARP_TOOL_TOKEN" = fake-auth && test -z "$CLARP_PROVIDER_TURN" || exit 55
pwd
if [[ "$*" == *failonce* ]]; then echo one >> "$HOME/launch-count"; exit 7; fi
if [[ "$*" == *holdforstop* ]]; then echo $$ > "$HOME/held"; exec sleep 60; fi
""",
    )
    put(
        root / "pod-admin",
        """#!/bin/bash
test "$CLARP_PROVIDER_TURN" = fake-turn || exit 56
case "$1" in
 model) echo '{"backend":"codex"}';;
 agent) if [ "$2" = create ]; then echo '{"session":"helper"}'; else echo '{"helper_state":"reported"}'; fi;;
 prompt) echo '{"ok":true}';;
 *) exit 1;;
esac
""",
    )
    put(
        root / "pod-agent-bg",
        """#!/bin/bash
echo "$2" >> "$HOME/job-calls"
if [ "$2" = job-upsert ]; then echo "bg1:probe"; fi
exit 0
""",
    )

    def cmd(*args):
        r = subprocess.run(
            args, cwd=root, env=env, capture_output=True, text=True, timeout=75
        )
        if r.returncode:
            raise RuntimeError((args[1:3], r.returncode, r.stderr[-320:]))
        return r.stdout

    def sub(*args):
        if args[0] == "start":
            args = (*args, "--backend", "codex")
        return cmd(sys.executable, "sub_agent.py", *args)

    names = [stamp + suffix for suffix in ["raw", "watch", "stop"]]
    try:
        print("platform", sys.platform, sys.version.split()[0], flush=True)
        put(root / "brief", "fake prompt")
        sub("start", names[0], t, "brief", "--model", "example")
        assert wait(root / (names[0] + ".exit")) == "0"
        assert os.path.samefile(wait(root / (names[0] + ".log")), t)
        print("raw worker isolated turn and cwd OK", flush=True)
        sub("start", names[1], t, "brief", "--pod-agent")
        assert wait(root / (names[1] + ".exit")) == "0"
        for _ in range(150):
            if (root / "job-calls").read_text().count("job-finish") == 2:
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("Missing worker or watcher receipt")
        print("helper watcher reported completion OK", flush=True)
        put(root / "brief", "failonce")
        sub("start", names[0], t, "brief", "--model", "example")
        assert wait(root / (names[0] + ".exit")) == "7"
        time.sleep(13)
        assert (root / "launch-count").read_text().splitlines() == ["one"]
        assert ("clarp-sub-agent-" + names[0]) not in cmd("/bin/launchctl", "list")
        print("failed worker label gone, one start after 13s", flush=True)
        put(root / "brief", "fake prompt")
        sub("start", names[0], t, "brief", "--model", "example")
        assert wait(root / (names[0] + ".exit")) == "0"
        sub("start", names[1], t, "brief", "--pod-agent")
        assert wait(root / (names[1] + ".exit")) == "0"
        print("same worker and helper name reused OK", flush=True)
        put(root / "brief", "holdforstop")
        sub("start", names[2], t, "brief", "--model", "example")
        wait(root / (names[2] + ".log"))
        status = sub("status", names[2])
        assert " active " in status, status
        held = int(wait(root / "held"))
        sub("stop", names[2])
        for _ in range(80):
            if " inactive " in sub("status", names[2]):
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("worker still active")
        for _ in range(150):
            try:
                os.kill(held, 0)
            except ProcessLookupError:
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("The worker tool survived removal of its launchd label")
        print("worker status, stop and tool exit OK", flush=True)
        out = cmd(
            "/bin/bash",
            "run_detached_job.sh",
            "--no-wake",
            "parent",
            stamp,
            "test",
            "test",
            t + "/output",
            "--",
            "/bin/sh",
            "-c",
            "pwd; exit 7",
        )
        assert "bg1:probe" in out
        assert wait(root / "output.exit") == "7"
        assert os.path.samefile(wait(root / "output"), t)
        for _ in range(150):
            if "job-fail" in (root / "job-calls").read_text().splitlines():
                break
            time.sleep(0.1)
        else:
            raise RuntimeError((root / "job-calls").read_text())
        assert (
            not list(root.glob(".launch-*"))
            and not list(root.glob("clarp-job-env.*"))
            and not list(root.glob("clarp-job-args.*"))
        )
        print(
            "background worker registered, cwd and failing command receipt OK, no tickets left",
            flush=True,
        )
    finally:
        for name in names:
            subprocess.run(
                ["/bin/launchctl", "remove", "clarp-sub-agent-" + name],
                env=env,
                capture_output=True,
            )
        if (root / "output.unit").exists():
            subprocess.run(
                [
                    "/bin/launchctl",
                    "remove",
                    (root / "output.unit").read_text().strip(),
                ],
                env=env,
                capture_output=True,
            )
        for f in root.glob("*.err"):
            if f.stat().st_size:
                print(f.name, f.read_text()[-300:])
