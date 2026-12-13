#!/usr/bin/env python3
"""Exercise lifecycle faults with local ACP peers and a disposable Host only."""
import argparse
from pathlib import Path
import secrets
import tempfile
import time

from run import Host, REPO, until


def exercise(host):
    folder = host.root / 'bin'
    (folder / 'exercise').touch()
    first, other = [host.create('feedback-' + label, 'agy-acp') for label in ('one', 'two')]
    host.samples = {first: {}, other: {}}
    host.follow(0, list(host.samples))
    if not host.ask('/lane-settings').get('agy_acp_chat_lane'):
        raise RuntimeError('expected a private lane switch')

    def send(session=first, fault=None, *, warm=True):
        if fault:
            (folder / fault).touch()
        start = time.time_ns()
        receipt = host.ask('/send', dict(session=session, text='Test', client_msg_id=secrets.token_hex(16)))

        def marks():
            values = {}
            if (folder / 'times').exists():
                for line in (folder / 'times').read_text().splitlines():
                    name, key, at, pid = line.split()
                    if name == session and int(at) >= start:
                        if key in values:
                            raise RuntimeError('duplicate activity', key)
                        values[key] = int(pid)
            return values

        if fault == 'wait':
            until(lambda: 'waiting' in marks())
            host.ask('/stop', dict(session=session))
            until(lambda: 'cancelled' in marks())
        until(lambda: session not in host.busy())
        seen = marks()
        if fault:
            (folder / fault).unlink()
        if ('claimed' in seen) != warm:
            raise RuntimeError('unexpected transport', seen)
        rows = host.ask('/log?session=' + session + '&limit=10')['turns']
        answers = [r for r in rows if r.get('role') == 'assistant'
                   and 'Labanswer' in r.get('text', '') and r.get('trace_id') == receipt['trace_id']]
        if len(answers) != (0 if fault in ('wait', 'fail') else 1):
            raise RuntimeError('wrong answer count', fault, len(answers), seen)
        until(lambda: not list((host.root / 'run').glob('*-agy.turn')))
        print(session, fault or 'answer', seen, flush=True)
        return seen.get('claimed') or seen['boot']

    def idle():
        return host.ask('/lane-settings')['live']['tools']['agy-acp']['idle']

    original = send()
    assert send() == original
    separate = send(other)
    assert separate != original and idle() == 2
    assert send(fault='wait') == original
    until(lambda: idle() == 1)
    resumed = send()
    assert resumed != original
    assert send(other) == separate
    assert send(fault='fail') == resumed
    until(lambda: idle() == 1)
    recovered = send()
    assert recovered != resumed
    assert send(fault='leave') == recovered
    until(lambda: idle() == 1)
    replacement = send()
    assert replacement != recovered
    # Change only the disposable profile. It must invalidate a kept runtime.
    profile = host.root / 'home/.gemini/antigravity-cli'
    profile.mkdir(parents=True, exist_ok=True)
    (profile / 'settings.json').write_text('{}')
    changed = send()
    assert changed != replacement
    (host.root / 'work/.gemini').mkdir(exist_ok=True)
    (host.root / 'work/.gemini/settings.json').write_text('{}')
    rebound = send()
    assert rebound != changed
    assert send() == rebound
    # Inspection must not reset the inactivity timer.
    start = time.monotonic()
    while idle():
        if time.monotonic() - start > 85:
            raise RuntimeError('the one-minute idle bound expired')
        time.sleep(.2)
    elapsed = time.monotonic() - start
    print(f'idle retirement observed after {elapsed:.3f}s', flush=True)
    assert elapsed >= 55
    assert send() != rebound
    host.ask('/lane-settings', dict(agy_acp_chat_lane=False))
    send(warm=False)
    assert idle() == 0
    if host.failures:
        raise RuntimeError(host.failures)
    print('PASS reuse, isolation, cancellation, error, loss, profile, project, idle and disable')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--bin', type=Path, default=REPO / 'server-rs/target/debug')
    args = parser.parse_args()
    args.bin = args.bin.resolve()
    args.warm = True
    with tempfile.TemporaryDirectory(prefix='feedback-life-') as folder:
        host = Host(Path(folder), args)
        try:
            host.start()
            exercise(host)
        except Exception:
            print((host.root/'host.log').read_text()[-1200:].replace(host.secret, '[redacted]'))
            raise
        finally:
            host.stop()
