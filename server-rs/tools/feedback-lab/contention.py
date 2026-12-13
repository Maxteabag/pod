#!/usr/bin/env python3
"""Is one agent's SQLite writer delaying another? Only the lab's new databases."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import sqlite3
import tempfile
import time

from run import Host, REPO, until


def exercise(host):
    names = [host.create('feedback-' + name, 'codex') for name in ('held', 'free')]
    held, free = names
    host.samples = dict.fromkeys(names)
    host.follow(0, names)
    agents = host.ask('/agents/snapshot')['agents']
    by_session = {row['session']: row.get('agent_id') or row.get('id') for row in agents}
    path = (host.root / 'data/agents' / by_session[held] / 'log.db').resolve(strict=True)
    if not path.is_relative_to(host.root.resolve()):
        raise RuntimeError('expected a disposable database')
    conn = sqlite3.connect(path.as_uri() + '?mode=rw', uri=True)

    def send(session):
        host.ask('/send', dict(session=session, text='Sample', client_msg_id=session))

    with ThreadPoolExecutor(max_workers=2) as pool:
        try:
            conn.execute('BEGIN IMMEDIATE')
            first = pool.submit(send, held)
            until(lambda: f'LAB {held} send ' in (host.root / 'host.log').read_text())
            second = pool.submit(send, free)
            time.sleep(.250)
        finally:
            release = time.time_ns()
            conn.rollback()
            conn.close()
        first.result()
        second.result()
    until(lambda: all('live_sse' in host.seen[s] for s in names))
    for line in (host.root / 'host.log').read_text().splitlines():
        if line.startswith('LAB '):
            _, session, key, t = line.split()
            host.seen[session].setdefault(key, int(t))
    for name in names:
        row = host.seen[name]
        send_at = row['send']
        published = max(row['busy'], row['live'])
        print(name, 'lock release ms', (release - send_at) / 1e6,
              'broadcast ms', (published - send_at) / 1e6, 'seen ms', (row['live_sse'] - send_at) / 1e6)
    if host.seen[held]['busy'] < release:
        raise RuntimeError('busy was published before durable acceptance')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--bin', type=Path, default=REPO / 'server-rs/target/debug')
    args = parser.parse_args()
    args.bin = args.bin.resolve()
    with tempfile.TemporaryDirectory(prefix='feedback-contention-') as tmp:
        host = Host(Path(tmp), args)
        try:
            host.start()
            exercise(host)
        finally:
            host.stop()
