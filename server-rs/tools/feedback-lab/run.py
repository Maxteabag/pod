#!/usr/bin/env python3
"""Send from Slint into an isolated Host with offline protocol stand-ins."""
import argparse
import collections
import concurrent.futures
import contextlib
import http.client
import json
import math
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import tempfile
import threading
import time

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
TOOLS = ('claude', 'codex', 'agy-acp', 'grok', 'muse', 'opencode')
METRICS = ('ack', 'host_busy', 'sse', 'activity', 'token', 'answer')


def pressure():
    """System-wide Linux stall counters, including unrelated VM workloads."""
    totals = {}
    for name in ('cpu', 'io', 'memory'):
        path = Path('/proc/pressure') / name
        if path.is_file():
            for line in path.read_text().splitlines():
                kind = line.split()[0]
                totals[f'{name}_{kind}'] = int(line.split('total=')[-1])
    return time.monotonic_ns(), totals


def until(check, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(.05)
    raise TimeoutError(check.__name__)


def environment(folder):
    env = dict(PATH='/usr/bin:/bin', HOME=str(folder), LANG='C.UTF-8')
    for key in ('DATA_HOME', 'CACHE_HOME', 'CONFIG_HOME', 'STATE_HOME', 'RUNTIME_DIR'):
        path = folder / key
        path.mkdir(parents=True, mode=0o700)
        env['XDG_' + key] = str(path)
    return env


class Host:
    def __init__(self, root, args):
        self.root = root
        self.args = args
        self.secret = secrets.token_hex(32)
        self.load = []
        self.samples = {}
        self.streams = []
        self.seen = collections.defaultdict(dict)
        self.bursts = []
        self.failures = []
        self.closing = False
        self.phases = collections.defaultdict(list)

    def ask(self, path, body=None):
        conn = http.client.HTTPConnection(self.address, timeout=30)
        try:
            conn.request('GET' if body is None else 'POST', path, None if body is None else json.dumps(body),
                         {'Authorization': 'Bearer ' + self.secret, 'Content-Type': 'application/json'})
            response = conn.getresponse()
            data = response.read()
            if response.status != 200:
                raise RuntimeError(path, response.status, data[:240])
            return json.loads(data)
        finally:
            conn.close()

    def start(self):
        folder = self.root
        for name in ('work', 'data', 'run', 'bin'):
            (folder / name).mkdir()
        env = environment(folder / 'home')
        env.update(CLARP_HOST_TOKEN=self.secret, CLARP_HEARTBEATS_DISABLED='1',
                   CLARP_OPENCODE_LIVE='0', CLAUDE_CONFIG_DIR=str(folder / 'claude-config'))
        for backend in TOOLS:
            tool = backend.split('-')[0]
            binary = folder / 'bin' / tool
            shutil.copyfile(HERE / 'backend.py', binary)
            binary.chmod(0o700)
            env[f'CLARP_{tool.upper()}_PROGRAM'] = str(binary)
        env['PATH'] = str(folder / 'bin') + ':' + env['PATH']
        args = [self.args.bin / 'clarp-host', '--data', folder / 'data', '--run', folder / 'run',
                '--listen', '127.0.0.1:0', '--cwd', folder / 'work', '--launcher', 'direct',
                '--accounts', 'none', '--name', 'feedback', '--shim', self.args.bin / 'clarp-shim',
                '--network-down-file', folder / 'offline-test-flag', '--no-lane-pressure']
        if getattr(self.args, 'warm', False):
            config = folder / 'private-config'
            config.mkdir(mode=0o700)
            (config / 'config.toml').write_text(
                'agy_acp_chat_lane = true\ncodex_lane_idle_minutes = 1\nlane_limits = "fixed"\n')
            args.extend(['--config', config])
        with (folder / 'host.log').open('w') as log:
            self.proc = subprocess.Popen(args, cwd=folder, env=env, stdin=subprocess.DEVNULL,
                                         stdout=log, stderr=subprocess.STDOUT)

        def listening():
            if self.proc.poll() is not None:
                raise RuntimeError('Host exited')
            for line in (folder / 'host.log').read_text().splitlines():
                if line.startswith('clarp-host listens on 127.0.0.1:'):
                    return line.split()[-1]
        self.address = until(listening, 180)
        if self.ask('/peers') != []:
            raise RuntimeError('test Host must have no peers')

    def create(self, name, backend):
        result = self.ask('/agents', dict(name=name, backend=backend, cwd=str(self.root / 'work')))
        return result['session']

    def follow(self, index, sessions):
        conn = http.client.HTTPConnection(self.address, timeout=60)
        conn.request('GET', '/events?live=' + ','.join(sessions),
                     headers={'Authorization': 'Bearer ' + self.secret, 'Accept': 'text/event-stream'})
        response = conn.getresponse()
        if response.status != 200:
            raise RuntimeError('SSE', response.status)

        def observe():
            try:
                for line in response:
                    at = time.time_ns()
                    if index or not line.startswith(b'data:'):
                        continue
                    event = json.loads(line[5:])
                    session = event.get('session', '')
                    if session in self.load and event.get('type') == 'live':
                        self.bursts.append(at)
                    if session not in self.samples:
                        continue
                    row = self.seen[session]
                    if event.get('type') == 'agent-state' and event.get('kind') == 'thinking':
                        # The stream can replay earlier state transitions.
                        # Only the dispatch event carries the new message ID.
                        if event.get('client_msg_id') and not event['client_msg_id'].removeprefix('u-').startswith('seed-'):
                            row.setdefault('state_sse', at)
                            row.setdefault('state_trace', event['trace_id'])
                            row.setdefault('client_id', event['client_msg_id'])
                    if event.get('type') == 'live':
                        for op in event.get('ops', []):
                            if op['op'] == 'status':
                                status = op.get('activity') or {}
                                stage = status.get('startup_phase') or status.get('state')
                                self.phases[session].append((at, stage))
                            if op['op'] == 'turn' and op.get('turn'):
                                if op['turn'].get('status') == 'running':
                                    row.setdefault('live_sse', at)
                                    row.setdefault('live_trace', op['turn']['turn_id'])
                                    row.setdefault('live_audience', op['turn'].get('audience'))
                                elif op['turn'].get('turn_id') == row.get('live_trace'):
                                    row.setdefault('end_sse', at)
                if not self.closing:
                    self.failures.append('SSE closed')
            except Exception as error:
                if not self.closing:
                    self.failures.append(str(error))
            finally:
                conn.close()
        reader = threading.Thread(target=observe, daemon=True)
        reader.start()
        self.streams.append(reader)

    def busy(self):
        return {a['session'] for a in self.ask('/agents/snapshot')['agents'] if a.get('busy')}

    def prepare(self, heavy):
        for i in range(self.args.rounds):
            for mode in self.args.modes:
                for tool in self.args.tools:
                    name = self.create(f'feedback-{mode}-{tool}-{i}', tool)
                    self.samples[name] = dict(backend=tool, mode=mode, round=i, load='heavy' if heavy else 'idle')
        # Exercise a previous completed turn and real chat_view tags. Cold
        # tools still start anew. Ignore all marks from this setup phase.
        seed = self.root / 'bin/seeding'
        seed.touch()
        def prime(session):
            self.ask('/send', dict(session=session, text='Prepare', client_msg_id='seed-' + secrets.token_hex(16)))
            def ready():
                rows = self.ask('/log?session=' + session + '&limit=10')['turns']
                return any(r.get('role') == 'assistant' and r.get('text') == 'Prepared' for r in rows)
            until(ready)
            if self.samples[session]['backend'] == 'agy-acp':
                # ACP slash commands go through /send. The stand-in acknowledges
                # this boundary only. The subsequent process must resume cold.
                until(lambda: session not in self.busy())
                self.ask('/send', dict(session=session, text='/compact', client_msg_id='seed-' + secrets.token_hex(16)))
                until(lambda: session not in self.busy())
        with concurrent.futures.ThreadPoolExecutor() as pool:
            list(pool.map(prime, self.samples))
        until(lambda: not self.busy())
        seed.unlink()
        self.start_ns = time.time_ns()
        if getattr(self.args, 'incident', False):
            (self.root / 'bin/incident').touch()
        self.start_load(heavy)

    def start_load(self, heavy):
        if heavy:
            self.load = [self.create(f'pressure-{i}', 'codex') for i in range(52)]
        for i in range(4 if heavy else 1):
            self.follow(i, list(self.samples) + self.load)
        if heavy:
            def send(session):
                self.ask('/send', dict(session=session, text='Pressure', client_msg_id=secrets.token_hex(16)))
            with concurrent.futures.ThreadPoolExecutor(max_workers=len(self.load)) as pool:
                list(pool.map(send, self.load))
            until(lambda: len(self.bursts) >= 104 and set(self.load) <= self.busy())
        print('ready', len(self.samples), 'samples,', len(self.load), 'busy peers', flush=True)

    def load_count(self, before):
        burst_count = len(self.bursts) - before
        if self.load and (not set(self.load) <= self.busy() or burst_count < 52):
            raise RuntimeError('load did not last through measurement')
        return burst_count

    def measure(self, output):
        env = environment(self.root / 'client')
        env.update(CLARP_BASE_URL='http://' + self.address, CLARP_TOKEN=self.secret,
                   CLARP_FEEDBACK_SESSIONS=','.join(self.samples), CLARP_LANGUAGE='en',
                   CLARP_FEEDBACK_SHOW_WHEN_READY='1' if self.args.show_when_ready else '0',
                   CLARP_SETTINGS=str(self.root / 'settings'), CLARP_KEYRING='off',
                   CLARP_AUDIO_OUTPUT='null', CLARP_TEST_FOREGROUND='1', CLARP_HEADLESS_SIZE='1000x720@1')
        if self.args.capture:
            captures = self.args.capture.resolve() / ('heavy' if self.load else 'idle')
            captures.mkdir(parents=True)
            env['CLARP_FEEDBACK_CAPTURE'] = str(captures)
        before = len(self.bursts)
        start, initial = pressure()
        with (self.root / 'ui.log').open('w') as log:
            bus = REPO / 'desktop-rs/tests/private-bus.conf'
            result = subprocess.run(['dbus-run-session', f'--config-file={bus}', '--',
                                     self.args.ui, '--check', 'feedback', '--out', self.root], env=env,
                                    cwd=self.root, stdout=log, stderr=subprocess.STDOUT,
                                    timeout=90 + len(self.samples) * 80)
        log = (self.root / 'ui.log').read_text()
        end, final = pressure()
        stalls = {key: round((value - initial[key]) * 100_000 / (end - start), 2)
                  for key, value in final.items() if key in initial}
        print('VM pressure during UI run, percent', stalls, flush=True)
        if result.returncode or 'E2E_PASS' not in log or self.failures:
            raise RuntimeError('desktop or observer failed', result.returncode, self.failures)
        burst_count = self.load_count(before)
        for line in log.splitlines():
            if line.startswith('FEEDBACK '):
                ui = json.loads(line[9:])
                self.seen[ui['session']].update(ui)
        for line in (self.root / 'host.log').read_text().splitlines():
            if line.startswith('LAB '):
                _, session, key, value = line.split()
                if int(value) >= self.start_ns:
                    self.seen[session].setdefault(key, int(value))
        for line in (self.root / 'bin/times').read_text().splitlines():
            session, key, value, pid = line.split()
            if session in self.samples:
                if key in self.seen[session]:
                    raise RuntimeError('repeated process or turn', session, key)
                self.seen[session][key] = int(value)
                self.seen[session]['pid'] = int(pid)
        for session, sample in self.samples.items():
            t = self.seen[session]
            if t['show_when_ready'] != self.args.show_when_ready:
                raise RuntimeError('unexpected answer display setting', session)
            if t['ack_ns'] != next((r['elapsed_ns'] for r in t['indicators']), None):
                raise RuntimeError('wrong first indicator frame', session)
            if self.args.incident and any(stage == 'prompt' for _, stage in self.phases[session]):
                # The long wait lasts many frames. It must be visible on the
                # user's turn, including in a chat with hidden coordination.
                if not any(r['title'].startswith('Waiting for response') for r in t['indicators']):
                    raise RuntimeError('missing visible prompt step', session, t.get('live_audience'))
            if sample['backend'] == 'agy-acp' and not (t['boot'] < t['resume'] < t['activity']):
                raise RuntimeError('ACP resume not observed', session)
            if t['state_trace'] != t['live_trace'] or min(t['state_sse'], t['live_sse']) < t['send']:
                raise RuntimeError('wrong turn observed', session)
            def since_send(*keys):
                return (max(t[k] for k in keys) - t['send']) / 1e6
            sample.update(phases=self.phases[session], timestamps=t, pressure_events=burst_count, agents=len(self.load),
                          vm_pressure=stalls,
                          ack=None if t['ack_ns'] is None else t['ack_ns'] / 1e6,
                          host_busy=since_send('busy', 'live'), sse=since_send('state_sse', 'live_sse'),
                          activity=since_send('activity'), token=since_send('token'), answer=since_send('answer_ns'))
            if min(sample[k] for k in METRICS if sample[k] is not None) < 0 or sample['answer'] < sample['token']:
                raise RuntimeError('inconsistent clocks', session)
            print(json.dumps(sample), file=output, flush=True)

    def stop(self):
        if (self.root / 'bin').exists():
            (self.root / 'bin/release').touch()
        if getattr(self, 'proc', None) and self.proc.poll() is None:
            if hasattr(self, 'address'):
                with contextlib.suppress(Exception):
                    until(lambda: not self.busy(), 20)
            if getattr(self.args, 'warm', False):
                with contextlib.suppress(Exception):
                    self.ask('/lane-settings', {'agy_acp_chat_lane': False})
                for path in (self.root / 'run').glob('*-agy.sock'):
                    import socket
                    with socket.socket(socket.AF_UNIX) as lane:
                        lane.settimeout(10)
                        try:
                            lane.connect(str(path))
                            lane.sendall(b'{"op":"retire"}\n')
                            lane.recv(2048)
                        except OSError:
                            pass
            self.closing = True
            self.proc.terminate()
            try:
                self.proc.wait(15)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
            for reader in self.streams:
                reader.join(2)


def summarize(path):
    groups = collections.defaultdict(list)
    for line in path.read_text().splitlines():
        row = json.loads(line)
        groups[row['load'], row['mode'], row['backend']].append(row)
    for group, rows in sorted(groups.items()):
        parts = []
        for k in METRICS:
            values = sorted(row[k] for row in rows if row[k] is not None)
            parts.append(k + '=' + ('/'.join(f'{values[math.ceil(len(values)*p)-1]:.2f}' for p in (.5, .95))
                                     if values else 'missing') + f'({len(values)}/{len(rows)})')
        print(*group, *parts)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('output', type=Path)
    parser.add_argument('--bin', type=Path, default=REPO / 'server-rs/target/debug')
    parser.add_argument('--ui', type=Path, default=REPO / 'desktop-rs/target/release/clarp-slint')
    parser.add_argument('--rounds', type=int, default=20)
    parser.add_argument('--tools', choices=TOOLS, nargs='+', default=TOOLS)
    parser.add_argument('--modes', nargs='+', choices=['group', 'box'], default=['group', 'box'])
    parser.add_argument('--load', choices=['idle', 'heavy', 'both'], default='both')
    parser.add_argument('--summary', action='store_true')
    parser.add_argument('--show-when-ready', action='store_true',
                        help='enable the optional wait-for-answer preference on both views')
    parser.add_argument('--capture', type=Path, help='new directory of first working frames for a separate visual pass')
    parser.add_argument('--incident', action='store_true', help='simulate the long gap before the first ACP tool')
    args = parser.parse_args()
    if args.incident:
        args.rounds, args.tools = 1, ['agy-acp']
    if args.rounds < 1:
        parser.error('rounds must be positive')
    if not args.summary:
        args.bin, args.ui = args.bin.resolve(), args.ui.resolve()
        with args.output.open('x') as output:
            for load in (['idle', 'heavy'] if args.load == 'both' else [args.load]):
                with tempfile.TemporaryDirectory(prefix='feedback-lab-') as folder:
                    host = Host(Path(folder), args)
                    try:
                        host.start()
                        host.prepare(load == 'heavy')
                        host.measure(output)
                    except Exception:
                        for file in ('host.log', 'ui.log', 'bin/times'):
                            path = host.root / file
                            if path.exists():
                                print(file, path.read_text()[-2200:].replace(host.secret, '[redacted]'))
                        raise
                    finally:
                        host.stop()
    summarize(args.output)
