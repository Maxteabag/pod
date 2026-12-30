#!/usr/bin/env python3
"""Measure two release log_sweep examples on the same synthetic, closed journal."""
import argparse
from collections import defaultdict
from contextlib import closing
import itertools
import json
import math
import os
from pathlib import Path
import random
import shutil
import sqlite3
import subprocess
import time

import scratch


def seed(work, generator):
    made = work / "source"
    subprocess.run([generator, made], check=True)
    db = work / "seed.db"
    (made / "log.db").replace(db)
    rng = random.Random(42)
    # Exercise all three additional keyed snapshots without changing any
    # conversation or machinery row. No real log is opened by this benchmark.
    with closing(sqlite3.connect(db)) as conn, conn:
        slots = conn.execute("SELECT seq FROM item WHERE kind=910 ORDER BY seq").fetchall()
        for i, (seq,) in enumerate(slots):
            text = rng.randbytes(600).hex()
            records = [
                (905, "native-codex-goal", {"thread": text, "goal": None, "lane": "exec"}),
                (911, "front-desk-undecided", {"epoch": text, "messages": []}),
                (910, "afterthoughts", {"waiting": [{"key": text}]}),
            ]
            kind, key, body = records[i % 3]
            conn.execute("UPDATE item SET kind=?,key=?,codec=0,body=? WHERE seq=?",
                         (kind, key, json.dumps(body).encode(), seq))
        conn.commit()
        conn.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchall()
        if conn.execute("SELECT count(*), max(seq) FROM item").fetchone() != (200000, 200000):
            raise AssertionError("unexpected fixture")
    return db, len(slots) - 3


def check(source, target):
    """Compare every required record, in order, including the original sequence and blob."""
    with closing(sqlite3.connect(f"file:{source}?mode=ro", uri=True)) as old, \
            closing(sqlite3.connect(f"file:{target}?mode=ro", uri=True)) as new:
        last = dict(old.execute("SELECT kind,max(seq) FROM item WHERE kind IN (905,910,911) GROUP BY kind"))
        sql = "SELECT seq,turn,kind,ts,key,codec,body FROM item ORDER BY seq"

        def required(conn):
            for row in conn.execute(sql):
                if row[2] not in last or row[0] == last[row[2]]:
                    yield row

        for a, b in itertools.zip_longest(required(old), required(new)):
            if a != b:
                raise AssertionError("a required record or sequence changed")
        return new.execute("SELECT count(*) FROM item").fetchone()[0]


def once(binary, work, original, expected_removed, results):
    start = time.monotonic_ns()
    with subprocess.Popen([binary], cwd=work, stdout=subprocess.PIPE, text=True) as process:
        line = process.stdout.read()
        _, status, usage = os.wait4(process.pid, 0)
        process.returncode = os.waitstatus_to_exitcode(status)
        if process.returncode:
            raise subprocess.CalledProcessError(process.returncode, binary)
    elapsed = time.monotonic_ns() - start
    ns, removed = map(int, line.split())
    target = work / "sweep/log.db"
    if removed != expected_removed or check(original, target) != 200000 - expected_removed:
        raise AssertionError("unexpected sweep outcome")
    results["compact_ms"].append(ns / 1e6)
    results["copy_and_compact_ms"].append(elapsed / 1e6)
    results["cpu_ms"].append((usage.ru_utime + usage.ru_stime) * 1000)
    results["peak_kib"].append(usage.ru_maxrss)
    results["bytes"].append(target.stat().st_size)
    results["removed"].append(removed)
    shutil.rmtree(work / "sweep")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ["before", "after", "generator"]:
        parser.add_argument(arg, type=Path)
    parser.add_argument("--pairs", type=int, default=20)
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error("pairs must be positive")
    builds = [args.before.resolve(), args.after.resolve()]
    results = [defaultdict(list), defaultdict(list)]
    with scratch.directory("log-sweep-") as folder:
        work = Path(folder)
        db, obsolete = seed(work, args.generator.resolve())
        print("seed bytes", db.stat().st_size, "obsolete", obsolete, flush=True)
        for i in range(args.pairs):
            for side in (i % 2, 1 - i % 2):
                once(builds[side], work, db, obsolete if side else 0, results[side])
    for metric in results[0]:
        def quantiles(side):
            samples = sorted(results[side][metric])
            return [round(samples[math.ceil(q * len(samples)) - 1], 3) for q in (.5, .95, .99)]
        print(metric, quantiles(0), "->", quantiles(1))
    print("Exact required row checks passed per build", args.pairs, "/", args.pairs)


if __name__ == "__main__":
    main()
