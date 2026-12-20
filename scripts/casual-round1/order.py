"""Offline delivery probe. Each writer reply has its own ID and trace."""
import http.client
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import time
from types import SimpleNamespace
from urllib.parse import quote

from fixture import SCENARIOS, seed

LAB = Path("/opt/lab")
tools = runpy.run_path(str(LAB / "server-rs/tools/feedback-lab/run.py"))
until = tools["until"]
PROVIDER = r'''#!/usr/bin/env python3
import json, os, pathlib, sys, time, uuid
if "--version" in sys.argv:
    print("codex-cli 0.100.0")
    sys.exit()
root = pathlib.Path(__file__).parent
prompt = sys.stdin.read()
role = "initial" if not (root/"started").exists() else "batch"
reply = str(uuid.uuid4())
with (root/"inputs").open("a") as f:
    print(json.dumps(dict(role=role, prompt=prompt, reply=reply, pid=os.getpid())), file=f)
def emit(**kw):
    print(json.dumps(kw),flush=True)
emit(type="thread.started",thread_id="11111111-1111-4111-8111-111111111111")
(root/"started").touch()
deadline = time.monotonic()+30
while not (root/"release").exists():
    if time.monotonic()>deadline: sys.exit(3)
    time.sleep(.02)
emit(type="item.completed",item=dict(id=reply,type="agent_message",text="Fixture "+role))
emit(type="turn.completed")
'''


def ids(rows):
    return [r["id"] for r in rows]


def users(rows):
    return ids([r for r in rows if r["role"] == "user"])


def trial(root, policy, ask_quote, mutations=False):
    host = tools["Host"](root, SimpleNamespace(bin=LAB))
    binary = root/"bin"

    def record(event, **data):
        print(json.dumps(dict(event=event, policy=policy, quote=ask_quote, mutations=mutations,
                              ns=time.time_ns(), scripted=True, **data)), flush=True)

    def send(key, text, **options):
        request = dict(session=session, text=text, client_msg_id=key, **options)
        record("send", request=request)
        receipt = host.ask("/send", request)
        record("receipt", key=key, receipt=receipt)
        return receipt["trace_id"]

    def change(method, key, text=None):
        c = http.client.HTTPConnection(host.address,timeout=10)
        try:
            c.request(method,"/turn-queue/"+key,json.dumps({"text":text}) if text else None,
                      {"Authorization":"Bearer "+host.secret,"Content-Type":"application/json"})
            r=c.getresponse()
            record("mutation", key=key, method=method, status=r.status, result=json.loads(r.read()))
            assert r.status == 200
        finally:
            c.close()

    def page(suffix=""):
        result=host.ask(path+suffix)
        assert result["view"]=="casual"
        return result

    def paged(limit=2):
        part=page(f"&limit={limit}")
        seen=ids(part["turns"])
        while part["has_more"]:
            part=page(f"&limit={limit}&before="+quote(seen[0],safe=""))
            older=ids(part["turns"])
            assert older and set(older).isdisjoint(seen)
            seen=older+seen
        return seen

    def check_removed(stage, cursor, withdrawn, duration, urgent):
        full = page()
        refresh = page(f"&after_revision={cursor}")
        single = paged(1)
        record("withdrawal_check", stage=stage, cursor=cursor, rows=full["turns"],
               refresh=refresh, paged=single, withdrawn=withdrawn)
        assert refresh["replace_required"]
        assert single == ids(full["turns"]) == ids(refresh["turns"])
        for rows in (full["turns"], refresh["turns"]):
            assert not {"u-withdraw", "casual-u-withdraw", "casual-u-duration"}.intersection(ids(rows))
            assert not any(r.get("trace_id")==withdrawn for r in rows)
            assert not any("withdraw this instruction" in r["text"] for r in rows)
            edited, = [r for r in rows if r["id"]=="u-duration"]
            assert edited["text"]=="meaning max 2 days, no extensions" and edited["trace_id"]==duration
            kept, = [r for r in rows if r["id"]=="casual-u-urgent"]
            assert kept["trace_id"]==urgent

    try:
        host.start()
        seed(root/"work")
        (binary/"codex").write_text(PROVIDER)
        (binary/"codex").chmod(0o700)
        session=host.create("Almond","codex")
        path=f"/log?session={session}&view=casual"
        host.ask("/agent-chat-view",dict(session=session,chat_view="casual"))
        initial=send("brief","Plan a migration with two helpers. Never change the schema.")
        until(lambda: (binary/"started").exists() and page()["turns"][0].get("session_id"),15)
        ping=send("ping","Still working?")
        send("ping","Still working?")
        revision=page()["latest_revision"]
        opts={} if policy=="default" else dict(while_busy=policy)
        if policy=="steer":
            opts["input_kind"]="text"
        urgent=send("urgent","Urgent separate issue: investigate auth.rs",**opts)
        duration=send("duration","meaning max 2 days",**opts)
        if mutations:
            withdrawn=send("withdraw","withdraw this instruction",**opts)
            before=page()
            record("before_edit",rows=before["turns"])
            for key, trace in (("duration",duration),("withdraw",withdrawn)):
                assert {r["id"] for r in before["turns"] if r["trace_id"]==trace} == {
                    "u-"+key, "casual-u-"+key}
            change("PUT","duration","meaning max 2 days, no extensions")
            edited=page()
            record("edited",rows=edited["turns"])
            assert "casual-u-duration" not in ids(edited["turns"])
            assert "casual-u-withdraw" in ids(edited["turns"])
            cursor=edited["latest_revision"]
            change("DELETE","withdraw")
            check_removed("immediate", cursor, withdrawn, duration, urgent)
        question=SCENARIOS["S02"][1] if ask_quote else "Where are the helpers?"
        side=send("question",question,**(opts if policy=="steer" else {}))
        held=page()["turns"]
        refresh=page("&after_revision="+str(revision))
        waiting=host.ask("/turn-queue?session="+session)
        active=host.ask("/live?session="+session)["turn"]["turn_id"]
        record("held", rows=held, refresh=refresh, waiting=waiting, active=active)
        early_pages=paged()
        record("release")
        (binary/"release").touch()
        until(lambda: session not in host.busy(),25)
        final=page()["turns"]
        prompts=[json.loads(line) for line in (binary/"inputs").read_text().splitlines()]
        raw={v:host.ask(f"/log?session={session}&view={v}")["turns"] for v in ("session","conversation")}
        record("finished", rows=final, prompts=prompts, raw=raw)
        expected=["u-brief","u-ping","u-urgent","u-duration","u-question"]
        assert users(held)==users(final)==users(refresh["turns"])==expected
        assert refresh["replace_required"]
        assert ids(held)==early_pages and ids(final)==paged()
        assert len(set(ids(final)))==len(final)
        assert [r["id"] for r in held if r.get("pending")]==expected[2:4]
        assert active==initial and len(waiting["items"])==2 and not waiting["steerable"]
        for key in ("u-urgent","u-duration"):
            pending=next(r for r in held if r["id"]==key)
            settled=next(r for r in final if r["id"]==key)
            assert pending["sent_at"]==settled["sent_at"]==pending["timestamp"]==settled["timestamp"]
            assert pending["text"]==settled["text"]
            if mutations and key=="u-duration":
                assert pending["text"]=="meaning max 2 days, no extensions"
        assert not any(r.get("pending") for r in final)
        assert not host.ask("/turn-queue?session="+session)["items"]
        for rows in raw.values():
            assert users(rows)==["u-brief","u-ping","u-question","u-urgent","u-duration"]
        responses=[r for r in held if r.get("trace_id")==side and r["role"]=="assistant"]
        assert len(responses)==1 and ("auth.py:4" if ask_quote else "helpers") in responses[0]["text"]
        assert any(r["role"]=="assistant" and r["trace_id"]==ping for r in held)
        assert any(r["id"]==responses[0]["id"] and r.get("trace_id")==side for r in final)
        assert len({initial,urgent,duration,side,ping})==5
        assert not any(r["text"].startswith("Fixture ") for r in held)
        replies=[r for r in final if r["text"].startswith("Fixture ")]
        assert [r["text"] for r in replies]==["Fixture initial","Fixture batch"]
        assert replies[0]["trace_id"]==initial and replies[1]["trace_id"] in (urgent,duration)
        assert all(r["turn"]["status"]=="completed" for r in replies)
        assert len({p["reply"] for p in prompts})==len(prompts)==2
        batch=prompts[-1]["prompt"]
        history, payload = batch.split("--- End Clarp team context ---", 1)
        assert history.index('["current","1"]') < history.index('["current","2"]') < history.index(question)
        assert payload.index("Urgent separate issue: investigate auth.rs") < payload.index("meaning max 2 days")
        assert question not in payload
        for phrase in ("Urgent separate issue: investigate auth.rs","meaning max 2 days",question):
            assert batch.count(phrase)==1, (phrase,batch.count(phrase))
        if mutations:
            check_removed("settled", cursor, withdrawn, duration, urgent)
            for snapshot in (held,refresh["turns"],final):
                assert not {"casual-u-duration","casual-u-withdraw"}.intersection(ids(snapshot))
            assert "no extensions" in batch and "withdraw this instruction" not in batch
        command=host.proc.args
        host.stop()
        with (root/"reopen.log").open("w") as out:
            env=tools["environment"](root/"second-home")
            env.update(CLARP_HOST_TOKEN=host.secret, CLARP_HEARTBEATS_DISABLED="1")
            host.proc=subprocess.Popen(command,cwd=root,env=env,stdin=subprocess.DEVNULL,
                                       stdout=out,stderr=subprocess.STDOUT)
        host.address=until(lambda: next((l.split()[-1] for l in (root/"reopen.log").read_text().splitlines()
                                         if l.startswith("clarp-host listens on ")),None),20)
        assert not host.address.endswith(":7690") and host.ask("/peers")==[]
        assert ids(page()["turns"])==ids(final)==paged()
        if mutations:
            check_removed("restart", cursor, withdrawn, duration, urgent)
        record("passed",reopened=ids(final),score=None)
    finally:
        host.stop()


if __name__=="__main__":
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid()==1000
    errors=[]
    for policy in ("default","after_turn","steer","mutations"):
        for citation in (False,True):
            with tempfile.TemporaryDirectory(prefix="casual-sandbox-order-",dir="/var/tmp") as tmp:
                os.environ["HOME"]=tmp
                try:
                    trial(Path(tmp),"steer" if policy=="mutations" else policy,citation,policy=="mutations")
                except Exception as err:
                    import traceback
                    traceback.print_exc()
                    errors.append([policy,citation,str(err)[:120]])
    assert not errors,errors
