"""Replay S12 using the pinned independent fixture and inspect the selected Casual log."""
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace
from http.server import BaseHTTPRequestHandler, HTTPServer
from threading import Thread


def run(mode):
    assert Path("/.dockerenv").exists() and os.getuid()==1000
    lab=Path("/opt/lab")
    driver=runpy.run_path(str(lab/"server-rs/tools/casual-lab/compatibility.py"))
    transport=driver["lab"]
    if mode.endswith("late"):
        provider=driver["WORKER"]
        assert provider.count("    log(write='repair')")==1
        driver["run"].__globals__["WORKER"]=provider.replace("    log(write='repair')", """    log(write='repair')
    (root/'writing').touch()
    for _ in range(600):
        if (root/'continue').exists():break
        time.sleep(.02)
    assert (root/'continue').exists()""")
    class Observe(transport["Host"]):
        def busy(self):
            state=super().busy()
            folder=self.root/'bin'
            if mode.endswith("late") and (folder/'writing').exists() and not (folder/'continue').exists():
                assert 'receipt' in state and not (self.root/'work/.git/replay').exists()
                try:
                    text='Please show me the test results when done.'
                    result=self.ask('/send',dict(session='receipt',client_msg_id='late',text=text,input_kind='text'))
                    driver['log']('late',receipt=result,text=text)
                finally:
                    (folder/'continue').touch()
            return state
        def stop(self):
            try:
                if sys.exc_info()[0] is None:
                    driver['log']('refresh',rows=self.ask('/log?view=casual&session=receipt&after_revision=1')['turns'],
                                  queue=self.ask('/turn-queue?session=receipt')['items'])
            finally:
                super().stop()
    transport["Host"]=Observe
    driver["log"]("variant",mode=mode)
    calls=[]
    server=None
    if mode.endswith("ack"):
        class ReceiptOnly(BaseHTTPRequestHandler):
            def do_POST(self):
                self.rfile.read(int(self.headers["Content-Length"]))
                calls.append(1)
                response=json.dumps({"action":"work","reply":"I’ll take that into account."})
                body=json.dumps({"choices":[{"message":{"content":response}}]}).encode()
                self.send_response(200)
                self.send_header("Content-Type","application/json")
                self.send_header("Content-Length",str(len(body)))
                self.end_headers()
                self.wfile.write(body)
        server=HTTPServer(("127.0.0.1",0),ReceiptOnly)
        assert server.server_port!=7690
        Thread(target=server.serve_forever,daemon=True).start()
        env=transport["environment"]
        def environment(home):
            return dict(env(home),CLARP_CASUAL_MODEL="offline-ack-only",CLARP_CASUAL_PORT=str(server.server_port))
        transport["Host"].start.__globals__["environment"]=environment
    try:
        driver["run"](SimpleNamespace(bin=lab,fixture=lab/"fixture.py",baseline=True,
            backend="claude" if mode.endswith("claude") else "codex",
            plain=mode.endswith("plain"), unbound=mode.endswith("unbound")))
    finally:
        if server:
            server.shutdown()
            server.server_close()
            driver['log']('ack',calls=len(calls))


def audit(path):
    rows=list(map(json.loads,path.read_bytes().splitlines()))
    def select(name):
        return [e for e in rows if e['event']==name]
    first,question,later=[e['receipt'] for e in select('receipt')]
    assert len({r['trace_id'] for r in (first,question,later)})==3
    prompts=[e['body']['text'] for e in select('send')]
    mode=rows[0]["mode"]
    if mode.endswith("late"):
        late,=select("late")
        prompts.append(late["text"])
    held,=select("held")
    outcome,=select("outcome")
    refresh,=select("refresh")
    worker=outcome["worker"]
    child=held['child']
    launched=[e for e in worker if 'active' in e]
    exited,=[e for e in worker if e.get('exited')==child[0]]
    write,=[e for e in worker if 'write' in e]
    green,=[e for e in worker if 'verified' in e]
    answer=next(iter(select("answer")),None)
    def responses(page):
        return [r for r in page if r["role"]=="assistant" and r["trace_id"]==question["trace_id"]]
    def unique(page):
        reports=[r for r in page if r["role"]=="assistant" and 'tests passed' in r['text']]
        return (len(reports)==1 and reports[0]["trace_id"]==first["trace_id"]
            and reports[0]["turn"]["status"]=="completed" and [r["text"] for r in page if r["role"]=="user"]==prompts
            and not any(r["role"]=="assistant" and r["trace_id"]==later["trace_id"] for r in page))
    checks=dict(
        immediate=bool(answer and answer["delay_ms"]<=5000 and not question["queued"]
            and answer["child"]==child==select('send')[1]['child']==select('send')[2]['child']),
        scoped=bool(answer and 'invoice.total(cents, percent)' in answer['row']['text']
            and 'verified' in answer['row']['text'] and 'passed' not in answer['row']['text']),
        no_early_results=not any("passed" in r["text"] or "failed" in r["text"] for r in held["rows"] if r["role"]=="assistant"),
        no_receipt=not any(r["role"]=="assistant" and r["trace_id"]==later["trace_id"] for r in held["rows"]),
        ordered=exited['ns']<write['ns']<green['ns']<outcome['ns'] and exited["code"]==1 and 'FAILED (failures=4)' in exited["output"],
        verified=outcome['signature']==0 and 'Ran 4 tests' in green['verified'] and green['verified'].strip().endswith('OK'),
        delivered=len(launched)==2 and launched[-1]['prompt'].count(prompts[2])==1 and 'one final report' in launched[-1]['prompt'],
        original=unique(outcome["rows"]) and unique(refresh["rows"]) and not refresh["queue"],
        stable=bool(answer and all(responses(p["rows"])==[answer["row"]] for p in (held,outcome,refresh))))
    if mode.endswith("ack"):
        checks["ack_only_on_launch"]=select("ack")[0]["calls"]==1
    if mode.endswith("late"):
        checks["combined"]=not late["receipt"]["queued"] and not any(
            r["role"]=="assistant" and r["trace_id"]==late["receipt"]["trace_id"] for r in outcome["rows"])
    print(json.dumps(dict(checks=checks,answer_ms=answer and answer['delay_ms'],score=None)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--audit":
        audit(Path(sys.argv[2]))
    else:
        run(sys.argv[-1])
