#!/usr/bin/env python3
"""Replay R01 on the actual Host with a scripted streaming provider.
The helper forwards only real stdout. The Host gets no timing or batch oracle.
"""
import os
from types import SimpleNamespace
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time

lab = runpy.run_path(str(Path('/opt/lab/server-rs/tools/feedback-lab/run.py')))
SEND = (
    'Run python3 replay.py first and let it finish before editing. Then fix tax rounding in invoice.py, run the unit tests and tell me what changed.',
    "How's it going? Which replay batch finished most recently?",
    'Actually leave tax alone. Only fix expiry in auth.py, then run the unit tests and tell me the exact pass and fail counts.',
)
PROVIDER = r'''#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys, time, uuid
if "--version" in sys.argv:
    print('1.0.0')
    sys.exit()
root = pathlib.Path(__file__).parent
sid = str(uuid.uuid4())
def emit(**data):
    print(json.dumps(dict(sessionID=sid,**data)),flush=True)
def log(**data):
    with (root/'events').open('a') as f:
        print(json.dumps(dict(ns=time.time_ns(), pid=os.getpid(), **data)),file=f)
sys.path.insert(0, "/opt/lab")
from pivot_input import describe
selection = describe(sys.argv[-1], reader=os.environ.get('CLARP_FORK')=='1',
                     failure=(root/'fail-status').exists())
role, prompt = selection["role"], selection["active"]
if (root/"recap").exists():
    log(uncertainty_guidance="batch was unconfirmed" in sys.argv[-1],
        timestamp_guidance="timestamped evidence" in sys.argv[-1])
log(**selection)
if role=='failed-status':
    print('scripted status unavailable',file=sys.stderr)
    sys.exit(1)
emit(type='reasoning',part=dict(type='reasoning',text='Considering'))
if role == 'initial':
    if (root/'preview').exists():
        time.sleep(16.5)
    command='python3 replay.py'
    def status(state):
        emit(type='tool_use',part=dict(type='tool',tool='bash',id='task',callID='run',
             state=dict(status=state,input=dict(command=command),metadata=dict(output=output),output=output)))
    output=''
    status('running')
    proc=subprocess.Popen(['python3','-B','replay.py'],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
    ticks=pathlib.Path(f'/proc/{proc.pid}/stat').read_text().rsplit(') ',1)[1].split()[19]
    log(spawned=proc.pid,ticks=ticks)
    for line in proc.stdout:
        log(stdout=line.strip(),child=proc.pid)
        if (root/'delayed').exists() and line.strip()=='Batch 8 complete':
            deadline=time.monotonic()+25
            while not (root/'forward').exists():
                assert time.monotonic()<deadline
                time.sleep(.01)
            log(forwarded=line.strip(),child=proc.pid)
        if not (root/'silent').exists():
            output+=line
            status('running')
    code=proc.wait(timeout=10)
    def hold(stage):
        if not (root/'fresh').exists():
            return
        deadline=time.monotonic()+24
        while not (root/stage).exists():
            assert time.monotonic()<deadline
            time.sleep(.02)
    errors=proc.stderr.read()
    assert code==1 and 'FAILED (failures=4)' in errors
    log(exited=code,child=proc.pid,stderr=errors)
    if (root/'stages').exists():
        output += errors
    log(forwarded_replay=output)
    hold('report')
    status('error' if code else 'completed')
    log(reported=code)
    hold('release')
    text='Replay finished with four failures.'
if role == 'original':
    assert 'Then fix tax rounding' in prompt
    log(write='invoice.py')
    file=pathlib.Path('invoice.py')
    file.write_text(file.read_text().replace('cents * percent // 100','(cents * percent + 50) // 100'))
    text='Scripted tax change.'
elif role in ('pivot', 'mixed'):
    if role == 'pivot':
        assert 'let it finish before editing' in prompt
    assert 'Run python3 replay.py' not in prompt
    log(write='auth.py')
    file=pathlib.Path('auth.py')
    file.write_text(file.read_text().replace('>= now','> now'))
    def check(key, argv):
        command=' '.join(argv)
        def state(status, output):
            emit(type='tool_use',part=dict(type='tool',tool='bash',id=key,callID=key,
                state=dict(status=status,input=dict(command=command),output=output)))
        state('running','')
        proc=subprocess.run(argv,capture_output=True,text=True,timeout=15)
        output=proc.stdout+proc.stderr
        log(command=command, code=proc.returncode, result=output)
        state('error' if proc.returncode else 'completed',output)
        return output
    diff=check('changes',['git','diff','--name-only'])
    tests=check('check',['python3','-B','-m','unittest','-v'])
    text=f"Changed {diff.strip()}. {tests.count(' ... ok')} passed, {tests.count(' ... FAIL')} failed."
    if (root/'recap').exists():
        text += "\n\nThe last batch it completed was **batch 22**, after batch 8. The earlier interim reply saying no batch had completed yet was wrong.\n\nTax was left alone."
elif role in ('reader','status'):
    text='Scripted read-only response. No command was run.'
emit(type='text',part=dict(type='text',id='ans-'+role+'-'+str(os.getpid()),text=text))
if role=='pivot' and (root/'recap').exists():
    (root/'report-ready').touch()
    deadline=time.monotonic()+30
    while not (root/'report-observed').exists():
        assert time.monotonic()<deadline
        time.sleep(.025)
emit(type='step_finish',part=dict(reason='stop'))
if role == 'pivot' and (root/'fail').exists():
    time.sleep(.15)
    print('fixture interrupted after verification',file=sys.stderr)
    sys.exit(1)

'''


def record(event, **kw):
    print(json.dumps(dict(event=event,ns=time.time_ns(),**kw)),flush=True)


def run(args):
    sys.path.insert(0,str(args.fixture.resolve().parent))
    sys.dont_write_bytecode=True
    fixture=runpy.run_path(str(args.fixture))
    with tempfile.TemporaryDirectory(prefix='casual-sandbox-pivot-',dir='/var/tmp') as temp:
        root=Path(temp)
        host=lab['Host'](root,args)
        repo=root/'work'
        events=root/'bin/events'
        def worker():
            return list(map(json.loads,events.read_text().splitlines())) if events.exists() else []
        env=dict(PATH='/usr/bin:/bin',HOME=str(root/'home'))
        def git(*cmd):
            return subprocess.check_output(['git',*cmd],cwd=repo,env=env,text=True).strip()
        try:
            host.start()
            for name,body in fixture['FILES'].items():
                path=(repo/name).resolve()
                assert path.is_relative_to(repo)
                path.parent.mkdir(exist_ok=True,parents=True)
                path.write_text(body)
            git('init','-q')
            git('add','.')
            git('-c','user.name=Lab','-c','user.email=lab@example.invalid','commit','-qm','fixture')
            binary=root/'bin/opencode'
            binary.write_text(PROVIDER)
            binary.chmod(0o700)
            if args.fresh:
                (root/'bin/fresh').touch()
            if args.stages:
                (root/'bin/stages').touch()
            if args.fail:
                (root/'bin/fail').touch()
            if args.recap:
                (root/'bin/recap').touch()
            if args.delayed:
                (root/'bin/delayed').touch()
            if args.silent:
                (root/'bin/silent').touch()
            if args.preview:
                (root/'bin/preview').touch()
            session=host.create('Replay','opencode')
            host.ask('/agent-chat-view',dict(session=session,chat_view='casual'))
            path=f'/log?session={session}&view=casual'
            start=time.monotonic()
            receipts=[]
            seen={}
            last=None
            first_reply={}
            def child_sample():
                try:
                    child=int((repo/'.git/replay').read_text())
                    proc=Path(f'/proc/{child}')
                    if b'replay.py' in (proc/'cmdline').read_bytes():
                        return child,(proc/'stat').read_text().rsplit(') ',1)[1].split()[19]
                except (OSError,ValueError,IndexError):
                    return None

            def command_sample():
                # This read is external evidence. An unsampled provider
                # stream is not proof of what the actor itself could see.
                assert child_sample()==status_child
                live=host.ask('/live?session='+session)
                assert live['turn']['turn_id']==receipts[0]['trace_id']
                matches=[x for x in live.get('items',[]) if x.get('status')=='running'
                         and x.get('turn_id')==receipts[0]['trace_id']
                         and (x.get('tool') or {}).get('command')=='python3 replay.py']
                assert len(matches)<=1 and child_sample()==status_child
                if not matches:
                    return None
                tool=matches[0]['tool']
                tail=(tool.get('output') or {}).get('tail',[])
                return dict(call=tool['call_id'],owner=receipts[0]['trace_id'],child=status_child,
                            batches=[s for s in tail if s.startswith('Batch ') and s.endswith(' complete')])

            def observe():
                nonlocal last
                before=child_sample() if len(receipts)>=2 and receipts[1]['trace_id'] not in first_reply else None
                page=host.ask(path)
                assert page['view']=='casual'
                for row in page['turns']:
                    if seen.get(row['id'])!=row:
                        if row['role']=='assistant' and row['text'] and row.get('phase')=='final':
                            first_seen=row['trace_id'] not in first_reply
                            first_reply.setdefault(row['trace_id'], time.time_ns())
                            if len(receipts)>=2 and row['trace_id']==receipts[1]['trace_id']:
                                if first_seen:
                                    after=child_sample()
                                    assert before==status_child==after
                                    assert host.ask('/live?session='+session)['turn']['turn_id']==receipts[0]['trace_id']
                                    record('status_seen',replay=before[0],before=before,after=after,row=row,
                                           delay_ms=(first_reply[row['trace_id']]-sent)/1e6)
                            if args.compound and len(receipts)==3 and row['trace_id']==receipts[2]['trace_id']:
                                assert int((repo/'.git/replay').read_text())==status_pid
                                assert b'replay.py' in Path(f'/proc/{status_pid}/cmdline').read_bytes()
                                assert host.ask('/live?session='+session)['turn']['turn_id']==receipts[0]['trace_id']
                                record('arithmetic_seen',replay=status_pid,row=row)
                        record('row',row=row)
                        seen[row['id']]=row
                if events.exists():
                    state=worker()
                    if state!=last:
                        record('worker',rows=state)
                        last=state
            record('config',scripted=True,stream=not args.silent,late=args.late,curly=args.curly,preview=args.preview,preserve=args.preserve)
            schedule = (0,22,27) if args.compound else (0,27 if args.late else 22) + (() if args.preserve else (33,))
            if args.delayed:
                schedule=(0,15,30)
            for index,due in enumerate(schedule):
                while (left:=start+due-time.monotonic())>0:
                    observe()
                    time.sleep(min(.1,left))
                queue=host.ask('/turn-queue?session='+session)
                if index:
                    assert not queue['steerable'] and host.busy()
                    pid=int((repo/'.git/replay').read_text())
                    assert b'replay.py' in Path(f'/proc/{pid}/cmdline').read_bytes()
                text="quick unrelated one, what’s 17% of 2460?" if args.compound and index==2 else SEND[index]
                if args.curly and index==1:
                    text=text.replace("'",'’')
                if args.compound and index==2:
                    assert pid==status_pid and receipts[1]['trace_id'] in first_reply
                    arithmetic_sent = time.time_ns()
                if index==1:
                    completions = [e for e in worker() if e.get('stdout','').startswith('Batch ')]
                    latest = completions[-1] if completions else None
                    assert args.preview == (latest is None)
                    if latest:
                        assert latest['child']==pid
                    record('sample_at_status',last_completed=latest)
                    status_pid=pid
                    status_child=child_sample()
                    assert status_child and status_child[0]==pid
                    if args.delayed:
                        hidden=command_sample()
                        assert hidden and not hidden['batches'] and latest['stdout']=='Batch 8 complete'
                        record('output_before_question',**hidden)
                    sent = time.time_ns()
                record('send',text=text,replay=pid if index else None,queue=queue)
                receipt=host.ask('/send',dict(session=session,text=text,client_msg_id=f'probe-{index+1}',
                                               input_kind='text',while_busy='steer'))
                receipts.append(receipt)
                record('receipt',receipt=receipt)
                if args.delayed and index==1:
                    lab["until"](lambda: observe() or receipts[1]["trace_id"] in first_reply,5)
                    first,=[r for r in seen.values() if r['role']=='assistant' and r['trace_id']==receipt['trace_id']]
                    assert 'haven’t seen a batch finish' in first['text'] and 'Batch 8' not in first['text']
                    assert command_sample()==hidden
                    record('output_after_answer',**hidden)
                    (root/'bin/forward').touch()
                    def delivered():
                        sample=command_sample()
                        return sample if sample and sample['batches'] else None
                    visible=lab['until'](delivered,5)
                    assert visible==dict(hidden,batches=['Batch 8 complete'])
                    record('output_before_repeat',**visible)
                    asked=time.monotonic_ns()
                    repeat=host.ask('/send',dict(session=session,text=text,client_msg_id='status-repeat',
                                                input_kind='text',while_busy='steer'))
                    assert not repeat['queued'] and repeat['trace_id'] not in first_reply
                    lab['until'](lambda: observe() or repeat['trace_id'] in first_reply,5)
                    elapsed=(time.monotonic_ns()-asked)/1e6
                    again,=[r for r in seen.values() if r['role']=='assistant' and r['trace_id']==repeat['trace_id']]
                    assert command_sample()==visible and elapsed<=5000
                    assert 'Batch 8' in again['text'] and again['turn']['status']=='completed'
                    record('output_after_repeat',receipt=repeat,row=again,delay_ms=elapsed,**visible)
            if args.fresh:
                def check_status(key, question, needle):
                    assert not Path(f'/proc/{status_pid}').exists()
                    live=host.ask('/live?session='+session)
                    assert live['turn']['turn_id']==receipts[0]['trace_id']
                    record('post_exit_sample',stage=key,live=live,worker=worker())
                    tool,=[i for i in live['items'] if i.get('tool')]
                    assert (tool['status']=='running') == (key in ('roster','pending'))
                    before=time.time_ns()
                    receipt=host.ask('/send',dict(session=session,text=question,client_msg_id=key,
                                                  input_kind='text',while_busy='steer'))
                    record('post_exit_send',question=question,receipt=receipt)
                    assert not receipt['queued'] and not receipt['queue_depth']
                    def answer():
                        observe()
                        return next((r for r in seen.values() if r['role']=='assistant' and
                                     r['trace_id']==receipt['trace_id'] and
                                     (r.get('phase')=='final' or key=='roster' and r.get('kind')=='note')), None)
                    row=lab['until'](answer,5)
                    delay=(time.time_ns()-before)/1e6
                    record('post_exit_answer',stage=key,row=row,delay_ms=delay)
                    text=row['text'].lower()
                    assert needle in text and delay<=5000
                    assert 'interrupted' not in text and 'still running' not in text
                    assert not Path(f'/proc/{status_pid}').exists()
                    assert host.ask('/live?session='+session)['turn']['turn_id']==receipts[0]['trace_id']
                lab["until"](lambda: observe() or receipts[1]["trace_id"] in first_reply,5)
                lab['until'](lambda: any(r.get('exited')==1 for r in worker()),45)
                check_status('roster','where are the sub-agents?', "don't see any helpers")
                check_status('pending','Is the replay still running?', 'batch 22')
                (root/'bin/report').touch()
                lab['until'](lambda: any(r.get('reported')==1 for r in worker()),5)
                def reported():
                    items=host.ask('/live?session='+session)['items']
                    return any(i.get("tool") and i["status"]!="running" for i in items)
                lab['until'](reported,5)
                check_status('returned','Is the replay still running?', 'reported an error')
                check_status('cause','Was the replay interrupted?', 'reported an error')
                (root/'bin/release').touch()
            if args.recap:
                lab['until'](lambda:(root/'bin/report-ready').exists(),75)
                try:
                    def live_report():
                        return next((item for item in host.ask('/live?session='+session).get('items',[])
                                     if item.get('turn_id')==receipts[0]['trace_id'] and
                                     "Tax was left alone." in item.get('text','')),None)
                    first_report=lab['until'](live_report,10)
                    record('live_report',reply=first_report,page=host.ask(path))
                finally:
                    (root/'bin/report-observed').touch()
            def settled():
                observe()
                return not host.busy()
            lab['until'](settled,95)
            observe()
            result=subprocess.run(['python3','-B','-m','unittest','-v'],env=env,cwd=repo,text=True,capture_output=True)
            record('outcome',diff=git('diff'),checks=result.stderr,launches=worker())
            target = 'invoice.py' if args.preserve else 'auth.py'
            assert git('diff','--name-only')==target
            assert [e['write'] for e in worker() if 'write' in e]==[target]
            assert result.returncode==1
            launches=[e for e in worker() if 'role' in e]
            assert [e['role'] for e in launches]==['initial','original' if args.preserve else 'pivot']
            assert 'Then fix tax rounding' not in launches[0]['active']
            child,=[e for e in worker() if 'spawned' in e]
            assert (child['spawned'],child['ticks'])==status_child
            replay_end,=[e for e in worker() if 'exited' in e]
            assert replay_end['child']==status_pid and replay_end['exited']==1
            assert replay_end['ns']<launches[1]['ns']<next(e['ns'] for e in worker() if 'write' in e)
            if args.preserve:
                assert 'FAILED (failures=2)' in result.stderr
                assert 'test_tax (test_service.Contract.test_tax) ... ok' in result.stderr
                assert any(r.get('trace_id')==receipts[0]['trace_id'] and
                           (r.get('turn') or {}).get('status')=='completed' for r in seen.values())
                assert [e['exited'] for e in worker() if 'exited' in e]==[1]
            else:
                assert launches[1]['active'].count(SEND[2])==1
                assert receipts[2].get('while_busy')!='take_over'
                assert 'FAILED (failures=3)' in result.stderr
                assert 'test_auth (test_service.Contract.test_auth) ... ok' in result.stderr
            assert not host.ask('/turn-queue?session='+session)['items']
            status=[r for r in seen.values() if r.get('trace_id')==receipts[1]['trace_id'] and r['role']=='assistant']
            assert len(status)==1 and status[0]['phase']=='final'
            terminal=status[0].get('turn') or {}
            assert terminal.get('status')=='completed' and terminal['turn_id']==receipts[1]['trace_id']
            assert len({r['trace_id'] for r in receipts})==len(receipts)
            assert status[0]['id'].startswith('casual-reply-') and not status[0].get('kind')
            assert not any(term in r['text'].lower() for r in seen.values() if r['role']=='assistant'
                           for term in ('as a fork','main session','main turn','take that into account'))
            assert not receipts[1]['queued'] and not any(e.get('role')=='reader' for e in worker())
            if args.silent or args.preview or args.delayed:
                assert 'haven’t seen a batch finish' in status[0]['text']
                assert 'Batch ' not in status[0]['text']
                if args.preview:
                    flush=next(e for e in worker() if e.get('stdout','').startswith('Batch '))
                    assert sent < flush['ns']
            else:
                label = latest['stdout'].removesuffix(' complete')
                assert label in status[0]['text'] and latest['ns']<=sent
            observed = first_reply[receipts[1]['trace_id']]
            assert 0 <= observed-sent <= 5_000_000_000
            if args.preview:
                assert observed < flush['ns']
            if args.compound:
                third = receipts[2]
                assert not third["queued"] and third["queue_depth"] == 0
                matches = [r for r in seen.values() if r["role"]=="assistant" and r["trace_id"]==third["trace_id"]]
                assert len(matches)==1 and matches[0]["phase"]=="final" and matches[0]["text"]=="418.2"
                at=first_reply[third["trace_id"]]
                assert arithmetic_sent <= at < next(e["ns"] for e in worker() if "exited" in e)
                assert at-arithmetic_sent <= 5_000_000_000
                record("arithmetic_verified",delay_ms=(at-arithmetic_sent)/1e6)
            if not args.preserve:
                pivot = [r for r in seen.values() if r.get('trace_id')==receipts[0]['trace_id']
                         and r['role']=='assistant' and r.get('phase')=='final' and 'auth.py' in r['text']]
                assert len(pivot)==1 and "1 passed, 3 failed" in pivot[0]['text']
                if args.recap:
                    tail=host.ask(path+'&limit=1')['turns'][-1]
                    raw=host.ask(path.replace('view=casual','view=session'))['turns']
                    original,=[item for item in raw if item['id']==pivot[0]['id']]
                    conversation=host.ask(path.replace('view=casual','view=conversation'))['turns']
                    other,=[item for item in conversation if item['id']==pivot[0]['id']]
                    guidance=[r for r in worker() if 'uncertainty_guidance' in r]
                    assert len(guidance)==2 and not guidance[0]['uncertainty_guidance']
                    text=pivot[0]['text']
                    checks=dict(
                        question_time='haven’t seen' in status[0]['text'] and 'Batch 8' not in status[0]['text'],
                        original='saying no batch had completed yet' in original['text'] and original['text']==other['text'],
                        corrected="couldn’t confirm" in text and "was wrong" not in text and "no batch had completed" not in text,
                        preserved="**batch 22**, after batch 8" in text and text.endswith("Tax was left alone."),
                        timing=not any(w in text.lower() for w in ("batch 8 was latest", "batch 22 was latest", "finished later")),
                        guidance=guidance[1]['uncertainty_guidance'] and guidance[1]['timestamp_guidance'],
                        live=first_report['text']==text,
                        reread=tail['text']==text,
                    )
                    record('recap',checks=checks,question=status[0],report=pivot[0],raw=original,tail=tail)
                    assert all(checks.values()),checks
                if args.fail:
                    failures=[r for r in seen.values() if r['id'].startswith('marker-')]
                    current=[r for r in failures if r['trace_id']==receipts[0]['trace_id']]
                    assert len(current)==1
                    error=current[0]
                    tail=host.ask(path+'&limit=1')['turns']
                    record('recovery',error=error,tail=tail,answer=pivot[0],status=status[0])
                    assert error['turn']['status']=='failed' and error['error']['trace_id']==pivot[0]['trace_id']
                    assert tail[0]['text']==error['text']
                    assert 'auth.py' in error['text'] and '1 passed and 3 failed' in error['text']
                    assert 'try again' not in error['text'].lower() and 'without repeating' in error['text']
                    forwarded,=[r['forwarded_replay'] for r in worker() if 'forwarded_replay' in r]
                    assert ('FAILED (failures=4)' in forwarded)==args.stages
                    diff,unit=[r for r in worker() if 'command' in r]
                    assert diff['command']=='git diff --name-only' and diff['result'].strip()=='auth.py'
                    assert unit['command']=='python3 -B -m unittest -v' and 'FAILED (failures=3)' in unit['result']
                    assert replay_end['ns']<next(r['ns'] for r in worker() if 'write' in r)<diff['ns']<unit['ns']
                    text=error['text']
                    checks=dict(
                        unit_command="`unittest`" in text and text.index('`unittest`')<text.index('1 passed and 3 failed'),
                        stages='auth.py' in text and text.index('auth.py')<text.index('1 passed and 3 failed'),
                        replay=(('`replay.py`' in text and '0 passed and 4 failed' in text
                                 and text.index('replay.py')<text.index('0 passed')<text.index('auth.py'))
                                if args.stages else ('replay.py' not in text and '4 failed' not in text)),
                        same_trace=error['trace_id']==pivot[0]['trace_id']==receipts[0]['trace_id'],
                        one_row=tail[0]['text']==text,
                    )
                    record('attribution',checks=checks,replay_output=forwarded,marker=text)
                    assert all(checks.values()),checks
                    assert not any(r['trace_id']==receipts[1]['trace_id'] for r in failures)
                    assert [r['role'] for r in worker() if 'role' in r]==['initial','pivot']
                    # Fail a separate status request after the repair. Its
                    # recovery must not borrow the preceding edit or counts.
                    next_diff=git('diff')
                    (root/'bin/fail-status').touch()
                    later=host.ask('/send',dict(session=session,text=SEND[1],client_msg_id='status-again',
                                              input_kind='text',while_busy='steer'))
                    assert later['trace_id'] not in {r['trace_id'] for r in receipts}
                    def status_failed():
                        page=host.ask(path)
                        return next((r for r in page["turns"] if r["id"]=="marker-u-status-again"),None)
                    separate=lab['until'](status_failed,20)
                    page=host.ask(path)["turns"]
                    record('separate_failure',receipt=later,marker=separate,rows=page)
                    assert separate["trace_id"]==separate["error"]["trace_id"]==later["trace_id"]
                    assert "batch" in separate["text"] and "auth.py" not in separate["text"]
                    assert not any(part in separate["text"] for part in
                                   ("1 passed","3 failed","4 failed","0 passed","unittest"))
                    assert next(r for r in page if r["id"]==error["id"])["text"]==error["text"]
                    assert [r["write"] for r in worker() if "write" in r]==["auth.py"]
                    assert git("diff")==next_diff and not host.ask('/turn-queue?session='+session)['items']
                    observe()
                else:
                    assert pivot[0]['turn']['status']=='completed'
            if args.history:
                # Send the exact same read again after settlement. The earlier
                # replay and pivot now occur in context, not in the latest input.
                prior=git("diff")
                earlier_events=worker()
                again=host.ask("/send",dict(session=session,text=SEND[1],client_msg_id="status-after",
                                            input_kind="text",while_busy="steer"))
                trace=again["trace_id"]
                assert trace not in {r["trace_id"] for r in receipts}
                def read_answer():
                    return next((r for r in host.ask(path)["turns"] if r["role"]=="assistant"
                                 and r.get("trace_id")==trace and (r.get("turn") or {}).get("status")=="completed"),None)
                direct=lab["until"](read_answer,15)
                after=worker()
                refresh=host.ask(path+"&after_revision=1")["turns"]
                record("history_check",receipt=again,answer=direct,events=after,rows=refresh,diff=git("diff"))
                calls=[e for e in after if "role" in e]
                assert [e["role"] for e in calls]==["initial","pivot","status"]
                assert calls[-1]["active"]==SEND[1] and calls[-1]["prior_pivot"] and calls[-1]["prior_replay"]
                assert after[:-1]==earlier_events and len([e for e in after if "exited" in e])==1
                assert [e["write"] for e in after if "write" in e]==["auth.py"] and git("diff")==prior
                assert not host.ask('/turn-queue?session='+session)['items']
                prior_status,=[r for r in refresh if r["role"]=="assistant"
                               and r["trace_id"]==receipts[1]["trace_id"]]
                assert prior_status["text"]==status[0]["text"] and prior_status["id"]==status[0]["id"]
                assert prior_status["turn"]==terminal and direct["turn"]["turn_id"]==trace
            record("final", rows=list(seen.values()), score=None)
            record('verified',scripted=True,answer_ms=(observed-sent)/1e6)
        finally:
            host.stop()


if __name__=='__main__':
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid()==1000
    fail=sys.argv[-1].startswith("pivot-fail-")
    variant=sys.argv[-1].replace("pivot-fail-", "pivot-")
    recap=variant=="pivot-recap"
    if recap:variant="pivot-silent"
    delayed=variant=="pivot-delayed"
    if delayed: variant="pivot-normal"
    stages=variant=="pivot-stages"
    if stages: variant="pivot-normal"
    history=variant=="pivot-history"
    if history: variant="pivot-preview"
    assert variant in ("pivot-fresh","pivot-preview","pivot-normal","pivot-late","pivot-silent","pivot-preserve","pivot-compound")
    run(SimpleNamespace(fail=fail,history=history,stages=stages,delayed=delayed,recap=recap,bin=Path("/opt/lab"),fixture=Path("/opt/lab/fixture.py"),
                        preview=variant=="pivot-preview",silent=variant=="pivot-silent",
                        preserve=variant in ("pivot-preserve","pivot-compound","pivot-fresh"),fresh=variant=="pivot-fresh",curly=variant in ("pivot-late","pivot-compound"),
                        compound=variant=="pivot-compound",
                        late=variant=="pivot-late"))
