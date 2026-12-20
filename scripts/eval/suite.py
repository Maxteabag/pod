"""Container-only Host driver. No external API target or preexisting data directory."""

import contextlib
import http.client
import json
import os
import re
import secrets
import subprocess as sp
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import local_model
from signin import login

LAB = Path("/opt/lab")
BUILTINS = {
    "clarp-" + name
    for name in (
        "message-delegator",
        "tool-explainer",
        "audio-bookkeeper",
        "heartbeat-decider",
        "quota-monitor",
        "label-auditor",
        "goal-keeper",
    )
}
MODEL = {
    "codex": "gpt-6.3-astra",
    "opencode": "opencode/big-pickle",
    "offline": "unavailable",
    "qwen": "Qwen3-4B-Instruct-2507",
}
DAY = 86400000


def check(condition, why):
    if not condition:
        raise AssertionError(why)


def wait(fn, why, seconds=55):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = fn()
        if value:
            return value
        time.sleep(0.2)
    raise AssertionError("timed out waiting for " + why)


def scrub(data):
    if isinstance(data, list):
        return [scrub(x) for x in data]
    if isinstance(data, dict):
        return {
            k: scrub(v)
            for k, v in data.items()
            if k.lower()
            not in (
                "token",
                "authorization",
                "api_key",
                "provider_turn",
                "reasoning",
                "thinking",
            )
        }
    return data


OUTPUT = threading.Lock()


def emit(**data):
    # A late provider reply must never split another case's JSONL record.
    encoded = json.dumps(scrub(data), ensure_ascii=False)
    with OUTPUT:
        print(encoded, flush=True)


class Bridge(BaseHTTPRequestHandler):
    """Forward the actual Host prompt to a fresh model process. Never supply verdicts."""

    def log_message(self, *args):
        pass

    def do_POST(self):
        h = self.server.fixture
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/tts/bytes":
            content, mime = bytes(range(250)) * 24, "audio/mpeg"
        else:
            worker = self.headers.get("X-Pod-Janitor-Id", "labels")
            h.emit(inference=worker, request=payload)
            h.started.set()
            try:
                if self.path == "/judge":
                    prompt = (
                        "Return a JSON object directly keyed by the supplied question IDs. "
                        "Each value has choice and probabilities over the offered choices.\n"
                        + json.dumps(payload)
                    )
                else:
                    system, user = payload["messages"]
                    h.visuals = json.loads(user["content"]).get("visual_candidates", [])
                    prompt = system["content"] + "\n\nChat data:\n" + user["content"]
                response, tokens = h.infer(prompt)
                h.emit(inference=worker, reply=response, tokens=tokens)
                h.release.wait(20)
                if self.path == "/judge":
                    answers = json.loads(response)
                    if "answers" in answers:
                        answers = answers["answers"]
                    check(
                        answers.keys() == payload["questions"].keys(),
                        "mismatched label IDs",
                    )
                    body = {"answers": answers}
                else:
                    body = {
                        "choices": [{"message": {"content": response}}],
                        "usage": {"total_tokens": tokens},
                    }
                content, mime = json.dumps(body).encode(), "application/json"
            except Exception as exc:  # noqa: BLE001 - record this case without leaking login details
                why = (
                    str(exc) if isinstance(exc, AssertionError) else type(exc).__name__
                )
                h.errors.append(why)
                h.emit(inference_error=why)
                with contextlib.suppress(ConnectionError):
                    self.send_error(502)
                return
        try:
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            self.wfile.write(content)
        except ConnectionError:
            h.emit(inference_error="Host closed the request")
            h.errors.append("Host closed the request")


class Host:
    def __init__(self, provider, repeat, case, root):
        self.provider, self.repeat, self.case, self.root = provider, repeat, case, root
        self.token = secrets.token_hex(32)
        self.clock = root / "offset"
        self.work = root / "work"
        self.work.mkdir()
        self.threads = {}
        self.errors = []
        self.started, self.release = threading.Event(), threading.Event()
        self.release.set()

    def emit(self, **fields):
        emit(repeat=self.repeat, case=self.case, **fields)

    def infer(self, prompt, timeout=25):
        check(self.provider != "offline", "unexpected inference")
        if self.provider == "qwen":
            reply, usage = local_model.infer(prompt)
            return reply, usage["total_tokens"]
        if self.provider == "codex":
            cmd = [
                "codex",
                "exec",
                "--ignore-user-config",
                "--ignore-rules",
                "--ephemeral",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "--json",
                "--disable",
                "shell_tool",
                "-c",
                'model_reasoning_effort="low"',
                "-m",
                MODEL["codex"],
                "-",
            ]
        else:
            cmd = ["opencode", "run", "--format", "json", "--model", MODEL["opencode"]]
        out = sp.run(
            cmd,
            check=False,
            input=prompt,
            text=True,
            cwd=self.root,
            capture_output=True,
            timeout=timeout,
        )
        check(out.returncode == 0, "inference process failed")
        answer, tokens = "", 0
        for line in out.stdout.splitlines():
            row = json.loads(line)
            if row["type"] == "turn.completed":
                tokens = sum(row["usage"][k] for k in ("input_tokens", "output_tokens"))
            if (
                row["type"] == "item.completed"
                and row["item"]["type"] == "agent_message"
            ):
                answer = row["item"]["text"]
            if row["type"] == "text":
                answer += row["part"]["text"]
            if row["type"] == "step_finish":
                tokens += sum(row["part"]["tokens"][k] for k in ("input", "output"))
        check(answer and tokens > 0, "missing inference receipt")
        return answer, tokens

    @contextlib.contextmanager
    def start(self):
        with ThreadingHTTPServer(("127.0.0.1", 0), Bridge) as bridge:
            bridge.daemon_threads = False
            bridge.fixture = self
            threading.Thread(target=bridge.serve_forever, daemon=True).start()
            url = f"http://127.0.0.1:{bridge.server_port}"
            config = self.root / "speech.toml"
            config.write_text(
                '[tts]\nprovider="cartesia"\n[cartesia]\napi_key="fixture"\n'
                '[cartesia.voices]\nMaximus="fixture-voice"\n'
            )
            cmd = [
                "clarp-host",
                "--listen",
                "127.0.0.1:0",
                "--data",
                self.root / "data",
                "--run",
                self.root / "run",
                "--launcher",
                "direct",
                "--shim",
                LAB / "clarp-shim",
                "--cwd",
                self.work,
                "--modules-preset",
                "full",
                "--janitors-checked-every-ms",
                "200",
                "--heartbeats-checked-every-ms",
                "200",
                "--goals-kept-every-ms",
                "500",
                "--speech-keys",
                config,
            ]
            if self.case in (16, 23):
                cmd += ["--accounts", "select", "--seats-tool", LAB / "seats.py"]
            else:
                cmd += ["--accounts", "none"]
            env = dict(
                os.environ,
                HOME=str(self.root),
                CLARP_HOST_TOKEN=self.token,
                CLARP_CODEX_PROGRAM=str(LAB / "transcript.py"),
                CLARP_TEST_CLOCK_OFFSET_FILE=str(self.clock),
                POD_JANITOR_LOCAL_MODEL=MODEL[self.provider],
                POD_JANITOR_LOCAL_URL=url,
                CLARP_CARTESIA_ENDPOINT=url + "/tts/bytes",
                CLARP_JUDGE_ENDPOINT=url + "/judge",
                TYPESAFE_API_KEY="fixture",
            )
            log = self.root / "host.log"
            with log.open("w") as err:
                self.proc = sp.Popen(
                    cmd,
                    env=env,
                    cwd=self.work,
                    stderr=err,
                    stdout=sp.DEVNULL,
                    stdin=sp.DEVNULL,
                )
            try:

                def address():
                    check(self.proc.poll() is None, "Host exited during startup")
                    return re.search(
                        r"clarp-host listens on 127\.0\.0\.1:(\d+)", log.read_text()
                    )

                self.port = int(wait(address, "ephemeral listener", 20)[1])
                check(self.port > 1024 and self.port != 7690, "unsafe listener")
                check(self.api("/peers") == [], "unexpected peers")
                rows = self.api("/agents/snapshot")["agents"]
                check(
                    all(
                        a["session"] in BUILTINS and a["cwd"] == str(self.work)
                        for a in rows
                    ),
                    "unexpected initial fleet",
                )
                self.emit(
                    listener=self.port, host=self.api("/pairing/identity")["server_id"]
                )
                for module, name in [
                    ("intentions", "capture"),
                    ("intentions", "decision_catcher"),
                    ("intentions", "idle"),
                    ("intentions", "hygiene"),
                    ("stories", "storyteller"),
                ]:
                    self.patch(name, enabled=False, module=module)
                yield self
                check(not self.errors, "inference failure " + str(self.errors))
                check(self.api("/peers") == [], "unexpected peers after evaluation")
                check(
                    self.proc.poll() is None and "panicked at" not in log.read_text(),
                    "Host panic",
                )
            finally:
                self.release.set()
                receipts = Path("/tmp/qwen-calls")
                if self.provider == "qwen" and receipts.exists():
                    for line in receipts.read_text().splitlines():
                        self.emit(native_model=json.loads(line))
                    receipts.unlink()
                self.proc.terminate()
                try:
                    self.proc.wait(timeout=5)
                except sp.TimeoutExpired:
                    self.proc.kill()
                    self.proc.wait()
                bridge.shutdown()
                self.emit(
                    host_exit=self.proc.returncode,
                    panics=log.read_text().count("panicked at"),
                )

    def api(self, path, body=None, method=None, *, record=True):
        check(
            self.proc.poll() is None
            and path.startswith("/")
            and not path.startswith("//"),
            "fixture unavailable",
        )
        if self.errors:
            raise RuntimeError("provider failed")
        method = method or ("GET" if body is None else "POST")
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=35)
        try:
            conn.request(
                method,
                path,
                json.dumps(body) if body is not None else None,
                {
                    "Authorization": "Bearer " + self.token,
                    "Content-Type": "application/json",
                },
            )
            reply = conn.getresponse()
            data = json.loads(reply.read() or "null")
        finally:
            conn.close()
        if record or reply.status >= 400:
            safe = {k: v for k, v in body.items() if k != "env"} if body else body
            self.emit(
                method=method, path=path, request=safe, http=reply.status, response=data
            )
        check(200 <= reply.status < 300, f"{method} {path} returned {reply.status}")
        return data

    def tool(self, tool, *args, **env):
        r = self.api("/tools/run", {"tool": tool, "argv": list(args), "env": env})
        check(r["exit"] == 0, tool + " " + args[0] + " refused")
        return r["stdout"]

    def patch(self, name, module="intentions", **config):
        return self.api(f"/modules/{module}/janitors/{name}", config, "PATCH")

    def runs(self, name, record=False):
        path = "/modules/" + ("stories" if name == "storyteller" else "intentions")
        return next(
            x for x in self.api(path, record=record)["janitors"] if x["id"] == name
        )["run_log"]

    def receipt(self, name, before):
        wait(lambda: self.runs(name) != before, name + " receipt")
        row = self.runs(name, True)[0]
        check(row["outcome"] != "error", str(row.get("reason")))
        return row

    def agent(self, session, name=None, **kw):
        self.threads[session] = str(uuid.uuid4())
        r = self.api(
            "/agents",
            dict(
                session=session,
                name=name or session.title(),
                backend="codex",
                cwd=str(self.work),
                **kw,
            ),
        )
        check(r["session"] == session, "wrong fixture agent")
        return r

    def stage(self, s, reply, hold=False, fork=""):
        for ext in ("release", "main", "fork"):
            (self.work / f"{s}.{ext}").unlink(missing_ok=True)
        (self.work / f"{s}.turn").write_text(
            json.dumps(
                {"reply": reply, "hold": hold, "fork": fork, "thread": self.threads[s]}
            )
        )

    def turns(self, s, record=False):
        return self.api("/log?session=" + s + "&limit=100", record=record)["turns"]

    def send(self, s, user, reply, hold=False, fork="", **extra):
        self.stage(s, reply, hold, fork)
        self.api(
            "/send",
            dict(session=s, text=user, client_msg_id=secrets.token_hex(8), **extra),
        )
        wait(lambda: (self.work / (s + ".main")).exists(), "chat process", 15)
        if not hold:
            wait(
                lambda: any(
                    x.get("text") == reply and x.get("role") == "assistant"
                    for x in self.turns(s)
                ),
                "committed reply",
                20,
            )
            self.turns(s, True)

    def advance(self, ms):
        tmp = self.root / "new-offset"
        tmp.write_text(str(ms))
        tmp.replace(self.clock)
        self.emit(clock_offset_ms=ms)


def main():
    from scenarios import dialogue, sense
    from workers import worker

    provider = sys.argv[1]
    check(
        Path("/.dockerenv").exists()
        and LAB.samefile(Path(__file__).parent)
        and os.getuid() == 1000
        and Path.home() == Path("/tmp/login")
        and re.search(r"CapBnd:\s*0+\s", Path("/proc/self/status").read_text()),
        "unverified runtime",
    )
    blocked = "No provider selected"
    if provider == "codex":
        try:
            login()
            # Check a real response on the chosen model before measuring Host calls.
            # The first CLI startup loads its bundled tools on a cold VM.
            with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
                probe = Host(provider, 0, 0, Path(tmp))
                start = time.monotonic()
                answer, tokens = probe.infer("Reply with exactly OK", timeout=90)
                check(answer.strip() == "OK", "provider readiness failed")
                emit(
                    event="model ready",
                    tokens=tokens,
                    latency_ms=int((time.monotonic() - start) * 1000),
                )
        except Exception as exc:  # noqa: BLE001 - record this case without leaking login details
            blocked = str(exc) if type(exc) is RuntimeError else type(exc).__name__
            emit(event="login failed", reason=blocked)
            provider = "offline"
            os.environ.pop("CODEX_HOME", None)
    else:
        Path.home().mkdir(mode=0o700)
    if provider == "qwen":
        wait(local_model.ready, "local inference server", 180)
        Path("/tmp/qwen").touch(exist_ok=False)
    emit(
        event="fixture ready",
        binaries=(LAB / "SHA256SUMS").read_text(),
        model=MODEL[provider],
    )
    for iteration in range(1, int(sys.argv[2]) + 1):
        for case in range(1, 29):
            if sys.argv[3] == "intentions" and 6 < case < 24:
                continue
            if (provider == "offline" and case not in {13, 14, 16, 19, 21, 22, 23}) or (
                provider == "opencode" and case in {15, 17, 20}
            ):
                emit(
                    repeat=iteration,
                    case=case,
                    status="blocked",
                    reason=blocked if provider == "offline" else "Codex required",
                )
                continue
            with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
                h = Host(provider, iteration, case, Path(tmp))
                try:
                    with h.start():
                        (sense if case >= 24 else dialogue if case <= 12 else worker)(h)
                    # Only score after server_close has joined all handlers.
                    check(not h.errors, "late inference error")
                    check(
                        h.proc.returncode == 0
                        and "panicked at" not in (h.root / "host.log").read_text(),
                        "unclean Host shutdown",
                    )
                except Exception as exc:  # noqa: BLE001 - record this case without leaking login details
                    h.emit(
                        status="blocked" if h.errors else "fail",
                        reason=h.errors[0]
                        if h.errors
                        else str(exc)
                        if isinstance(exc, AssertionError)
                        else f"{type(exc).__name__} {exc!s}"[:180],
                    )
                else:
                    h.emit(status="pass")
    return 0


if __name__ == "__main__":
    sys.exit(main())
