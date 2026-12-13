#!/usr/bin/env python3
"""Time a real sidebar click with or without a local disk read before it."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import subprocess
import tempfile
import time

from run import REPO, environment, until


def measure(home, mode, ui):
    cache = home / 'cache'
    cache.mkdir()
    logfile = home / 'requests'
    port = home / 'port'
    host = subprocess.Popen(['/usr/bin/python3', '-B', REPO/'desktop-rs/tests/fake_host.py',
                             '--port-file', port, '--log', logfile],
                            env=environment(home / 'fake'), cwd=home, stderr=subprocess.DEVNULL)
    try:
        address = 'http://127.0.0.1:' + until(lambda: port.exists() and port.read_text().strip(), 10)
        key = hashlib.sha256((address + '\0mike').encode()).hexdigest()
        snapshot = cache / (key + '.json')
        rows = [dict(id=f'cache-sample-{i}', role='assistant', revision=i,
                     text='One cached paragraph with some text. ' * 18) for i in range(1, 801)]
        snapshot.write_text(json.dumps(dict(base_url=address, session='mike', schema=1,
                                      snapshot=dict(conversation_id='c-mike', latest_revision=800, turns=rows))))
        ready = home / 'release'
        env = environment(home / 'client')
        env.update(CLARP_BASE_URL=address, CLARP_TOKEN='probe-token', CLARP_SWITCH_MODE=mode,
                   CLARP_TRANSCRIPT_CACHE=str(cache), CLARP_SWITCH_READY=str(ready),
                   CLARP_LANGUAGE='en', CLARP_SETTINGS=str(home / 'settings'), CLARP_KEYRING='off',
                   CLARP_AUDIO_OUTPUT='null', CLARP_TEST_FOREGROUND='1', CLARP_HEADLESS_SIZE='1000x720@1')
        bus = REPO / 'desktop-rs/tests/private-bus.conf'
        args = ['dbus-run-session', f'--config-file={bus}', '--', ui, '--check', 'feedback-switch', '--out', home]
        log = home / 'ui.log'
        with log.open('w') as fd:
            app = subprocess.Popen(args, env=env, cwd=home, stdout=fd, stderr=subprocess.STDOUT)
        try:
            cutoff = 'INTENT ' if mode == 'press' else 'READY '
            def prepared():
                if app.poll() is not None:
                    raise RuntimeError(log.read_text()[-1100:])
                return '\n' + cutoff in '\n' + log.read_text()
            until(prepared, 35)
            start = int(next(line[7:] for line in log.read_text().splitlines() if line.startswith('INTENT ')))
            if mode == 'press':
                # Prove the down event got the file before the 150 ms hover
                # timer could have done it, even though we release later.
                time.sleep(max(0, (start + 90_000_000 - time.time_ns()) / 1e9))
            if mode != 'cold':
                snapshot.unlink()
            removed = (time.time_ns() - start) / 1e6
            if mode == 'press' and removed >= 150:
                raise RuntimeError('fixture missed the pre-hover cutoff', removed)
            ready.touch()
            result = app.wait(timeout=30)
        finally:
            if app.poll() is None:
                app.kill()
                app.wait()
        data = log.read_text()
        if result or 'E2E_PASS' not in data:
            raise RuntimeError(mode, data[-1400:])
        mark = json.loads(next(line[7:] for line in data.splitlines() if line.startswith('SWITCH ')))
        for line in logfile.read_text().splitlines():
            rec = json.loads(line)
            if rec.get('method') not in ('GET','POST') or not start <= rec.get('at', 0)*1e9 < mark['click']:
                continue
            visibility = rec['path'].startswith('/events/') or rec['path'] in (
                '/select', '/log', '/live', '/events', '/chat-read', '/viewport')
            if visibility and 'mike' in str(rec):
                raise RuntimeError('speculation reached the Host', mode, rec['path'])
        return dict(mode=mode, ms=mark['ns']/1e6, frame=mark['frame'],
                    removed_ms=removed if mode != 'cold' else None,
                    input_ms=mark['input']/1e6, wakes_ms=mark['wakes']/1e6, paint_ms=mark['paint']/1e6)
    finally:
        host.terminate()
        host.wait(timeout=10)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--ui', type=Path, default=REPO/'desktop-rs/target/release/clarp-slint')
    parser.add_argument('--rounds', type=int, default=20)
    parser.add_argument('--modes', nargs='+', choices=['cold', 'hover', 'press'], default=['cold', 'hover', 'press'])
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error('rounds must be positive')
    modes = args.modes
    samples = {m: [] for m in modes}
    for i in range(args.rounds):
        offset = i % len(modes)
        for mode in modes[offset:] + modes[:offset]:
            with tempfile.TemporaryDirectory(prefix='feedback-switch-') as root:
                result = measure(Path(root), mode, args.ui.resolve())
                print(json.dumps(result), flush=True)
                samples[mode].append(result['ms'])
    for mode, values in samples.items():
        print(mode, 'p50/p95', *(round(sorted(values)[math.ceil(p * len(values))-1], 3) for p in (.50, .95)))
