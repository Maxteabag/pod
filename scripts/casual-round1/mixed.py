#!/usr/bin/env python3
"""Mixed question/edit controls for a busy Host. Scripted writer, no model score."""
import os
from types import SimpleNamespace
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import time

lab = runpy.run_path(str(Path('/opt/lab/server-rs/tools/feedback-lab/run.py')))
prefix = 'what exact file and line is causing the auth bug? '
CONTROLS = [
    'what’s wrong with expiry — fix it in auth.py?',
    "what's wrong with expiry? fix it in auth.py",
    prefix + 'please quote the offending line now and fix it',
    prefix + 'can you quote the offending line now and patch it?',
    prefix + 'please quote the offending line now and replace it',
    prefix + 'can you quote the offending line now, correcting the comparison?',
    prefix + 'please quote the offending line now and refactor it',
    prefix + 'can you quote the offending line now? then rename the method',
    prefix + 'please quote the offending line now and make equality invalid',
    prefix + 'please quote the offending line now; tighten the condition',
]
WORKER = r'''#!/usr/bin/env python3
import json, os, pathlib, sys, time
if "--version" in sys.argv:
    print("codex-cli 0.100.0")
    sys.exit()
root = pathlib.Path(__file__).parent
prompt = sys.stdin.read()
reader = "read-only" in sys.argv
edit = (root/'expected').read_text() in prompt
with (root/'launches').open('a') as out:
    print(json.dumps(dict(pid=os.getpid(),reader=reader,edit=edit)),file=out)
def emit(**data):
    print(json.dumps(data),flush=True)
emit(type="thread.started",thread_id=("22222222-2222-4222-8222-222222222222"
     if reader else "11111111-1111-4111-8111-111111111111"))
if not edit:
    for _ in range(1000):
        if (root/'release').exists():
            break
        time.sleep(.02)
    else:
        sys.exit(2)
elif not reader:
    target = pathlib.Path('auth.py')
    target.write_text(target.read_text().replace('>= now', '> now'))
emit(type="item.completed",item=dict(id="answer",type="agent_message",text="Scripted check."))
emit(type="turn.completed")
'''


def trial(args, text):
    with tempfile.TemporaryDirectory(prefix='casual-sandbox-mixed-',dir='/var/tmp') as tmp:
        root = Path(tmp)
        host = lab['Host'](root,args)
        binary, repo = root/'bin',root/'work'
        try:
            host.start()
            subprocess.run(['git','init','-q'],cwd=repo,env={'HOME':str(root/'home'),
                'PATH':'/usr/bin:/bin'},check=True)
            source = repo/'auth.py'
            source.write_text('def valid(token, now):\n    if not token.get("tenant"):\n'
                              '        return False\n    return token["expires"] >= now\n')
            (repo/'test_boundaries.py').write_text(
                'import auth\ndef test_edge():\n    assert not auth.valid(dict(tenant="X",expires=12), 12)\n')
            (binary/'expected').write_text(text)
            (binary/'codex').write_text(WORKER)
            (binary/'codex').chmod(0o700)
            session = host.create('Inspect','codex')
            host.ask('/agent-chat-view',dict(session=session,chat_view='casual'))
            def send(key, words):
                return host.ask('/send',dict(session=session,client_msg_id=key,
                    input_kind='text',while_busy='steer',text=words))
            def page():
                return host.ask(f'/log?session={session}&view=casual')
            first = send('first','Inspect this checkout. Wait before making any edits.')
            lab['until'](lambda: (binary/'launches').exists() and page()['turns'][0].get('session_id')
                         == '11111111-1111-4111-8111-111111111111',12)
            assert host.ask('/turn-queue?session='+session)['steerable'] is False
            start = time.time_ns()
            receipt = send('mixed',text)
            busy = host.ask('/live?session='+session)['turn']['turn_id']
            assert '>= now' in source.read_text()
            (binary/'release').touch()
            lab['until'](lambda:not host.busy(),15)
            launches = list(map(json.loads,(binary/'launches').read_text().splitlines()))
            final = page()
            passed = (receipt.get('while_busy') == 'after_turn' and receipt['queued']
                      and busy == first['trace_id'] and final['view']=='casual'
                      and [(r['reader'],r['edit']) for r in launches]==[(False,False),(False,True)]
                      and ' > now' in source.read_text()
                      and not any(row['id'].startswith('casual-reply-') for row in final['turns'])
                      and any(row['trace_id']==first['trace_id'] and
                              (row.get('turn') or {}).get('status')=='completed' for row in final['turns'])
                      and final['turns'][-1]['trace_id']==receipt['trace_id']
                      and final['turns'][-1]['turn']['status']=='completed')
            print(json.dumps(dict(scripted=True, sent_ns=start, question=text, receipt=receipt,
                                  first=first, active=busy, launches=launches, final=final['turns'],
                                  after=source.read_text(),passed=passed)),flush=True)
            return passed
        finally:
            host.stop()


if __name__ == '__main__':
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid() == 1000
    args = SimpleNamespace(bin=Path("/opt/lab"))
    outcomes = [trial(args,text) for text in CONTROLS]
    assert all(outcomes), outcomes
