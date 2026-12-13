#!/usr/bin/env python3
"""Check the six cold-start protocols and the queue before timing any UI."""
import argparse
import concurrent.futures
import tempfile
from pathlib import Path

from run import Host, REPO, TOOLS, until


def exercise(host, session):
    def send(number):
        return host.ask('/send', dict(session=session, text=f'Sample {number}', queue_if_busy=number > 1,
                                      client_msg_id=f'{session}-{number}', synthesize_audio=False))
    first = send(1)
    if first.get('queued'):
        raise RuntimeError(session, 'unexpected wait')
    queued = session == 'feedback-codex'
    if queued and not send(2).get('queued'):
        raise RuntimeError(session, 'message was not queued')

    def answered():
        rows = host.ask('/log?session=' + session + '&limit=10')['turns']
        return sum(row.get('role') == 'assistant' and 'Labanswer' in row.get('text', '') for row in rows) == 1 + queued

    until(answered, 25)
    until(lambda: {'state_sse', 'live_sse'} <= host.seen[session].keys(), 2)
    print(session, 'answer and both SSE signals received', flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--bin', type=Path, default=REPO / 'server-rs/target/debug')
    parser.add_argument('--tools', choices=TOOLS, nargs='+', default=TOOLS)
    args = parser.parse_args()
    args.bin = args.bin.resolve()
    with tempfile.TemporaryDirectory(prefix='feedback-smoke-') as tmp:
        host = Host(Path(tmp), args)
        try:
            host.start()
            for tool in args.tools:
                host.samples[host.create('feedback-' + tool, tool)] = {}
            host.follow(0, list(host.samples))
            with concurrent.futures.ThreadPoolExecutor() as pool:
                list(pool.map(lambda session: exercise(host, session), host.samples))
            if host.failures:
                raise RuntimeError(host.failures)
        except Exception:
            for path in [host.root / 'host.log', host.root / 'bin/times']:
                if path.exists():
                    print(path.read_text()[-3200:].replace(host.secret, '[redacted]'))
            for session in host.samples:
                rows = host.ask('/log?session=' + session + '&limit=10')['turns']
                print(session, [(r.get('role'), str(r.get('text', ''))[:100]) for r in rows], host.seen[session])
            raise
        finally:
            host.stop()
