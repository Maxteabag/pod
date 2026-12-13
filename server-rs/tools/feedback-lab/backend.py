#!/usr/bin/python3
"""Cold, offline tool processes. The delays are test inputs, not model rankings."""
import json
import os
from pathlib import Path
import sys
import time
import uuid

tool = Path(sys.argv[0]).name
root = Path(__file__).parent
session = os.environ.get('CLAUDE_PWA_SESSION', '')
sid = str(uuid.uuid4())
seed = (root / 'seeding').exists()
answer = 'Prepared' if seed else 'Labanswer ready'
if sys.argv[1:] in (['--version'], ['models'], ['--help']):
    if sys.argv[1:] == ['models'] and tool == 'agy':
        print('gemini-4-neon-low\tGemini 4 Neon (Low)')
    sys.exit()
if not session.startswith(('feedback-', 'pressure-')):
    sys.exit('not a lab turn')


def emit(**event):
    print(json.dumps(event), flush=True)


def mark(kind):
    if seed:
        return
    with (root / 'times').open('a') as log:
        print(session, kind, time.time_ns(), os.getpid(), file=log)


def activity():
    if not seed:
        time.sleep(0.25)
    mark('activity')


def token():
    if not seed:
        time.sleep(0.35)
    mark('token')


def acp():
    incident = (root / 'incident').exists()
    for line in sys.stdin:
        request = json.loads(line)
        method = request.get('method')
        if 'id' not in request:
            continue
        result = {}
        if method == 'initialize':
            result = dict(protocolVersion=1, agentCapabilities={'loadSession': True},
                          authMethods=[], agentInfo={'name': 'agy', 'version': '1.5.15'})
        elif method == 'session/new':
            result = dict(sessionId=sid, configOptions=[])
        elif method in ('session/resume', 'session/load'):
            mark('resume')
            result = dict(configOptions=[])
        elif method == 'session/prompt':
            if (root / 'exercise').exists():
                # Use private fixture flags so ordinary benchmark timings and
                # prompt contents stay independent of the fault scenarios.
                lane = os.environ.get('CLARP_PROVIDER_TURN_FILE')
                if lane:
                    assert not os.environ.get('CLARP_PROVIDER_TURN')
                    assert Path(lane).is_file() and Path(lane).stat().st_size
                    mark('claimed')
                if (root / 'fail').exists():
                    emit(jsonrpc='2.0', id=request['id'],
                         error={'code': -32603, 'message': 'Scripted prompt error'})
                    continue
                if (root / 'wait').exists():
                    mark('waiting')
                    for other in sys.stdin:
                        if json.loads(other).get('method') == 'session/cancel':
                            mark('cancelled')
                            emit(jsonrpc='2.0', id=request['id'], result={'stopReason': 'cancelled'})
                            break
                    continue
            def chunk(kind, text):
                update = dict(sessionUpdate=kind, content=dict(type='text', text=text))
                emit(jsonrpc='2.0', method='session/update',
                     params=dict(sessionId=request['params']['sessionId'], update=update))
            if incident:
                # Reproduce the observed silence after binding. No actual read.
                time.sleep(36.556)
                mark('activity')
                for update in [dict(sessionUpdate='tool_call', toolCallId='test-read', kind='read',
                                    title='view_file', status='in_progress', rawInput={'AbsolutePath': '/sample'}),
                               dict(sessionUpdate='tool_call_update', toolCallId='test-read', status='completed')]:
                    emit(jsonrpc='2.0', method='session/update',
                         params=dict(sessionId=request['params']['sessionId'], update=update))
            else:
                activity()
                chunk('agent_thought_chunk', 'Considering')
            token()
            chunk('agent_message_chunk', answer.split()[0])
            if not seed:
                time.sleep(0.12)
                chunk('agent_message_chunk', ' ready')
            result = dict(stopReason='end_turn')
        emit(jsonrpc='2.0', id=request['id'], result=result)
        if method == 'session/prompt' and (root / 'freeze').exists():
            # Finish cleanly, then stop reading stdin entirely. The next
            # large request must not keep the runtime alive through Stop.
            mark('frozen')
            time.sleep(60)
            return
        if method == 'session/prompt' and (root / 'leave').exists():
            mark('leaving')
            return


def pressure():
    # Same wall-clock boundary across agents to burst rather than spread SSE.
    deadline = time.monotonic() + 1800
    n = 0
    mark('holding')
    while not (root / 'release').exists() and time.monotonic() < deadline:
        time.sleep(1 - time.time() % 1)
        n += 1
        item = dict(type='command_execution', id=f'job-{n}', command='lab', status='in_progress')
        emit(type='item.started', item=item)
        item.update(status='completed', exit_code=0, aggregated_output='ok')
        emit(type='item.completed', item=item)


mark('boot')
if not seed:
    delay = dict(claude=.12, codex=.15, agy=.45, grok=.18, muse=.21, opencode=.24)[tool]
    time.sleep(2.322 if tool == 'agy' and (root / 'incident').exists() else delay)
if tool == 'agy':
    acp()
elif tool == 'codex':
    if sys.argv[1] != 'exec':
        sys.exit('expected cold exec')
    sys.stdin.read()
    emit(type='thread.started', thread_id=sid)
    if session.startswith('pressure-'):
        pressure()
    activity()
    emit(type='item.completed', item=dict(type='reasoning', id='think', text='Considering'))
    token()
    emit(type='item.completed', item=dict(type='agent_message', id='answer', text=answer))
    emit(type='turn.completed')
elif tool == 'claude':
    emit(type='system', subtype='init', session_id=sid)
    activity()
    emit(type='assistant', session_id=sid, message=dict(id='msg1', role='assistant',
         content=[dict(type='thinking', thinking='Considering')]))
    token()
    emit(type='assistant', session_id=sid, message=dict(id='msg2', role='assistant',
         content=[dict(type='text', text=answer)]))
    emit(type='result', subtype='success', is_error=False, session_id=sid, result=answer, num_turns=1)
elif tool == 'grok':
    activity()
    emit(type='thought')
    token()
    emit(type='text', data=answer)
    emit(type='end')
elif tool == 'muse':
    activity()
    emit(payload_type='run.lifecycle.started', payload={})
    token()
    emit(payload_type='run.output.delta', payload=dict(text=answer))
    emit(payload_type='run.terminal.completed', payload=dict(text=answer))
elif tool == 'opencode':
    activity()
    emit(type='reasoning', sessionID=sid, part=dict(type='reasoning', text='Considering'))
    token()
    emit(type='text', sessionID=sid, part=dict(type='text', id='ans', text=answer))
    emit(type='step_finish', sessionID=sid, part=dict(reason='stop'))
