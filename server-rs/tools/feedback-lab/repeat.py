#!/usr/bin/env python3
"""Repeated same-agent ACP requests through a private Host and its direct launcher."""
import argparse
import json
import math
import tempfile
import time
from pathlib import Path

from run import Host, REPO, until


def exercise(host, args):
    if args.warm and host.ask('/lane-settings').get('agy_acp_chat_lane') is not True:
        raise RuntimeError('test Host did not enable its private ACP switch')
    sessions = [host.create(f'feedback-repeat-{n}', 'agy-acp')
                for n in range(args.rounds if args.pairs else 1)]
    host.samples = {session: {} for session in sessions}
    host.start_load(args.heavy)
    before = len(host.bursts)

    def trial(session, i):
        label = session + '-' + str(i)
        start = time.time_ns()
        receipt = host.ask('/send', dict(session=session, text='Sample ' + label,
                                         client_msg_id='sample-' + label, synthesize_audio=False))
        if receipt.get('queued'):
            raise RuntimeError('turn not idle')
        def answered():
            rows = host.ask('/log?session=' + session + '&limit=10')['turns']
            return any(r.get('role') == 'assistant' and 'Labanswer' in r.get('text', '')
                       and r.get('trace_id') == receipt['trace_id'] for r in rows)
        until(answered)
        until(lambda: session not in host.busy())
        marks = {}
        for line in (host.root / 'bin/times').read_text().splitlines():
            name, key, ns, pid = line.split()
            if int(ns) >= start and name == session:
                marks[key] = int(ns)
                marks['pid'] = int(pid)
        for line in (host.root / 'host.log').read_text().splitlines():
            if line.startswith('LAB '):
                _, name, key, ns = line.split()
                if int(ns) >= start and name == session:
                    marks.setdefault(key, int(ns))
        if 'activity' not in marks or 'token' not in marks:
            raise RuntimeError('missing ACP event', marks)
        if 'send' not in marks:
            raise RuntimeError('requires the temporary timing probes')
        origin = marks['send']
        result = {k: round((v - origin)/1e6, 3) for k, v in marks.items() if k != 'pid'}
        result.update(session=session, index=i, pid=marks['pid'], clock='handler', agents=len(host.load))
        result['phases'] = [(label, round((at - origin)/1e6, 2)) for at, label in host.phases[session] if at >= start]
        print(json.dumps(result), flush=True)
        return result

    cold = []
    repeats = []
    for session in sessions:
        first = trial(session, 0)
        cold.append(first)
        followups = [trial(session, i+1) for i in range(1 if args.pairs else args.rounds)]
        repeats.extend(followups)
        if args.warm:
            for sample in followups:
                stages = [stage for stage, _ in sample['phases']]
                if sample['pid'] != first['pid'] or 'reusing' not in stages or 'boot' in sample:
                    raise RuntimeError('eligible request started another runtime')
                expected = ['starting', 'reusing', 'prompt', 'thinking']
                if stages[:4] != expected:
                    raise RuntimeError('unexpected phase handoff', stages)
            if not host.ask('/lane-settings')['live']['tools']['agy-acp']['idle']:
                raise RuntimeError('missing idle runtime')
        elif any('resume' not in r or 'boot' not in r for r in followups):
            raise RuntimeError('cold control did not resume')
    for name, samples in [('cold', cold), ('repeat', repeats)]:
        for key in ('activity', 'token'):
            values = sorted(r[key] for r in samples)
            print(name, key, 'n', len(values), 'p50/p95',
                  *(values[math.ceil(p * len(values))-1] for p in (.50, .95)))
    count = len({r['pid'] for r in cold + repeats})
    print('distinct provider processes', count)
    print('pressure events', host.load_count(before))
    if count != len(cold) + (0 if args.warm else len(repeats)) or host.failures:
        raise RuntimeError('unexpected process count or SSE failure', host.failures)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--bin', type=Path, default=REPO/'server-rs/target/debug')
    parser.add_argument('--rounds', type=int, default=20)
    parser.add_argument('--warm', action='store_true')
    parser.add_argument('--heavy', action='store_true', help='hold the same 52 background agents and SSE burst')
    parser.add_argument('--pairs', action='store_true', help='use a new agent for every cold/repeat pair')
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error('rounds must be positive')
    args.bin = args.bin.resolve()
    with tempfile.TemporaryDirectory(prefix='feedback-repeat-') as folder:
        host = Host(Path(folder), args)
        try:
            host.start()
            exercise(host, args)
        except Exception:
            print((host.root/'host.log').read_text()[-900:].replace(host.secret, '[redacted]'))
            raise
        finally:
            host.stop()
