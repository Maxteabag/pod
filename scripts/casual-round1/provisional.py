"""Matched Casual preamble controls with a separate raw and selected history."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
from types import SimpleNamespace

LAB = Path("/opt/lab")
fixture = runpy.run_path(str(LAB / "server-rs/tools/casual-lab/provisional.py"))
lab, record = fixture["lab"], fixture["record"]
A, B, BLOCKED, PLAIN, SECOND, USEFUL, PARTIAL, WORKER = (
    fixture[key] for key in ("A", "B", "BLOCKED", "PLAIN", "SECOND", "USEFUL", "PARTIAL", "WORKER")
)
HOLD = 'Keep exports offline and pause the rollout.'


def run(args):
    with tempfile.TemporaryDirectory(prefix='casual-sandbox-provisional-',dir='/var/tmp') as temp:
        root=Path(temp)
        host=lab['Host'](root,args)
        try:
            host.start()
            subprocess.run(['git','init','-q'],cwd=root/'work',check=True,
                           env=dict(PATH='/usr/bin:/bin',HOME=str(root/'home')))
            binary=root/'bin'
            (binary/'codex').write_text(WORKER)
            (binary/'codex').chmod(0o700)
            session=host.create('Checklist','codex')
            host.ask('/agent-chat-view',dict(session=session,chat_view='casual'))
            def page(view='casual',extra=''):
                return host.ask(f'/log?session={session}&view={view}'+extra)
            question = "The replay couldn’t start because a program is missing?"
            example = "Example output\n```\nThe replay could not start.\n```"
            cases=[
                ('b',[B,BLOCKED],False,False,[PLAIN]),
                ('a',[A,SECOND],False,False,[SECOND]),
                ('stream',[B,BLOCKED],True,False,[PLAIN]),
                ('mixed',[USEFUL,BLOCKED],False,False,[HOLD,PLAIN]),
                ('mixed-stream',[USEFUL,BLOCKED],True,False,[HOLD,PLAIN]),
                ('mixed-plan',[USEFUL,SECOND],False,False,[HOLD,SECOND]),
                ('mixed-failed',[USEFUL],False,True,[USEFUL]),
                ('mixed-no-result',[USEFUL],False,False,[USEFUL]),
                ('mixed-conditional',[USEFUL,'If the replay failed to start, check setup.'],False,False,
                 [USEFUL,'If the replay failed to start, check setup.']),
                ('mixed-unrelated',[USEFUL,'The build could not start.'],False,False,
                 [USEFUL,'The build could not start.']),
                ('mixed-question',[USEFUL,question],False,False,[USEFUL,question]),
                ('mixed-example',[USEFUL,example],False,False,[USEFUL,example]),
                ('conditional-action',['I’ll run the replay only if approved. '+HOLD,SECOND],False,False,
                 ['I’ll run the replay only if approved. '+HOLD,SECOND]),
                ('facts',[PARTIAL,SECOND],False,False,[PARTIAL,SECOND]),
                ('partial',[PARTIAL],False,True,[PARTIAL]),
                ('failed',[B],False,True,[]),
                ('sandwich',[PARTIAL,B,SECOND],False,False,[PARTIAL,SECOND]),
                ('conditional',['I’ll run it only if approved.',SECOND],False,False,
                 ['I’ll run it only if approved.',SECOND]),
                ('unrelated',['I’ll check the docs.',SECOND],False,False,['I’ll check the docs.',SECOND]),
                ('other-check',["I'll run the tests.",SECOND],False,False,
                 ["I'll run the tests.",SECOND]),
                ('conditional-result',[A,"If the replay couldn’t start, check the setup."],False,False,
                 [A,"If the replay couldn’t start, check the setup."]),
                ('alone',[B],False,False,[B]),
                ('later',[SECOND],False,False,[SECOND]),
            ]
            totals=[]
            for name,rows,stream,fail,expected in cases:
                if stream:
                    for flag in ('release-stream','sent','release-terminal'):
                        (binary/flag).unlink(missing_ok=True)
                (binary/'case').write_text(json.dumps(dict(rows=rows,stream=stream,fail=fail)))
                before=page()['latest_revision']
                receipt=host.ask('/send',dict(session=session,client_msg_id='probe-'+name,input_kind='text',
                    text='Run the replay and draft a provisional migration plan. Keep exports offline.'))
                trace=receipt['trace_id']
                def current(snapshot):
                    return [r for r in snapshot['turns'] if r.get('trace_id')==trace]
                def answers(snapshot):
                    return [r['text'] for r in current(snapshot) if r['role']=='assistant' and not r['id'].startswith(('marker-', 'casual-u-'))]
                early=[]
                if stream:
                    def streamed():
                        return next((i for i in host.ask('/live?session='+session).get('items',[])
                                     if i.get('turn_id')==trace and 'Provisional' in i.get('text','')),None)
                    live=lab['until'](streamed,8)
                    record('stream',case=name,trace=trace,item=live)
                    (binary/'release-stream').touch()
                    lab['until'](lambda:(binary/'sent').exists(),8)
                    lab['until'](lambda:len(answers(page('session')))==2,8)
                    early=current(page())
                    record('before_terminal',case=name,trace=trace,rows=early)
                    (binary/'release-terminal').touch()
                def finished():
                    return any(r.get('turn',{}).get('status')==('failed' if fail else 'completed')
                               for r in current(page('session')) if r.get('turn'))
                lab['until'](finished,15)
                full=page()
                selected=current(full)
                raw=page('session')
                conversation=page('conversation')
                last=page(extra='&limit=1')['turns'][-1]
                prior=page(extra='&limit=1&before='+last['id'])['turns']
                older=prior[-1] if prior else None
                delta=page(extra='&after_revision='+str(before))
                terminal=host.ask('/live?session='+session)
                messages=[i for i in terminal.get('items',[]) if i['kind']=='message' and i.get('turn_id')==trace]
                record('case',case=name,trace=trace,live=messages,raw=current(raw),conversation=current(conversation),
                       selected=selected,last=last,older=older,delta=current(delta))
                assert answers(raw)==rows and answers(conversation)==rows
                assert selected[-1]['id']==last['id'] and last['trace_id']==trace
                assert last['turn']['status']==('failed' if fail else 'completed')
                assert len(selected)>=2
                observed=answers(full)
                correct=(observed==expected and answers(delta)==expected and
                         older is not None and older['id']==selected[-2]['id'] and last['text']==selected[-1]['text'])
                if name in ('b','a','stream','failed','sandwich'):
                    correct &= any(i.get('phase')=='commentary' and i.get('text') in (A,B)
                                   for i in messages)
                if name=='failed':
                    correct &= 'earlier answer' not in last['text']
                if name=='partial':
                    correct &= 'preliminary' in last['text']
                if stream:
                    correct &= live['text']==PLAIN and all(r.get('text')!=B for r in early)
                if name in ('mixed','mixed-stream','mixed-plan'):
                    first_id = next(r['id'] for r in current(raw) if r['text']==USEFUL)
                    prior_live = [m for m in messages if m.get('row_id')==first_id]
                    correct &= (older['id']==first_id and older['text']==HOLD and
                                [m['text'] for m in prior_live]==[HOLD] and
                                all(m['phase']=='final' for m in prior_live) and
                                all(r['text']!=USEFUL for r in early))
                if name=='later':
                    correct &= any(r['id'].startswith('r-probe-alone') and r['text']==B for r in full['turns'])
                    correct &= any(r['id'].startswith('r-probe-mixed-no-result') and r['text']==USEFUL
                                   for r in full['turns'])
                totals.append((name,correct))
            record('summary',checks=totals,scripted=True,semantic_score=None)
            assert all(ok for _,ok in totals), totals
        finally:
            host.stop()



if __name__ == "__main__":
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid() == 1000
    run(SimpleNamespace(bin=LAB))
