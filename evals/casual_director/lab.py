"""One sandboxed Host with a scripted worker and a real front-desk model."""

import json
import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import threading
import time
import urllib.request

from played import sessions_of

HERE = pathlib.Path(__file__).resolve().parent
SESSION = "shop"


class Lab:
    """A disposable Host on a port of its own, with data, home and checkout of its own.

    `front_desk` is the Host's own setting: "own" asks a copy of the worker's session, "fast" the
    Fast tier of the Janitor Defaults. Both are the model and effort of `director`.
    """

    def __init__(self, binaries, director, progress_ms=600_000, seed=None):
        self.root = pathlib.Path(tempfile.mkdtemp(prefix="casual-live-", dir="/var/tmp"))
        self.events, self.seen, self.sent = [], {}, {}
        for name in ("home", "config", "share", "state", "cache", "tmp", "checkout"):
            (self.root / name).mkdir()
        for name in ("worker.py", "director.py", "played.py"):
            shutil.copy2(HERE / name, self.root / name)
        machine = {key: os.environ[key] for key in ("HOME", "PATH", "LANG") if key in os.environ}
        (self.root / "director.json").write_text(json.dumps({
            "program": director["program"], "env": machine,
            "model": director["model"], "effort": director["effort"]}))
        (self.root / "config" / "config.toml").write_text(
            f'[casual]\nfront_desk = "{director["front_desk"]}"\n')
        env = {
            "PATH": os.environ["PATH"], "LANG": "C.UTF-8",
            "HOME": str(self.root / "home"),
            "XDG_CONFIG_HOME": str(self.root / "config"),
            "XDG_DATA_HOME": str(self.root / "share"),
            "XDG_STATE_HOME": str(self.root / "state"),
            "XDG_CACHE_HOME": str(self.root / "cache"),
            "TMPDIR": str(self.root / "tmp"),
            "CLARP_HOST_TOKEN": "",
            "CLARP_CODEX_PROGRAM": str(self.root / "worker.py"),
            "CLARP_CLAUDE_PROGRAM": str(self.root / "director.py"),
            "CLARP_CASUAL_PROGRESS_INTERVAL_MS": str(progress_ms),
            "GIT_AUTHOR_NAME": "Lab", "GIT_AUTHOR_EMAIL": "lab@example.invalid",
            "GIT_COMMITTER_NAME": "Lab", "GIT_COMMITTER_EMAIL": "lab@example.invalid",
        }
        checkout = self.root / "checkout"
        files = dict(seed or {"README.md": "# Shop\n"})
        for n in range(director["more_files"]):
            files[f"lib/part_{n}.py"] = f"def step_{n}(value):\n    return value + {n}\n" * 8
        for name, text in files.items():
            (checkout / name).parent.mkdir(parents=True, exist_ok=True)
            (checkout / name).write_text(text)
        for command in (["init", "-q"], ["add", "-A"], ["commit", "-qm", "Start"]):
            subprocess.run(["git", *command], cwd=checkout, env=env, check=True)
        self.plan([])
        log = (self.root / "host.log").open("w")
        self.host = subprocess.Popen(
            [str(pathlib.Path(binaries) / "clarp-host"), "--listen", "127.0.0.1:0",
             "--data", self.root / "data", "--run", self.root / "run", "--launcher", "direct",
             "--accounts", "none", "--config", self.root / "config", "--cwd", checkout],
            env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=log)
        found = self.wait(lambda: re.search(r"listens on 127\.0\.0\.1:(\d+)", self.host_log()), 30)
        if int(found[1]) == 7690:
            raise RuntimeError("the lab never talks to the machine's own Host")
        self.base = f"http://127.0.0.1:{found[1]}"
        self.post("/janitors/defaults", {"backend": "claude", "model": director["model"],
                                         "effort": director["effort"]}, "PATCH")
        self.post("/agents", {"name": "Shop", "session": SESSION, "backend": "codex",
                              "cwd": str(checkout)})
        self.post("/agent-chat-view", {"session": SESSION, "chat_view": "casual"})
        threading.Thread(target=self._listen, daemon=True).start()
        self.wait(lambda: self.events, 10)

    def host_log(self):
        return (self.root / "host.log").read_text()

    def _listen(self):
        try:
            with urllib.request.urlopen(self.base + "/events", timeout=600) as stream:
                for line in stream:
                    if line.startswith(b"data:"):
                        self.events.append({**json.loads(line[5:]), "lab_at": time.time()})
        except (OSError, ValueError):
            return

    def get(self, path):
        with urllib.request.urlopen(self.base + path, timeout=20) as answer:
            return json.load(answer)

    def post(self, path, body, method="POST"):
        ask = urllib.request.Request(self.base + path, json.dumps(body).encode(),
                                     {"Content-Type": "application/json"}, method=method)
        with urllib.request.urlopen(ask, timeout=20) as answer:
            return json.load(answer)

    def plan(self, starts):
        """What each start of the worker does, in order, counted from the sandbox's first."""
        (self.root / "worker_plan.json").write_text(json.dumps(starts))

    def send(self, text, ident, **more):
        self.sent[ident] = time.time()
        return self.post("/send", {"session": SESSION, "text": text,
                                   "client_msg_id": ident, **more})

    def stop(self):
        return self.post("/stop", {"session": SESSION})

    def state(self):
        return next(agent["latest_state"] for agent in self.get("/agents/snapshot")["agents"]
                    if agent["session"] == SESSION)

    def rows(self):
        """The chat as the user's app draws it."""
        return self.get(f"/log?session={SESSION}&view=casual&limit=200")["turns"]

    def _lines(self, name):
        path = self.root / name
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def worker(self, event=None):
        return [e for e in self._lines("worker.jsonl") if event in (None, e["event"])]

    def readings(self):
        """What the front desk was given and what it said, each time it was asked."""
        found = []
        for line in self._lines("director.jsonl"):
            asked = line["asked"]
            start = asked.find('{"incoming"')
            start = start if start >= 0 else asked.find('{"snapshot"')
            payload = json.JSONDecoder().raw_decode(asked[start:])[0] if start >= 0 else {}
            found.append({**line, "payload": payload})
        return found

    def decisions(self, ident=None):
        return [e for e in self.events if e.get("type") == "casual-director-decision"
                and (ident is None or e.get("client_msg_id") in (ident, f"u-{ident}"))]

    def decided(self, ident, within=40):
        return self.wait(lambda: self.decisions(ident), within)[0]

    def reply(self, ident):
        """The front desk's own row for this message, if it wrote one."""
        return next((row["text"] for row in self.rows() if row["id"] == f"director-u-{ident}"), "")

    def wait(self, ready, within=20):
        until = time.time() + within
        while time.time() < until:
            found = ready()
            if found:
                return found
            time.sleep(0.05)
        raise TimeoutError(f"nothing after {within}s; {self.host_log()[-400:]}")

    def settled(self, within=60):
        self.wait(lambda: self.state() == "done", within)

    def evidence(self):
        return {
            "rows": [{key: row.get(key) for key in ("id", "role", "text")} for row in self.rows()],
            "decisions": self.decisions(), "worker": self.worker(),
            "readings": [{"secs": r["secs"], "exit": r["exit"], "said": r["said"],
                          "payload": r["payload"]} for r in self.readings()],
        }

    def close(self):
        self.host.terminate()
        try:
            self.host.wait(15)
        except subprocess.TimeoutExpired:
            self.host.kill()
            self.host.wait(5)
        # The copies of the worker's session are asked in the user's own home: see `worker.py`.
        shutil.rmtree(sessions_of(self.root / "checkout"), ignore_errors=True)
        shutil.rmtree(self.root, ignore_errors=True)
