"""A model that is kept at hand, as the Host keeps the two of a recording (`judge.rs`, `Conversation`).

It is started once. `claude` reads its instructions and the whole world without any words, and is then told what is new.
`agy` has each question in a conversation of its own (`anew`), and is told everything each time.
"""

from __future__ import annotations

import json
import os
import queue
import shutil
import subprocess
import tempfile
import threading
import time
from pathlib import Path

# What Antigravity is given of its user's home: the login linked, the settings copied (`agy.rs`, `OWN_HOME`). In that home
# it also keeps every conversation, and lets go of the oldest: these must not push out those of the owner's agents.
LINKED = ("oauth_creds.json", "google_accounts.json", "installation_id", "antigravity-cli/antigravity-oauth-token",
          "antigravity-cli/installation_id")
COPIED = ("antigravity-cli/settings.json", "antigravity-cli/cache/onboarding.json")


def since(before: dict, now: dict) -> dict:
    """The fields that are different. Of the words, only the segments."""
    news = {key: value for key, value in now.items() if value != before.get(key)}
    if "stream" in news:
        news["stream"] = [one for one in now["stream"] if one not in before["stream"]]
    return {**news, "unsettled": now["unsettled"]}


class Kept:
    """One conversation. `tell` answers with what it said and how many milliseconds that took."""

    def __init__(self, tool: str, model: str, effort: str, instructions: str, schema: str, system: str) -> None:
        self.tool, self.asked, self.lines = tool, 0, queue.Queue()
        self.place = Path(tempfile.mkdtemp(prefix="live-agent-kept-", dir="/var/tmp"))
        env = {k: v for k, v in os.environ.items() if not k.startswith(("CLARP_", "POD_", "CLAUDE"))}
        if tool == "agy":
            theirs, home = Path.home() / ".gemini", self.place / "home/.gemini"
            for name in LINKED + COPIED:
                if (theirs / name).exists():
                    (home / name).parent.mkdir(parents=True, exist_ok=True)
                    if name in LINKED:
                        (home / name).symlink_to(theirs / name)
                    else:
                        shutil.copy(theirs / name, home / name)
            env["HOME"] = str(self.place / "home")
            command = ["agy", "acp", "--disable-telemetry", "--sandbox", "--include-default-customizations=false"]
        else:
            told = (f"{system}\n\n{instructions}\n\nReturn only the assistant answer as one JSON object matching this exact "
                    f"schema: {schema}")
            (self.place / "system.txt").write_text(told, encoding="utf-8")
            command = ["claude", "-p", "--no-session-persistence", "--strict-mcp-config", "--tools", "", "--disable-slash-commands",
                       "--setting-sources", "", "--system-prompt-file", str(self.place / "system.txt"), "--model", model,
                       *(["--effort", effort] if effort else []),
                       "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"]
        work = self.place / "work"
        work.mkdir()
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                        text=True, cwd=work, env=env)
        threading.Thread(target=self._read, daemon=True).start()
        if tool == "agy":
            ready = self._call("initialize", {"protocolVersion": 1, "clientInfo": {"name": "eval", "version": "1"}, "clientCapabilities": {
                "fs": {"readTextFile": False, "writeTextFile": False}, "terminal": False}}, 60)[0]
            self.model, able = model, ready["agentCapabilities"].get("_meta", {}).get("antigravity", {}).get("systemPrompt", {})
            told = f"{instructions}\n\nReturn only a JSON answer matching this schema: {schema}"
            self.told, self.appends = told, able.get("append")
            self.anew()

    def anew(self) -> None:
        """Another conversation, that knows nothing of the last. Only `agy` can: starting it takes a processor for seconds."""
        self.head = "" if self.appends else self.told + "\n\n"
        meta = {"_meta": {"antigravity": {"systemPrompt": {"append": self.told}}}} if self.appends else {}
        self.session = self._call("session/new", {"cwd": str(self.place / "work"), "mcpServers": [], **meta}, 60)[0]["sessionId"]
        self._call("session/set_model", {"sessionId": self.session, "modelId": self.model}, 60)

    def _read(self) -> None:
        for line in self.process.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def _next(self, until: float) -> dict:
        try:
            line = self.lines.get(timeout=max(0.0, until - time.monotonic()))
        except queue.Empty:
            raise TimeoutError("no answer in time") from None
        if line is None:
            raise EOFError("the tool ended")
        try:
            return json.loads(line)
        except ValueError:
            return {}

    def _write(self, message: dict) -> None:
        self.process.stdin.write(json.dumps(message, ensure_ascii=False) + "\n")
        self.process.stdin.flush()

    def _call(self, method: str, params: dict, seconds: float) -> tuple[dict, str]:
        self.asked += 1
        number, said, until = self.asked, "", time.monotonic() + seconds
        self._write({"jsonrpc": "2.0", "id": number, "method": method, "params": params})
        while True:
            got = self._next(until)
            if got.get("id") == number and "method" not in got:
                if "error" in got:
                    raise RuntimeError(str(got["error"])[:300])
                return got["result"], said
            if "method" in got and "id" in got:
                self._write({"jsonrpc": "2.0", "id": got["id"], "error": {"code": -32601, "message": "Method not found"}})
            update = got.get("params", {}).get("update", {}) if got.get("method") == "session/update" else {}
            if update.get("sessionUpdate") == "agent_message_chunk":
                said += (update.get("content") or {}).get("text", "")

    def tell(self, shown: dict, seconds: float) -> tuple[str, int]:
        words, began = "INPUT:\n" + json.dumps(shown, ensure_ascii=False, separators=(",", ":")), time.monotonic()
        if self.tool == "agy":
            words, self.head = self.head + words, ""
            said = self._call("session/prompt", {"sessionId": self.session, "prompt": [{"type": "text", "text": words}]}, seconds)[1]
        else:
            self._write({"type": "user", "message": {"role": "user", "content": words}})
            got: dict = {}
            while got.get("type") != "result":
                got = self._next(began + seconds)
            if got.get("is_error"):
                raise RuntimeError(str(got.get("result"))[:300])
            said = got.get("result") or ""
        return said, round((time.monotonic() - began) * 1000)

    def end(self) -> None:
        if self.process.stdin.closed:
            return
        self.process.stdin.close()
        try:
            self.process.wait(5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        for _ in range(5):
            shutil.rmtree(self.place, ignore_errors=True)
            if not self.place.exists():
                break
            time.sleep(0.5)
