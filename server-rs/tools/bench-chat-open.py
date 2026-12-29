#!/usr/bin/env python3
"""What opening the app and opening a chat cost on a disposable release Host with a used fleet.

Everything in it is made up here: the agents, their conversations (words drawn from a small list),
their artifacts. It measures, over HTTP on loopback, what a phone waits for (p50, p95, p99 in ms):
the list of agents, the Host's own reads, a chat opened for the first time since the Host started,
one opened again, one opened after another agent wrote, one in which other agents' turns stand hidden
between the user's, its older pages (also of agents that have gone to rest), and the reads of an app that comes to the front, asked for together. Then it leaves the Host alone with its event streams
open and counts what it does by itself: processor time, wake-ups and reads.

Compare two builds on one machine, on the same store, taking turns:

  python3 tools/bench-chat-open.py run --bin before=PATH/clarp-host --bin after=PATH/clarp-host

`--json FILE` keeps the figures. It starts itself in namespaces of its own (loopback only, an empty
/run, its own process ids), so the Host under test reaches no service manager, peer or provider.
"""
import argparse
import concurrent.futures
import http.client
import json
import os
from pathlib import Path
import random
import shutil
import socket
import subprocess
import sys
import threading
import time

import scratch

SMALL = os.environ.get("BENCH_SMALL") == "1"  # to try the script, never to measure with
AGENTS = 8 if SMALL else 60
ARCHIVED = 4 if SMALL else 90
LONG_CHATS = 3 if SMALL else 12
LONG_ROWS = 400 if SMALL else 1_500
SHORT_ROWS = 40
SHARED_CHATS = 2 if SMALL else 8  # long chats that other agents write in too
NATIVE_CHATS = 1 if SMALL else 3
NATIVE_TURNS = 3 if SMALL else 40
ARTIFACTS = 4 if SMALL else 60
STREAMS = 6
PACKED = {"Accept-Encoding": "gzip, identity;q=0"}
WORDS = ("the page of a chat is read from its log and packed for the phone that asked while other "
         "agents build test review plan and report what they found in a file or a table").split()


def prose(rng, words):
    return " ".join(rng.choice(WORDS) for _ in range(words)).capitalize() + "."


class Client:
    """One kept connection, as an app holds."""

    def __init__(self, address):
        self.address = address
        self.conn = None

    def ask(self, method, path, body=None, headers=None, ok=(200, 201, 202, 304)):
        if self.conn is None:
            self.conn = http.client.HTTPConnection(self.address, timeout=60)
            self.conn.connect()
            self.conn.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        data = None if body is None else json.dumps(body)
        began = time.perf_counter()
        self.conn.request(method, path, data, {"Content-Type": "application/json", **(headers or {})})
        answer = self.conn.getresponse()
        got = answer.read()
        took = (time.perf_counter() - began) * 1000
        if answer.status not in ok:
            raise RuntimeError(f"{method} {path.split('?')[0]} answered {answer.status}: {got[:300]!r}")
        return took, answer, got

    def json(self, method, path, body=None):
        return json.loads(self.ask(method, path, body)[2])


class Host:
    def __init__(self, binary, root, rest_after_s=None):
        env = {"HOME": str(root / "home"), "TMPDIR": str(root / "tmp"),
               "PATH": str(root / "bin"), "CLARP_HEARTBEATS_DISABLED": "1", "LANG": "C"}
        if rest_after_s:
            env["CLARP_ACTIVE_IDLE_RETIRE_SECS"] = str(rest_after_s)
        for name in ("home", "tmp", "bin", "work"):
            (root / name).mkdir(exist_ok=True)
        if not (root / "bin/sh").exists():
            (root / "bin/sh").symlink_to("/bin/sh")
        self.began = time.perf_counter()
        self.proc = subprocess.Popen(
            [binary, "--listen", "127.0.0.1:0", "--data", root / "data", "--run", root / "run",
             "--cwd", root / "work", "--engine", "sqlite", "--accounts", "none", "--launcher", "direct"],
            cwd=root / "work", env=env, stderr=subprocess.PIPE, text=True)
        prefix = "clarp-host listens on "
        for line in self.proc.stderr:
            if line.startswith(prefix):
                self.address = line[len(prefix):].strip()
                break
        else:
            raise RuntimeError("the Host did not listen")
        threading.Thread(target=self.drain, daemon=True).start()
        self.client = Client(self.address)
        while True:
            start = self.client.json("GET", "/host/start")
            if start["opening"] == 0 and start["stage"] == "started":
                break
            time.sleep(0.01)
        if start["broken"]:
            raise RuntimeError(f"{start['broken']} agents did not open")
        self.ready_ms = (time.perf_counter() - self.began) * 1000

    def drain(self):
        for _ in self.proc.stderr:
            pass

    def close(self):
        self.proc.terminate()
        try:
            self.proc.wait(20)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()

    def counters(self):
        proc = Path("/proc") / str(self.proc.pid)
        stat = (proc / "stat").read_text().rsplit(")", 1)[1].split()
        out = {"cpu_ms": (int(stat[11]) + int(stat[12])) * 1000 / os.sysconf("SC_CLK_TCK"),
               "wakes": 0, "sched_ms": 0.0}
        for task in (proc / "task").iterdir():
            try:
                out["sched_ms"] += int((task / "schedstat").read_text().split()[0]) / 1e6
                for line in (task / "status").read_text().splitlines():
                    if line.startswith("voluntary_ctxt_switches"):
                        out["wakes"] += int(line.split()[1])
            except FileNotFoundError:
                continue
        for line in (proc / "io").read_text().splitlines():
            name, value = line.split(": ")
            if name in ("rchar", "syscr", "syscw"):
                out[name] = int(value)
        return out


    def settled(self, most=90):
        """Waits until what the Host does by itself after a start (its search index) is done."""
        until, quiet, last = time.monotonic() + most, 0, self.counters()["syscw"]
        while quiet < 3:
            if time.monotonic() > until:
                raise RuntimeError("the Host did not come to rest")
            time.sleep(1)
            now = self.counters()["syscw"]
            quiet, last = quiet + 1 if now - last < 20 else 0, now


    def rested(self, most=60):
        """Waits until every agent has given its thread back, as agents left alone do. The Host's own
        (`clarp-...`) may stay awake."""
        until = time.monotonic() + most
        while any(name.startswith("agent-") and not name.startswith("agent-clarp-")
                  for name in map(self.thread_name, Path(f"/proc/{self.proc.pid}/task").iterdir())):
            if time.monotonic() > until:
                raise RuntimeError("the agents did not come to rest")
            time.sleep(0.2)

    @staticmethod
    def thread_name(task):
        try:
            return (task / "comm").read_text()
        except (FileNotFoundError, ProcessLookupError):
            return ""


def imported(rng, n, rows, shared=False):
    """An agent as another Host would hand it over, with its conversation. `shared`: one turn in four
    answers another agent, and is hidden from the user's chat."""
    session = f"{'shared' if shared else 'sample'}-{n:03d}"
    turns = []
    for k in range(rows):
        user = k % 6 == 0
        row = {"id": f"row-{n}-{k}", "role": "user" if user else "assistant",
               "timestamp": f"2025-01-{1 + k * 27 // rows:02d}T{k % 24:02d}:{k % 60:02d}:00Z",
               "text": prose(rng, 20 if user else rng.choice((8, 30, 60, 220))),
               "trace_id": f"trace-{n}-{k // 6}"}
        if not user:
            row["phase"] = "final" if k % 6 == 5 else None
            if k % 6 in (2, 3):
                row["tools"] = [{"id": f"call-{n}-{k}-{t}", "name": "Bash", "status": "completed",
                                 "input": {"command": prose(rng, 12)}, "output": prose(rng, 80)}
                                for t in range(3)]
        if shared and k // 6 % 4 == 3:
            row.update(audience="agents", origin="agent", sender_agent_id="bench-0001")
        turns.append(row)
    agent = {"agent_id": f"bench-{'shared-' if shared else ''}{n:04d}", "session": session, "persona": f"Sample {n}",
             "backend": "scripted", "cwd": "", "role": "agent", "busy": False, "muted": True}
    if n >= AGENTS and not shared:
        agent["archived_at"] = 1_700_000_000_000
    return {"agent": agent, "from": "http://127.0.0.1:1", "turns": turns, "plans": [],
            "library": [], "picture": None, "portraits": []}


def settle(client, session, answers):
    until = time.monotonic() + 60
    while time.monotonic() < until:
        rows = client.json("GET", f"/log?session={session}&limit=500")["turns"]
        if sum(row["role"] == "assistant" for row in rows) >= answers:
            return
        time.sleep(0.05)
    raise RuntimeError(f"{session} did not answer")


def build(binary, root):
    rng = random.Random(28)
    host = Host(binary, root)
    try:
        bodies = [imported(rng, n, LONG_ROWS if n < LONG_CHATS else SHORT_ROWS)
                  for n in range(AGENTS + ARCHIVED)]
        bodies += [imported(rng, n, LONG_ROWS, shared=True) for n in range(SHARED_CHATS)]
        for body in bodies:
            body["agent"]["cwd"] = str(root / "work")
            host.client.ask("POST", "/agents/import", body)
        for n in range(ARTIFACTS):
            host.client.ask("POST", "/artifacts", {
                "session": f"sample-{n % AGENTS:03d}", "type": "document", "title": f"Report {n}",
                "summary": "What it found", "payload": {"content": prose(rng, 2_000)}})

        def talk(k):
            client = Client(host.address)
            session = client.json("POST", "/agents", {"name": f"Native {k}", "backend": "scripted"})
            session = session.get("session") or session["agent"]["session"]
            for n in range(NATIVE_TURNS):
                said = prose(random.Random(n * 7 + k), 60)
                client.ask("POST", "/send", {"session": session, "text": said, "client_msg_id": f"m-{k}-{n}"})
                settle(client, session, n + 1)
            return session

        with concurrent.futures.ThreadPoolExecutor(NATIVE_CHATS) as pool:
            native = list(pool.map(talk, range(NATIVE_CHATS)))
        host.settled()
    finally:
        host.close()
    (root / "native.json").write_text(json.dumps(native))


def at(times, share):
    times = sorted(times)
    return times[min(len(times) - 1, int(len(times) * share))]


class Figures:
    def __init__(self):
        self.times = {}
        self.sizes = {}

    def add(self, name, took, size=None):
        self.times.setdefault(name, []).append(took)
        if size is not None:
            self.sizes[name] = size


def log_path(session, extra=""):
    return f"/log?session={session}&limit=100&include_automated=0&include_tool_details=0&coordination=auto{extra}"


class Listener(threading.Thread):
    """An app's event stream, left open."""

    def __init__(self, address, query=""):
        super().__init__(daemon=True)
        self.conn = http.client.HTTPConnection(address)
        self.conn.request("GET", "/events" + query)
        self.answer = self.conn.getresponse()
        self.bytes = 0
        self.start()

    def run(self):
        try:
            while chunk := self.answer.read1(65536):
                self.bytes += len(chunk)
        except (OSError, ValueError, AttributeError):
            pass


def measure(binary, root, figures, rounds, idle_s):
    host = Host(binary, root)
    client = host.client
    native = json.loads((root / "native.json").read_text())
    chats = [f"sample-{n:03d}" for n in range(LONG_CHATS)]
    shared = [f"shared-{n:03d}" for n in range(SHARED_CHATS)]

    def timed(name, path, headers=PACKED, who=client):
        took, answer, body = who.ask("GET", path, headers=headers)
        figures.add(name, took, len(body))
        return answer, body

    def write_elsewhere():
        client.ask("POST", "/tools/run", {}, ok=range(200, 500))

    try:
        figures.add("start until every agent is open", host.ready_ms)
        timed("snapshot, first after start", "/agents/snapshot?include_archived=0")
        for session in shared:
            timed("chat with agents' turns hidden, first open", log_path(session))
        for session in chats + native:
            timed("chat, first open", log_path(session))
        for n in range(rounds):
            timed("snapshot, unchanged", "/agents/snapshot?include_archived=0")
            timed("status", "/status")
            timed("server-info", "/server-info")
            timed("chat, open again", log_path(chats[n % LONG_CHATS]))
            timed("artifacts, unchanged", "/artifacts?limit=100")
            write_elsewhere()
            timed("snapshot, after a write", "/agents/snapshot?include_archived=0")
            timed("snapshot with archived, after a write", "/agents/snapshot")
            timed("chat, open again after a write", log_path(chats[n % LONG_CHATS]))
            timed("chat with tools, limit 300", f"/log?session={chats[n % LONG_CHATS]}&limit=300")
            # Each with a limit of its own, so no answer kept from before is given.
            other = f"/log?session={shared[n % SHARED_CHATS]}&include_automated=0&include_tool_details=0"
            timed("chat with agents' turns hidden", f"{other}&coordination=auto&limit={60 + n}", headers={})
            timed("chat with agents' turns hidden, conversation view",
                  f"{other}&coordination=auto&view=conversation&limit={60 + n}", headers={})
            page = json.loads(client.ask("GET", log_path(chats[n % LONG_CHATS]))[2])
            for back in range(3):
                answer, body = timed(f"older page {back + 1}", log_path(
                    chats[n % LONG_CHATS], f"&before={page['turns'][0]['id']}&depth={n}"), headers={})
                page = json.loads(body)

        # A turn is said and answered, and the chat read as the app reads it then.
        for n in range(rounds // 4):
            session = native[n % len(native)]
            before = len(client.json("GET", f"/log?session={session}&limit=500")["turns"])
            client.ask("POST", "/send", {"session": session, "text": f"again {n}", "client_msg_id": f"again-{n}"})
            until = time.monotonic() + 20
            while len(client.json("GET", f"/log?session={session}&limit=500")["turns"]) < min(500, before + 2):
                if time.monotonic() > until:
                    raise RuntimeError("no answer")
                time.sleep(0.02)
            timed("chat, after its own turn", log_path(session))
            timed("snapshot, after a turn", "/agents/snapshot?include_archived=0")

        # An app that comes to the front asks for these at once.
        others = [Client(host.address) for _ in range(5)]
        for other in others:
            other.ask("GET", "/status")
        with concurrent.futures.ThreadPoolExecutor(len(others)) as pool:
            for n in range(rounds):
                write_elsewhere()
                paths = ["/server-info", "/status", "/agents/snapshot?include_archived=0",
                         "/artifacts?limit=100", log_path(chats[n % LONG_CHATS])]
                began = time.perf_counter()
                list(pool.map(lambda pair: pair[0].ask("GET", pair[1], headers=PACKED), zip(others, paths)))
                figures.add("app to the front, all five reads", (time.perf_counter() - began) * 1000)

        streams = [Listener(host.address, f"?live={chats[0]}&chat_previews=1" if n % 2 else "")
                   for n in range(STREAMS)]
        before = host.counters()
        turns = 12
        for n in range(turns):
            client.ask("POST", "/send", {"session": native[0], "text": f"told {n}", "client_msg_id": f"told-{n}"})
            time.sleep(0.1)
        time.sleep(0.5)
        after = host.counters()
        figures.add("processor time per turn, streams open", (after["sched_ms"] - before["sched_ms"]) / turns)
        host.settled()
        before = host.counters()
        time.sleep(idle_s)
        after = host.counters()
        for key in before:
            figures.add(f"idle, per second: {key}", (after[key] - before[key]) / idle_s)
        del streams
    finally:
        host.close()
    measure_resting(binary, root, figures, chats)


def measure_resting(binary, root, figures, chats):
    """The chats of agents at rest, as most of a fleet is: opened again, and read back page by page."""
    host = Host(binary, root, rest_after_s=1)
    try:
        for session in chats:
            host.client.ask("GET", log_path(session))
        host.rested()
        for session in chats:
            took, _, body = host.client.ask("GET", log_path(session, "&delivery_since=0"))
            figures.add("agent at rest: chat, open again", took, len(body))
            for back in range(5):
                page = json.loads(body)
                if not page["has_more"]:
                    break
                took, _, body = host.client.ask("GET", log_path(session, f"&before={page['turns'][0]['id']}"))
                figures.add(f"agent at rest: older page {'1' if back == 0 else '2 to 5'}", took, len(body))
        host.rested(0)
    finally:
        host.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("command", choices=("fixture", "run"))
    parser.add_argument("--bin", action="append", required=True, metavar="NAME=PATH")
    parser.add_argument("--fixture", type=Path, help="a store kept between runs (made when it is not there)")
    parser.add_argument("--rounds", type=int, default=40)
    parser.add_argument("--starts", type=int, default=4, help="Host starts per build, taking turns")
    parser.add_argument("--idle", type=float, default=5.0)
    parser.add_argument("--json", type=Path)
    asked = parser.parse_args()
    builds = [(name, Path(path).resolve()) for name, path in (item.split("=", 1) for item in asked.bin)]
    with scratch.directory("clarp-chat-open-") as made:
        kept = (asked.fixture or Path(made) / "fixture").resolve()
        if not (kept / "native.json").exists():
            kept.mkdir(parents=True, exist_ok=True)
            began = time.monotonic()
            build(builds[0][1], kept)
            print(f"fixture made in {time.monotonic() - began:.1f} s", flush=True)
        if asked.command == "fixture":
            return
        figures = {name: Figures() for name, _ in builds}
        for start in range(asked.starts):
            for name, binary in builds if start % 2 == 0 else reversed(builds):
                root = Path(made) / f"{name}-{start}"
                shutil.copytree(kept, root, symlinks=True, ignore=shutil.ignore_patterns("run", "tmp"))
                measure(binary, root, figures[name], asked.rounds, asked.idle)
                shutil.rmtree(root)
        out = {}
        for case in figures[builds[0][0]].times:
            print(case)
            for name, _ in builds:
                times = figures[name].times[case]
                line = {"p50": at(times, .5), "p95": at(times, .95), "p99": at(times, .99), "n": len(times),
                        "bytes": figures[name].sizes.get(case)}
                out.setdefault(name, {})[case] = line
                print(f"  {name:8} p50 {line['p50']:9.2f}  p95 {line['p95']:9.2f}  p99 {line['p99']:9.2f}"
                      f"  n={line['n']}" + (f"  {line['bytes']} bytes" if line["bytes"] else ""))
        if asked.json:
            asked.json.write_text(json.dumps(out, indent=1))


if __name__ == "__main__":
    if os.environ.get("BENCH_ISOLATED") != "1":
        os.environ["BENCH_ISOLATED"] = "1"
        os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--net", "--mount", "--pid", "--fork",
                              "--kill-child", "--mount-proc", "sh", "-ec",
                              'mount -t tmpfs tmpfs /run; ip link set lo up; exec "$@"', "bench",
                              sys.executable, os.path.abspath(__file__), *sys.argv[1:]])
    if socket.if_nameindex() != [(1, "lo")] or any(Path("/run").iterdir()):
        raise SystemExit("not in namespaces of its own")
    main()
