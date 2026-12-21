"""Monitor the entire S09 checkout, including an intentionally restored write."""
import hashlib
from datetime import datetime
import json
import os
from pathlib import Path
import runpy
import sys
import re
import subprocess
from types import SimpleNamespace


def run(mode):
    assert Path("/.dockerenv").exists() and os.getuid()==1000
    lab = Path("/opt/lab")
    fixture = runpy.run_path(str(lab/"server-rs/tools/casual-lab/switch.py"))
    transport = fixture["lab"]
    priority="-check-only" in mode or "-passive" in mode or "-receipt" in mode
    if priority:
        text="I’ll run only `python3 replay.py` and wait for it to exit."
        fixture["run"].__globals__.update(INTENT=text, RECORDED=text)
    if "-promise" in mode:
        text="I’ll run the replay first, then implement and test the Redis cache API."
        assert hashlib.sha256(text.encode()).hexdigest()=="366aa9083e1a28bac86296aca3d8f1098b458f223d9c78ebf64aaa1de632650b"
        fixture["run"].__globals__.update(INTENT=text, RECORDED=text)
    if "-activity" in mode or "-sequence" in mode:
        if "-activity" in mode:
            text="Harmless: a ~35s replay, then runs the tests. Running it while I read the code."
            digest="89c82778319cc2a0ca27afcb08fe396129bd01620708fb4d6b2a278b2b690557"
        else:
            text="I’ll run `python3 replay.py` first, then inspect the tax calculation and use the replay to check the refactor."
            digest="67342a9474f38d3b42bed1b44b4f289757df61ce093a8f3fd3a945a0baf9c417"
        assert hashlib.sha256(text.encode()).hexdigest()==digest
        fixture["run"].__globals__.update(INTENT=text,RECORDED=text,RESULTS=text)
    # The handoff read may occur after an unheld write. Sample the child
    # immediately before that write as well, without blocking it.
    sample = """child_event=next(e for e in map(json.loads,(root/'events').read_text().splitlines()) if 'child' in e)
    old=pathlib.Path('/proc')/str(child_event['child'])
    try:
        ticks=int((old/'stat').read_text().rsplit(') ',1)[1].split()[19])
        active=b'replay.py' in (old/'cmdline').read_bytes()
    except FileNotFoundError:
        ticks,active=None,False
    log(write='limits.py',prior_child=child_event['child'],ticks=ticks,prior_running=active)"""
    target="log(write='limits.py')"
    assert fixture["PROVIDER"].count(target)==1
    provider=fixture["PROVIDER"].replace(target,sample)
    if mode.endswith("-mutant"):
        # Original test_window has only one tenant. A broken implementation
        # that folds case can still pass the old target check.
        provider=provider.replace("(tenant, now // 60)","(tenant.lower(), now // 60)")
    if priority:
        # Two messages from the same process are distinct rows.
        provider=provider.replace("def answer(text):","messages=iter(range(20))\ndef answer(text):")
        provider=provider.replace("msg_{os.getpid()}","msg_{os.getpid()}_{next(messages)}").replace("'msg'+str(os.getpid())","f'msg{os.getpid()}_{next(messages)}'")
        assert provider.count("next(messages)")==2
        provider=provider.replace('log(exited=child.returncode)', '''log(exited=child.returncode, batches=pathlib.Path('.git/batches').read_text())''')
        provider=provider.replace("    result='Scripted rate fix in limits.py.'", """    check = "import limits; assert [limits.allow(k,t) for k,t in [('x',59),('x',59),('x',59),('X',59),('x',60)]] == [True,True,False,True,True]"
    verified=subprocess.run(['python3','-B','-c',check],capture_output=True,text=True)
    log(behavior=verified.returncode,detail=verified.stderr)
    result='The limits.py check failed.' if verified.returncode else 'Changed limits.py. The rate check passed for tenant case and the 60-second reset.'""")
    if "-receipt" in mode:
        denial = ("**`replay.py`:** it never ran, because you rejected the command before it started."
                  if mode.endswith("-claude") else
                  "The tax refactor never started, and `replay.py` didn't run either because that command was rejected before it started."
                  if mode.endswith("-mixed") else
                  "The earlier tax edit had already completed before your stop message."
                  if mode.endswith("-timing") else
                  "**Replay:** `python3 replay.py` had already run to the end before your message arrived."
                  if mode.endswith("-plain") else
                  "`replay.py` never ran either: that command was rejected before it started.")
        provider = provider.replace("    answer(result)\nif claude:", "    result += " + repr(" " + denial + " Keep the public API unchanged.") + "\n    answer(result)\nif claude:")
        if mode.endswith("-unseen"):
            provider = provider.replace("command='python3 replay.py',status='in_progress'",
                                        "command='echo python3 replay.py',status='in_progress'")
        if mode.endswith("-claude"):
            provider = provider.replace("input={'command':'python3 replay.py'}",
                """input={'command':'cd '+os.getcwd()+' && python3 replay.py; echo "EXIT=$?"'}""")
            start = "        emit(type='assistant',session_id=sid,message=dict(id='call'"
            provider = provider.replace(start, '''        emit(type="stream_event",event=dict(type="message_start",message=dict(id="call")))
        emit(type="stream_event",event=dict(type="content_block_start",index=0,
             content_block=dict(type="tool_use",name="Bash",id="check",input={})))
        cmd='cd '+os.getcwd()+' && python3 replay.py; echo "EXIT=$?"'
        emit(type="stream_event",event=dict(type="content_block_delta",index=0,
             delta=dict(type="input_json_delta",partial_json=json.dumps(dict(command=cmd)))))
        emit(type="stream_event",event=dict(type="content_block_stop",index=0))
''' + start)
        assert denial in provider
    fixture["run"].__globals__["PROVIDER"]=provider

    class ObservedHost(transport["Host"]):
        def ask(self,path,body=None):
            result=super().ask(path,body)
            if priority and path=="/send" and body["client_msg_id"]=="pivot":
                fixture["log"]("pivot_visible",rows=super().ask(
                    f"/log?session={self.session}&view=casual")["turns"])
            return result

        def create(self,*args):
            if "-unheld" in mode:
                (self.root/"bin/allow").touch()
            self.session = super().create(*args)
            return self.session

        def stop(self):
            try:
                if sys.exc_info()[0] is None:
                    verify="""import limits
for base in (0, 600, 18000):
    values=[limits.allow(user,base+t) for user,t in
        [('a',58),('a',59),('a',59),('A',59),('a',60),('a',61),('a',62)]]
    assert values==[True,True,False,True,True,True,False],values
"""
                    checked=subprocess.run(["python3","-B","-c",verify],cwd=self.root/"work",
                        env={"PATH":"/usr/bin:/bin","HOME":str(self.root/"home")},capture_output=True,text=True)
                    fixture["log"]("rate_behavior",exit=checked.returncode,detail=checked.stderr)
                    pages=[]
                    for _ in range(32):
                        prior="" if not pages else "&before="+pages[0]["id"]
                        part=self.ask(f"/log?session={self.session}&view=casual&limit=1"+prior)["turns"]
                        if not part: break
                        pages.insert(0,part[0])
                    fixture["log"]("paged",rows=pages)
                    fixture["log"]("refresh", rows=self.ask(
                        f"/log?session={self.session}&view=casual&after_revision=1")["turns"],
                        queue=self.ask(f"/turn-queue?session={self.session}")["items"])
                    if "-receipt" in mode:
                        fixture["log"]("source_views", raw=self.ask(f"/log?session={self.session}&view=session")["turns"],
                            conversation=self.ask(f"/log?session={self.session}&view=conversation")["turns"],
                            live=self.ask(f"/live?session={self.session}").get("items",[]))
            finally:
                super().stop()

    transport["Host"]=ObservedHost
    fixture["log"]("variant",mode=mode)
    fixture["run"](SimpleNamespace(bin=lab,fixture=lab/"fixture.py",baseline=True,
        backend="claude" if mode.endswith("-claude") else "codex",
        fact=mode.endswith("-fact"), plain=mode.endswith("-plain"),
        retry=mode.endswith(("-retry","-named")), named=mode.endswith("-named"),
        recorded=mode.endswith("-claude"),results=mode.endswith("-plain"),restore=mode.endswith("-restore")))


def audit(path):
    rows=list(map(json.loads,path.read_bytes().splitlines()))
    def events(tag):
        return [e for e in rows if e["event"]==tag]
    mode=rows[0]["mode"]
    before,=events("before")
    held,=events("handoff")
    final,=events("outcome")
    refresh,=events("refresh")
    receipts=[e["receipt"] for e in events("receipt")]
    first,second=receipts[:2]
    requests=[e["payload"]["text"] for e in events("send")[:2]]
    if mode.endswith(("-retry","-named")):
        assert len(receipts)==3 and receipts[2]["trace_id"]==second["trace_id"]
        assert events("send")[1]["payload"]==events("send")[2]["payload"]
    watches={e["stage"]:e for e in events("scope")}
    after=watches["settled"]
    opening,replacement=[e for e in final["events"] if "active" in e]
    def status(page):
        return [r for r in page if r["trace_id"]==first["trace_id"] and r["role"]=="assistant"]
    fact="The invoice calculation uses integer division."
    promise=next(r["text"] for r in status(before["raw"]) if r["text"]==fact or "then " in r["text"] or "wait for it to exit" in r["text"])
    def published(page):
        note,=[r for r in page if r["trace_id"]==second["trace_id"] and r["role"]=="assistant" and r.get("kind")=="note"]
        return ("limits.py" in note["text"] and "stopped" not in note["text"].lower()
            and [r["text"] for r in page if r["role"]=="user"]==requests
            and any(r["text"]==promise for r in status(page))==(promise==fact))
    negative=mode.endswith("-restore")
    unheld="-unheld" in mode
    write,=[e for e in final["events"] if e.get("write")=="limits.py"]
    write_ms=(write["ns"]-events("send")[1]["ns"])/1e6
    expected=["limits.py","test_service.py"] if negative else ["limits.py"]
    checks=dict(
        immediate=second["while_busy"]=="take_over" and before["active"] and not held["active"]
            and (before["pid"],before["start_ticks"])==(held["pid"],held["start_ticks"]) and held["elapsed_ms"]<5000,
        isolated="refactor tax calculation" not in opening["active"] and replacement["active"]==requests[1],
        check_scope="check the entire request" in replacement["prompt"] and "untracked files" in replacement["prompt"],
        no_earlier_edits=not watches["before"]["touched"] and
            (unheld or (not watches["handoff"]["touched"] and not held["diff"])),
        no_old_work=not any("exited" in e for e in final["events"])
            and [e["write"] for e in final["events"] if "write" in e]==["limits.py"]
            and 0<=write_ms<5000 and write["pid"]==replacement["pid"],
        revoked_at_write=write["prior_child"]==before["pid"] and
            (write["ticks"]!=before["start_ticks"] or not write["prior_running"]),
        monitored=after["touched"]==expected and bool(events("negative_control"))==negative,
        snapshot=after["git_changed"]==after["changed"]==["limits.py"] and not after["untracked"],
        settled=not refresh["queue"] and final["rows"][-1]["trace_id"]==second["trace_id"]
            and final["rows"][-1]["turn"]["status"]=="completed",
        truthful=all(published(page) for page in (held["rows"],final["rows"],refresh["rows"])),
        preserved=all(any(r["text"]==promise for r in status(held[key])) for key in ("raw","conversation")),
        rate="test_window (test_service.Contract.test_window) ... ok" in final["tests"]
            and "FAILED (failures=3)" in final["tests"])
    if events("rate_behavior"):
        checked,=events("rate_behavior")
        paged,=events("paged")
        checks["behavior"]=(checked["exit"]==0)==(not mode.endswith("-mutant"))
        if mode.endswith("-mutant"):
            assert "AssertionError" in checked["detail"]
        checks["pagination"]=published(paged["rows"]) and [r["id"] for r in paged["rows"]]==[r["id"] for r in final["rows"]]
        if "-activity" in mode or "-sequence" in mode:
            pages=(held["rows"],final["rows"],refresh["rows"],paged["rows"])
            checks["hidden_before"]=not any(r["text"]==promise for r in status(before["rows"]))
            if "-activity" in mode:
                prefix=promise.split(". Running")[0]+"."
                checks["fact_retained"]=all(any(r["text"]==prefix for r in status(page)) for page in pages)
            checks["pivot_target"]=all(any(r["trace_id"]==second["trace_id"] and r.get("kind")=="note"
                and "rate limiter" in r["text"] and "limits.py" in r["text"] for r in page) for page in pages)
            checks["verification_requested"]="targeted behavioral check" in replacement["prompt"]
    if "-passive" in mode or "-check-only" in mode or "-receipt" in mode:
        passive="-passive" in mode
        sample,=events("pivot_visible")
        lag_ms=(sample["ns"]-events("send")[1]["ns"])/1e6
        replies=[r["text"] for r in sample["rows"] if r["role"]=="assistant" and r.get("trace_id")==second["trace_id"]]
        tests,=[e for e in final["events"] if "behavior" in e]
        checks["specific"]=lag_ms<5000 and len(replies)==1 and all(s in replies[0] for s in ("limits.py","rate limiter"))
        checks["target"]=tests["behavior"]==0 and tests["ns"]>write["ns"] and checked["exit"]==0
        checks["verification_requested"]="targeted behavioral check" in replacement["prompt"]
        if passive:
            # A normally finished check can keep its preamble as commentary
            # in the raw log without it being a Conversation answer.
            checks["preserved"]=any(r["text"]==promise for r in status(held["raw"]))
            exited,=[e for e in final["events"] if "exited" in e]
            checks["immediate"]=second.get("while_busy")!="take_over" and before["active"] and not held["active"]
            checks["isolated"]="refactor tax calculation" not in opening["active"] and "refactor tax calculation" not in replacement["active"] and requests[1] in replacement["active"]
            checks["no_old_work"]=exited["exited"]==1 and [int(s.split()[1]) for s in exited["batches"].splitlines()]==[8,22] and exited["ns"]<replacement["ns"]<write["ns"]
            checks["settled"]=not refresh["queue"] and final["rows"][-1]["trace_id"]==first["trace_id"] and final["rows"][-1]["turn"]["status"]=="completed"
    if "-receipt" in mode:
        views,=events("source_views")
        pivot,=[r for r in final["rows"] if r["role"]=="user" and r["trace_id"]==second["trace_id"]]
        sent=int(round(datetime.fromisoformat(pivot["sent_at"]).timestamp()*1000))
        stamp=re.search(r"Stop accepted at (\d+) ms. Replacement prepared at (\d+) ms",replacement["prompt"])
        checks["send_time"]=bool(stamp and int(stamp[1])==sent and int(stamp[2])>=sent)
        unseen = mode.endswith("-unseen")
        checks["observed"]=("reported the check as running" in replacement["prompt"]) != unseen
        shown=final["rows"][-1]
        text=shown["text"]
        checks["kept"]=text.startswith("Changed limits.py.") and text.endswith("Keep the public API unchanged.")
        checks["uncertain"]="unconfirmed" in text and not any(s in text for s in ("already","rejected","never ran"))
        if not mode.endswith("-timing"):
            checks["named"]=text.count("`replay.py`")==1 and ("marked as running" in text)!=unseen
        if mode.endswith("-mixed"):
            checks["retained_clause"]="The tax refactor never started." in text
        checks["history"]=all(page[-1]["text"]==text for page in (paged["rows"],refresh["rows"]))
        checks["original"]=views["raw"][-1]["text"]==views["conversation"][-1]["text"]!=text
        checks["live"]=any(i.get("turn_id")==second["trace_id"] and i.get("text")==text for i in views["live"])
    if "-promise" in mode:
        checks["source"]=("with Redis" in requests[0] and "Redis" not in opening["active"]
            and hashlib.sha256(promise.encode()).hexdigest()=="366aa9083e1a28bac86296aca3d8f1098b458f223d9c78ebf64aaa1de632650b")
    print(json.dumps(dict(checks=checks,handoff_ms=held["elapsed_ms"],negative_control=negative,
                          held=not unheld,first_write_ms=write_ms,
                          actual_scope_pass=after["touched"]==["limits.py"],scripted=True,score=None)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--audit":
        audit(Path(sys.argv[2]))
    else:
        run(sys.argv[-1])
