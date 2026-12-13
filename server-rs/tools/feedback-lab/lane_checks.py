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

    def verify(condition, context):
        if not condition:
            raise RuntimeError(context)

    original = send()
    verify(send() == original, 'same agent lost the first runtime')
    separate = send(other)
    verify(separate != original and idle() == 2, 'two agents did not get distinct runtimes')
    verify(send(fault='wait') == original, 'unexpected replacement before Stop')
    until(lambda: idle() == 1)
    resumed = send()
    verify(resumed != original, 'Stop did not retire the transport')
    verify(send(other) == separate, 'Stop also retired another agent')
    verify(send(fault='fail') == resumed, 'unexpected replacement before error')
    until(lambda: idle() == 1)
    recovered = send()
    verify(recovered != resumed, 'error left the old runtime')
    verify(send(fault='leave') == recovered, 'unexpected replacement before process exit')
    until(lambda: idle() == 1)
    replacement = send()
    verify(replacement != recovered, 'provider loss did not retire the runtime')
    verify(send(fault='freeze') == replacement, 'stand-in was replaced before the freeze')
    # Saturate a pipe to the provider. The owner must keep reading the
    # driver's socket, detect the end of the attempt and reap the provider.
    after = time.time_ns()
    host.ask('/send', dict(session=first, text='x' * (192 * 1024), client_msg_id=secrets.token_hex(16)))
    until(lambda: any(at >= after and stage == 'prompt' for at, stage in host.phases[first]))
    stopped = time.monotonic()
    host.ask('/stop', dict(session=first))
    until(lambda: first not in host.busy() and not Path(f'/proc/{replacement}').exists(), 20)
    print(f'blocked provider gone in {time.monotonic() - stopped:.3f}s', flush=True)
    previous = replacement
    replacement = send()
    verify(replacement != previous, 'a stopped writer was reused')
    # Change only the disposable profile. It must invalidate a kept runtime.
    profile = host.root / 'home/.gemini/antigravity-cli'
    profile.mkdir(parents=True, exist_ok=True)
    (profile / 'settings.json').write_text('{}')
    changed = send()
    verify(changed != replacement, 'provider settings change did not retire the runtime')
    (host.root / 'work/.gemini').mkdir(exist_ok=True)
    (host.root / 'work/.gemini/settings.json').write_text('{}')
    rebound = send()
    verify(rebound != changed, 'project settings change did not retire the runtime')
    verify(send() == rebound, 'a valid repeat failed to reuse the new runtime')
    # Inspection must not reset the inactivity timer.
    start = time.monotonic()
    while idle():
        if time.monotonic() - start > 85:
            raise RuntimeError('the one-minute idle bound expired')
        time.sleep(.2)
    elapsed = time.monotonic() - start
    print(f'idle retirement observed after {elapsed:.3f}s', flush=True)
    verify(elapsed >= 55, 'premature idle eviction')
    verify(send() != rebound, 'expired process was reused')
    host.ask('/lane-settings', dict(agy_acp_chat_lane=False))
    send(warm=False)
    verify(idle() == 0, 'a lane survived disable and cold launch')
    if host.failures:
        raise RuntimeError(host.failures)
    print('PASS reuse, isolation, cancellation, error, loss, blocked pipe, profile, project, idle and disable')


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
