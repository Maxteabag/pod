"""One transient service, separate from the Host's service and process group."""
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import time

os.umask(0o077)
share = Path(sys.argv[1])
run = share / "run"
status = run / "self-update.json"
lock = (run / "self-update.lock").open("a")
fcntl.flock(lock, fcntl.LOCK_EX)
attempt = json.loads(status.read_text())
# A late or repeated dispatch cannot install over a newer attempt.
if attempt["id"] != sys.argv[2] or attempt["result"] != "queued":
    sys.exit(0)


def record(result, **details):
    attempt.update(result=result, **details)
    tmp = status.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(attempt))
    tmp.replace(status)


record("running")
try:
    with (share / "logs/self-update.log").open("a") as log:
        print(time.ctime(), "Updating Host to", attempt["target"], file=log, flush=True)
        os.environ.update(
            PATH=attempt["path"], XDG_DATA_HOME=str(share.parent),
            XDG_CONFIG_HOME=str(Path(attempt["config"]).parent),
            POD_RELEASE_REPO=attempt["repo"], POD_RELEASE=attempt["tag"],
            POD_EXPECTED_COMMIT=attempt["commit"],
        )
        os.environ.pop("BASH_ENV", None)
        subprocess.run(
            ["/bin/bash", run / "install-from-release"], check=True,
            stdin=subprocess.DEVNULL, stdout=log, stderr=log, pass_fds=(lock.fileno(),),
        )
except Exception as error:
    record("failed", error=str(error), finished=int(time.time()))
    sys.exit(1)
record("success", finished=int(time.time()))
