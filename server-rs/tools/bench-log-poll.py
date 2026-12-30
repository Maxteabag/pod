#!/usr/bin/env python3
"""Paired loopback /log reads on an isolated synthetic journal.

Build clarp-actor's log_fixture example and two release Hosts. Run
  python3 tools/bench-log-poll.py BEFORE AFTER target/release/examples/log_fixture
The strict byte comparison requires both benchmark copies to use the same Hub
startup epoch (substitute Hub::new(1_700_000_000_000) in main.rs in both
disposable builds only). For unmodified binaries --real-epoch compares every
byte except the value of delivery_scope.runtime_instance, which changes per boot.
Cold = first /log of a new Host process, with the OS page cache left alone.
Warm = subsequent requests. delivery_since bypasses the HTTP response cache.
"""
import argparse
from collections import defaultdict
import importlib.util
import json
import math
import os
from pathlib import Path
import random
import shutil
import socket
import sqlite3
import subprocess
import sys

import scratch

spec = importlib.util.spec_from_file_location("bench", Path(__file__).with_name("bench-chat-open.py"))
bench = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bench)


def isolated_host(binary, root):
    host = bench.Host(binary, root)
    if host.client.json("GET", "/peers") != []:
        host.close()
        raise RuntimeError("unexpected peer")
    return host


def fixture(root, binary, generator):
    root.mkdir()
    host = isolated_host(binary, root)
    try:
        body = bench.imported(random.Random(1), 1, 0)
        body["agent"]["cwd"] = str(root / "work")
        host.client.ask("POST", "/agents/import", body)
    finally:
        host.close()
    place = root / "data/agents/bench-0001"
    made = root / "journal"
    subprocess.run([generator, made], check=True)
    path = place / "log.db"
    for suffix in ["-wal", "-shm"]:
        Path(str(path) + suffix).unlink(missing_ok=True)
    (made / "log.db").replace(path)
    with sqlite3.connect(f"file:{path}?mode=ro", uri=True) as db:
        assert db.execute("SELECT count(*) FROM item").fetchone() == (200000,)
        goal, = db.execute("SELECT seq FROM item WHERE kind=906").fetchall()
        goal = goal[0]
        head, = db.execute("SELECT max(seq) FROM item WHERE kind BETWEEN 100 AND 199").fetchone()
        print("rows, stored bytes by kind", db.execute(
            "SELECT kind,count(*),sum(length(body)) FROM item GROUP BY kind").fetchall())
        print("db bytes", path.stat().st_size, "free pages", db.execute("PRAGMA freelist_count").fetchone()[0])
        print("btree bytes", db.execute("SELECT name,sum(pgsize) FROM dbstat GROUP BY name").fetchall())
        for sql in [
            "SELECT * FROM item INDEXED BY item_rows_seq WHERE seq<200000 AND kind BETWEEN 100 AND 105 ORDER BY seq DESC LIMIT 101",
            "SELECT * FROM item INDEXED BY item_conv_seq WHERE seq>199990 AND kind BETWEEN 100 AND 199 ORDER BY seq LIMIT 101",
            "SELECT seq FROM item WHERE key='r-500-final' ORDER BY seq DESC LIMIT 1",
            "SELECT * FROM item WHERE kind=1 AND seq<150000 ORDER BY seq DESC LIMIT 1",
        ]:
            print(db.execute("EXPLAIN QUERY PLAN " + sql).fetchall())
    db.close()
    # Let startup maintenance and search catch up before cloning this fleet.
    host = isolated_host(binary, root)
    try:
        host.settled()
    finally:
        host.close()
    with sqlite3.connect(f"file:{path}?mode=ro", uri=True) as db:
        assert db.execute("SELECT count(*) FROM item").fetchone() == (200000,)
    db.close()
    return head, goal


def queries(head, goal):
    hidden = "&coordination=hide&include_automated=0&include_tool_details=0"
    conversation = hidden + "&view=conversation"
    return {
        "default": "",
        "tail": hidden + "&delivery_since=0",
        "conversation": conversation + "&delivery_since=0",
        "delta": conversation + f"&after_revision={(goal - 1) << 20}&delivery_since=0",
        "at_head": hidden + f"&after_revision={head << 20}&delivery_since=0",
        "older": conversation + "&before=r-5000-final&delivery_since=0",
        "small": "&limit=1&delivery_since=0",
        "casual": "&limit=20&budget=1&view=casual&coordination=show&delivery_since=0",
        "since_after": "&since=42&after=42&limit=10",
        "cached": hidden,
    }


def stats(pid):
    proc = Path("/proc") / str(pid)
    return {key.rstrip(":"): int(number) for file in ("io", "status")
            for key, number, *_ in (line.split() for line in (proc / file).read_text().splitlines()
                                    if line.startswith(("syscr:", "rchar:", "VmRSS:", "VmHWM:")))}


def measure(binary, root, cases, cold, rounds, real_epoch, results, reference):
    host = isolated_host(binary, root)
    try:
        def poll(name, group):
            before = stats(host.proc.pid)
            took, _, raw = host.client.ask("GET", "/log?session=sample-001" + cases[name], ok=(200,))
            after = stats(host.proc.pid)
            page = json.loads(raw)
            assert not page["missing"]
            if name == "at_head":
                assert not page["turns"]
            else:
                assert page["turns"]
            if name == "tail":
                assert any("hidden_before" in row for row in page["turns"])
            if real_epoch:
                epoch = page["delivery_scope"]["runtime_instance"].encode()
                field = b'"runtime_instance":"' + epoch + b'"'
                assert raw.count(field) == 1
                raw = raw.replace(field, b'"runtime_instance":"epoch"')
            if reference.setdefault(name, raw) != raw:
                old = json.loads(reference[name])
                raise AssertionError((name, [k for k in page if page[k] != old.get(k)]))
            results[group + "/" + name].append(took)
            if group == "cold":
                for k in ["syscr", "rchar"]:
                    results["cold/" + k].append(after[k] - before[k])
                results["cold/rss_kib"].append(after["VmRSS"])
        poll(cold, "cold")
        for name in cases:
            poll(name, "prime")
        for _ in range(rounds):
            for name in cases:
                poll(name, "warm")
        results["warm/rss_kib"].append(stats(host.proc.pid)["VmRSS"])
        results["peak_kib"].append(stats(host.proc.pid)["VmHWM"])
        db = root / "data/agents/bench-0001/log.db"
        results["db_bytes"].append(db.stat().st_size)
    finally:
        host.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "generator"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--starts", type=int, default=20)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--cold", default="tail")
    parser.add_argument("--real-epoch", action="store_true")
    args = parser.parse_args()
    with scratch.directory("log-poll-") as scratch_dir:
        work = Path(scratch_dir)
        base, root = work / "base", work / "host"
        cases = queries(*fixture(base, args.before.resolve(), args.generator.resolve()))
        results = [defaultdict(list), defaultdict(list)]
        reference = {}
        for i in range(args.starts):
            for side in (i % 2, 1 - i % 2):
                binary = [args.before, args.after][side].resolve()
                shutil.copytree(base, root, symlinks=True, ignore=shutil.ignore_patterns("tmp", "run"))
                measure(binary, root, cases, args.cold, args.rounds, args.real_epoch, results[side], reference)
                shutil.rmtree(root)
                print(i, side, "cold", results[side]["cold/" + args.cold][-1], flush=True)
        print("equal bytes by query", {key: len(raw) for key, raw in reference.items()},
              "except epoch" if args.real_epoch else "exact")
        for name in results[0]:
            def summary(side):
                xs = sorted(results[side][name])
                return [round(xs[math.ceil(p * len(xs)) - 1], 3) for p in (.5, .95, .99)]
            print(name, len(results[0][name]), summary(0), "->", summary(1))


if __name__ == "__main__":
    if os.environ.get("BENCH_ISOLATED") != "1":
        os.environ["BENCH_ISOLATED"] = "1"
        os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--net", "--mount", "--pid", "--fork",
                              "--kill-child", "--mount-proc", "sh", "-ec",
                              'mount -t tmpfs tmpfs /run; ip link set lo up; exec "$@"', "bench",
                              sys.executable, "-u", os.path.abspath(__file__), *sys.argv[1:]])
    if socket.if_nameindex() != [(1, "lo")] or any(Path("/run").iterdir()):
        raise SystemExit("not in namespaces of its own")
    main()
