"""A Host of its own for a run: the real program with real models, shut in with invented files, and thrown away afterwards.

The agents that answer may do anything a tool of theirs can, and some cases ask for a mail or for a file to go. So the
whole Host runs in `bwrap`: it sees the system, the tools and its own folder, and nothing of the user's home, mail,
keys, sessions or processes. Its port is any that is free, its token its own, and it is paired with nothing.

Claude Code is given the access token of one saved account (`claude-account token`), which cannot renew itself. Codex
renews its login and puts the new file in the place of the old one, so it is given a Codex home with a login made for
these runs alone (`codex-auto-login NAME --profiles-dir DIR`). Never give it the file of a saved profile, copied or
mounted: the login it renews ends the one that was saved.
Voices are made by a stand-in that answers at once with a sound, so nothing is spoken and nothing paid for.
"""

from __future__ import annotations

import json
import os
import re
import secrets
import shutil
import subprocess
import threading
import time
import urllib.error
import urllib.request
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

TOOLS = Path.home() / ".local/share/clarp-host/toolchains"
WRAPPED = """#!/bin/sh
printf '%s %s %s\\n' "$(date +%s%3N)" "$PWD" "$(printf '%s ' "$@" | tr '\\n' ' ' | cut -c1-160)" >> {root}/started.log
{more}exec {program} "$@"
"""


class StandInVoice(ThreadingHTTPServer):
    """Takes the place of the engine that speaks, and keeps when it was asked to say what."""

    def __init__(self):
        self.asked: list[tuple[float, str]] = []
        voice = self

        class Asked(BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                body = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or b"{}")
                voice.asked.append((time.time(), str(body.get("transcript"))))
                self.send_response(200)
                self.send_header("Content-Type", "audio/mpeg")
                self.send_header("Content-Length", "4000")
                self.end_headers()
                self.wfile.write(bytes([23]) * 4000)

            def log_message(self, *_: object) -> None:
                pass

        super().__init__(("127.0.0.1", 0), Asked)
        threading.Thread(target=self.serve_forever, daemon=True).start()


def program(name: str) -> str:
    """The tool the installed Host runs, the newest there is."""
    found = sorted(TOOLS.glob(f"*/bin/{name}"), key=lambda path: path.stat().st_mtime)
    if not found:
        raise RuntimeError(f"there is no {name} under {TOOLS}")
    return str(found[-1])


class Host:
    def __init__(self, bin_: Path, claude_account: str | None, codex_home: Path | None):
        self.root = Path("/var/tmp") / f"call-live-thinking-{secrets.token_hex(4)}"
        self.token, self.bin = secrets.token_hex(24), bin_.resolve()
        self.claude_account, self.codex_home = claude_account, codex_home and codex_home.resolve()
        self.said: list[str] = []
        self.events: list[tuple[float, dict]] = []
        self.process: subprocess.Popen | None = None
        self.phone = ""

    def __enter__(self) -> "Host":
        try:
            self._start()
            self._listen()
            issued = self.ask("POST", "/pairing/issue", {"device_name": "Phone", "scope": "full", "url": self.address})
            paired = self.ask("POST", "/pairing/exchange", {"code": issued["code"], "device_name": ""})
            self.phone = paired["device"]["token"]   # a call belongs to a phone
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
        if hasattr(self, "voice"):
            self.voice.shutdown()
        for _ in range(5):
            shutil.rmtree(self.root, ignore_errors=True)
            if not self.root.exists():
                break
            time.sleep(1)

    def _tool(self, name: str, more: str = "") -> str:
        path = self.root / "bin" / name
        path.write_text(WRAPPED.format(root=self.root, more=more, program=program(name)), encoding="utf-8")
        path.chmod(0o755)
        return str(path)

    def _start(self) -> None:
        for part in ("bin", "data", "run", "work", "config", "home/.codex", "home/.claude"):
            (self.root / part).mkdir(parents=True, mode=0o700)
        root, home = self.root, self.root / "home"
        self.voice = StandInVoice()
        for name in ("clarp-host", "clarp-shim"):
            shutil.copy2(self.bin / name, root / "bin" / name)
        (root / "speech.toml").write_text("[tts]\nprovider='cartesia'\nfallback='none'\n[cartesia]\napi_key='none'\n", encoding="utf-8")
        (root / "config/config.toml").write_text("codex_chat_lane = true\nclaude_chat_lane = true\n", encoding="utf-8")
        (home / ".gitconfig").write_text("[user]\nname = Eval\nemail = eval@example.invalid\n", encoding="utf-8")
        shut_in = ["bwrap", "--die-with-parent", "--unshare-pid", "--unshare-ipc", "--unshare-uts", "--clearenv", "--proc", "/proc",
                   "--dev", "/dev", "--tmpfs", "/tmp", "--ro-bind", "/usr", "/usr", "--ro-bind", "/etc", "/etc",
                   "--ro-bind-try", "/run/systemd/resolve", "/run/systemd/resolve", "--ro-bind", str(TOOLS), str(TOOLS),
                   "--bind", str(root), str(root), "--chdir", str(root / "work")]
        for link in ("bin", "sbin", "lib", "lib64"):
            shut_in += ["--symlink", f"usr/{link}" if link != "sbin" else "usr/bin", f"/{link}"]
        world = {"PATH": "/usr/bin:/bin", "HOME": str(home), "USER": "eval", "LANG": "C.UTF-8", "TMPDIR": "/tmp",
                 "CLARP_CONFIG_DIR": str(root / "config"), "CLARP_HOST_TOKEN": self.token, "CLARP_HEARTBEATS_DISABLED": "1",
                 "CLARP_VOICE_NAMES_WORKER": "0", "CLARP_MODULES_DISABLE": "stories,intentions,recordings,meetings",
                 "CLARP_CARTESIA_ENDPOINT": f"http://127.0.0.1:{self.voice.server_port}/tts/bytes",
                 "CLARP_CLAUDE_PROGRAM": "/nonexistent", "CLARP_CODEX_PROGRAM": "/nonexistent", "CLARP_AGY_PROGRAM": "/nonexistent",
                 "CLARP_GROK_PROGRAM": "/nonexistent", "CLARP_OPENCODE_PROGRAM": "/nonexistent", "CLARP_MUSE_PROGRAM": "/nonexistent"}
        if self.claude_account:
            told = subprocess.run(["claude-account", "token", self.claude_account], capture_output=True, text=True, check=True)
            kept = root / "claude-access"
            kept.touch(0o600)
            kept.write_text(told.stdout.strip(), encoding="utf-8")
            world["CLARP_CLAUDE_PROGRAM"] = self._tool("claude", f'export CLAUDE_CODE_OAUTH_TOKEN="$(cat {kept})"\n')
        if self.codex_home:
            saved = Path.home() / ".codex"
            if self.codex_home.is_relative_to(saved) or (self.codex_home / "auth.json").is_symlink():
                raise RuntimeError(f"{self.codex_home} is not a login of its own")
            (self.codex_home / "config.toml").write_text('cli_auth_credentials_store = "file"\n', encoding="utf-8")
            shut_in += ["--bind", str(self.codex_home), str(home / ".codex")]
            world["CLARP_CODEX_PROGRAM"] = self._tool("codex")
        for name, value in world.items():
            shut_in += ["--setenv", name, value]
        host = [str(root / "bin/clarp-host"), "--data", str(root / "data"), "--run", str(root / "run"), "--cwd", str(root / "work"),
                "--listen", "127.0.0.1:0", "--shim", str(root / "bin/clarp-shim"), "--launcher", "direct", "--accounts", "none",
                "--config", str(root / "config"), "--speech-keys", str(root / "speech.toml"), "--name", "call-live-thinking"]
        self.process = subprocess.Popen(["nice", "-n", "19", *shut_in, *host], stdin=subprocess.DEVNULL,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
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

    def try_(self, method: str, path: str, body: object = None, timeout: float = 100) -> tuple[int, dict]:
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.address + path, method=method, data=data, headers={
            "Authorization": f"Bearer {self.phone or self.token}", "Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(request, timeout=timeout) as answer:
                return answer.status, json.loads(answer.read() or b"{}")
        except urllib.error.HTTPError as why:
            said = why.read()
            return why.code, json.loads(said) if said.startswith(b"{") else {"error": said[:400].decode(errors="replace")}

    def ask(self, method: str, path: str, body: object = None) -> dict:
        status, told = self.try_(method, path, body)
        if status >= 300:
            raise RuntimeError(f"{method} {path}: {status} {told}")
        return told

    def _listen(self) -> None:
        """Keeps every event, with when it came."""
        request = urllib.request.Request(self.address + "/events?live=*", headers={"Authorization": f"Bearer {self.token}"})
        stream = urllib.request.urlopen(request, timeout=600)

        def read() -> None:
            try:
                for line in stream:
                    if line.startswith(b"data:"):
                        self.events.append((time.time(), json.loads(line[5:])))
            except (OSError, ValueError):
                pass  # the Host is gone, and the run with it

        threading.Thread(target=read, daemon=True).start()

    def started(self, since: float, until: float) -> dict[str, int]:
        """The processes of models that began in this time, counted by where and as what."""
        log = self.root / "started.log"
        lines = log.read_text(encoding="utf-8", errors="replace").splitlines() if log.exists() else []
        rows = [line.split(" ", 2) for line in lines if re.match(r"\d+ /", line)]
        return dict(Counter(re.sub(r"-[0-9a-f]{6,}", "", Path(folder).name) + " " + args[:40]
                            for at, folder, args in rows if since <= int(at) / 1000 <= until))
