"""A Host of its own for a latency run: the real program, invented contents, thrown away afterwards.

It has its own data, home, port and token, and is paired with nothing. Only the models are real: the
Host starts the signed-in `claude` and `agy` of this machine as an installed one does. The invented
agents run on a stand-in `codex`, so that a message to one of them starts no work.
"""

from __future__ import annotations

import asyncio
import json
import os
import secrets
import shutil
import sqlite3
import subprocess
import threading
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import world

STAND_IN = """#!/bin/sh
[ "$1" = --version ] && { echo "codex-cli 0.0.0"; exit 0; }
cat >/dev/null
echo '{"type":"thread.started","thread_id":"00000000-0000-7000-8000-000000000001"}'
echo '{"type":"turn.started"}'
echo '{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"Noted."}}'
echo '{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}'
"""
AGY_LOGIN = ("oauth_creds.json", "google_accounts.json", "installation_id", "antigravity-cli/antigravity-oauth-token",
             "antigravity-cli/installation_id", "antigravity-cli/settings.json", "antigravity-cli/cache/onboarding.json")

# Its type, its name, and how such a file begins.
MEDIA = {"video": ("video/mp4", "take.mp4", b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom"),
         "audio": ("audio/mpeg", "take.mp3", b"ID3\x04\0\0\0\0\0\0")}


class Host:
    def __init__(self, program: Path, shim: Path, fast: dict, deep: dict, env: dict | None = None):
        # In memory where there is some: hundreds of agents open their files at once, and the disk is everybody's.
        base = next(Path(place) for place in ("/dev/shm", "/var/tmp") if os.access(place, os.W_OK))
        self.root = base / f"live-agent-latency-{secrets.token_hex(4)}"
        self.token = secrets.token_hex(24)
        self.program, self.shim, self.tiers, self.more = program, shim, {"fast": fast, "deep": deep}, env or {}
        self.process: subprocess.Popen | None = None
        self.said: list[str] = []

    def __enter__(self) -> "Host":
        try:
            self._start()
            self._fill()
        except BaseException:
            self.__exit__()
            raise
        return self

    def __exit__(self, *_: object) -> None:
        if self.process and self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(15)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        if hasattr(self, "pool"):
            self.pool.shutdown(wait=False, cancel_futures=True)
        # A model that was still answering may write its home once more after it is gone.
        for _ in range(5):
            shutil.rmtree(self.root, ignore_errors=True)
            time.sleep(1)
            if not self.root.exists():
                break

    def _script(self, name: str, text: str) -> str:
        path = self.root / "bin" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        path.chmod(0o755)
        return str(path)

    def _start(self) -> None:
        user, home = Path.home(), self.root / "home"
        for part in ("data", "run", "work", "tmp", "config"):
            (self.root / part).mkdir(parents=True)
        for part in AGY_LOGIN:
            if (user / ".gemini" / part).exists():
                (home / ".gemini" / part).parent.mkdir(parents=True, exist_ok=True)
                (home / ".gemini" / part).symlink_to(user / ".gemini" / part)
        for board in world.dashboards():
            place = self.root / "data/dashboards" / board["id"]
            place.mkdir(parents=True)
            (place / "dashboard.json").write_text(json.dumps({"title": board["title"]}), encoding="utf-8")
            (place / "index.html").write_text("<p>Invented</p>", encoding="utf-8")
        claude = os.environ.get("CLARP_CLAUDE_PROGRAM") or shutil.which("claude")
        agy = os.environ.get("CLARP_AGY_PROGRAM") or shutil.which("agy")
        env = {
            "PATH": os.environ["PATH"], "HOME": str(home), "LANG": "C.UTF-8", "TMPDIR": str(self.root / "tmp"),
            "USER": os.environ.get("USER", ""), "CLARP_CONFIG_DIR": str(self.root / "config"),
            "CLARP_HOST_TOKEN": self.token, "CLARP_HEARTBEATS_DISABLED": "1", "CLARP_VOICE_NAMES_WORKER": "0",
            "CLARP_CODEX_PROGRAM": self._script("codex", STAND_IN),
            # `claude` finds its login in the user's own home; the Host itself writes only in the invented one.
            "CLARP_CLAUDE_PROGRAM": self._script("claude", f'#!/bin/sh\nHOME="{user}" exec "{claude}" "$@"\n'),
            # `agy` asks the desktop's keyring for its login. The Host is not told of the desktop.
            "CLARP_AGY_PROGRAM": self._script("agy", "#!/bin/sh\n" + "".join(
                f'export {name}="{os.environ[name]}"\n' for name in ("XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")
                if name in os.environ) + f'exec "{agy}" "$@"\n'),
            **self.more,
        }
        self.process = subprocess.Popen(
            [str(self.program), "--data", str(self.root / "data"), "--run", str(self.root / "run"),
             "--cwd", str(self.root / "work"), "--listen", "127.0.0.1:0", "--shim", str(self.shim), "--launcher", "direct",
             "--config", str(self.root / "config"), "--name", "latency"],
            env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        listens = threading.Event()

        def read() -> None:
            for line in self.process.stderr:
                self.said.append(line.rstrip())
                if line.startswith("clarp-host listens on "):
                    self.address = "http://" + line.split()[-1]
                    listens.set()
            listens.set()

        threading.Thread(target=read, daemon=True).start()
        if not listens.wait(60) or not hasattr(self, "address"):
            raise RuntimeError("the Host did not start:\n" + "\n".join(self.said[-20:]))

    def ask(self, method: str, path: str, body: object = None, timeout: float = 100, headers: dict | None = None) -> dict:
        data = body if body is None or isinstance(body, bytes) else json.dumps(body).encode()
        request = urllib.request.Request(self.address + path, method=method, data=data, headers={
            "Authorization": f"Bearer {self.token}", "Content-Type": "application/json", **(headers or {})})
        try:
            with urllib.request.urlopen(request, timeout=timeout) as answer:
                return json.loads(answer.read() or b"{}")
        except urllib.error.HTTPError as why:
            raise RuntimeError(f"{method} {path}: {why.code} {why.read()[:400]!r}") from None

    def _fill(self) -> None:
        self.ask("PATCH", "/janitors/defaults", self.tiers)
        everyone = world.agents()

        def make(one: dict) -> None:
            folder = self.root / "work" / one["cwd"]
            folder.mkdir(parents=True, exist_ok=True)
            self.ask("POST", "/agents", {"name": one["name"], "session": one["session"], "backend": "codex", "cwd": str(folder),
                                         "test": True, **({"parent": one["parent"], "role": "helper"} if "parent" in one else {})})

        def upload(key: tuple[str, str]) -> dict:
            mime, name, begins = MEDIA[key[1]]
            return self.ask("POST", "/media", begins + bytes(64),
                            headers={"X-Session": key[0], "Content-Type": mime, "X-File-Name": name})

        def publish(one: dict) -> None:
            file = files[one["made_by"], one["type"]]
            self.ask("POST", "/artifacts", {"type": one["type"], "title": one["title"], "summary": one["about"],
                                            "session": one["made_by"], "artifact_id": one["id"], "status": "ready",
                                            "payload": {key: file[key] for key in ("url", "mime_type", "file_name")}})

        with ThreadPoolExecutor(12) as pool:
            list(pool.map(make, [one for one in everyone if "parent" not in one]))
            list(pool.map(make, [one for one in everyone if "parent" in one]))
            keys = sorted({(one["made_by"], one["type"]) for one in world.artifacts()})
            files = dict(zip(keys, pool.map(upload, keys)))
            list(pool.map(publish, world.artifacts()))

    def listen(self, loop: asyncio.AbstractEventLoop) -> None:
        """Hands the commands of the event stream to the phones they are for (`commands`), as the app hears them."""
        self.commands: dict[str, asyncio.Queue] = {}
        request = urllib.request.Request(self.address + "/events", headers={"Authorization": f"Bearer {self.token}"})
        stream = urllib.request.urlopen(request, timeout=600)

        def read() -> None:
            try:
                for line in stream:
                    if line.startswith(b"data:") and b"client_control.command" in line:
                        told = json.loads(line[5:])
                        if told.get("device_id") in self.commands:
                            loop.call_soon_threadsafe(self.commands[told["device_id"]].put_nowait, told)
            except (OSError, ValueError, RuntimeError):
                pass  # the Host is gone, and the run with it

        threading.Thread(target=read, daemon=True).start()

    def readings(self, janitor: str) -> list[dict]:
        """Every reading of the model that listens (`live_listener`) or acts (`live_agent`): when it began and ended."""
        db = sqlite3.connect(f"file:{self.root / 'data/modules.db'}?mode=ro", uri=True)
        try:
            rows = db.execute("SELECT at_ms, latency_ms, outcome, reason FROM janitor_runs WHERE id=? ORDER BY at_ms",
                              (janitor,)).fetchall()
        finally:
            db.close()
        return [{"began": at - took, "ended": at, "ms": took, "outcome": outcome, "reason": reason}
                for at, took, outcome, reason in rows]
