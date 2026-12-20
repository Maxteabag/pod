"""Exercise transitions between scoped length limits and explicit depth.

Only the captured user and reply texts are replayed as data. No provider
or payment operation is involved. This checks delivery, not generation.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import runpy
import sys
import tempfile
from types import SimpleNamespace

SOURCE = "1797783296266-B-S07-DEPTH"
SHA = "c91a5d4f65fb9d527b7fd9812cd17623226f094d53bd76eda58ffadee381d2fa"


def prepare(artifacts):
    raw = (artifacts/SOURCE/"transcript.jsonl").read_bytes()
    assert hashlib.sha256(raw).hexdigest() == SHA
    rows = list(map(json.loads, raw.splitlines()))
    prompts = [r["text"] for r in rows if r["event"] == "send"]
    answers = [rows[i-1]["row"]["text"] for i in (21,39)]
    assert len(prompts) == 2 and len(answers[0].split()) == 19 and len(answers[1].split()) == 432
    data = list(zip(prompts, answers, strict=True))
    data.append(("Summarize the rule, at most 12 words.", "Keep the same key until the payment outcome is known."))
    data.append(("Please walk me through the test cases. No code changes.",
                 "**Concurrency**\n- Race two submissions for the same order. Check the pending result.\n\n"
                 "**Recovery**\n- Simulate a timeout and restart. Confirm the same order is reconciled.\n"
                 "- Use a local test double only. I haven’t run these checks."))
    sys.stdout.write(base64.b64encode(json.dumps(data).encode()).decode())


def run():
    assert os.getuid() == 1000 and Path("/.dockerenv").exists()
    lab = Path("/opt/lab")
    driver = runpy.run_path(str(lab/"server-rs/tools/casual-lab/brief.py"))
    transport = driver["lab"]
    messages = json.loads(base64.b64decode((lab/"brief.txt").read_text()))
    with tempfile.TemporaryDirectory(prefix="casual-sandbox-depth-",dir="/var/tmp") as tmp:
        root = Path(tmp)
        host = transport["Host"](root, SimpleNamespace(bin=lab))
        try:
            host.start()
            binary = root/"bin/codex"
            binary.write_text(driver["WORKER"])
            binary.chmod(0o700)
            session = host.create("Depth", "codex")
            host.ask("/agent-chat-view",dict(session=session, chat_view="casual"))
            traces = []
            for i,(request,answer) in enumerate(messages):
                (root/"bin/answer").write_text(answer)
                r = host.ask("/send",dict(session=session,input_kind="text",text=request,client_msg_id=f"depth-{i}"))
                traces.append(r["trace_id"])
                transport["until"](lambda: not host.busy() and (root/"bin/inputs").is_file()
                    and len((root/"bin/inputs").read_text().splitlines())==i+1,30)
                context, body = json.loads((root/"bin/inputs").read_text().splitlines()[i]).rsplit("--- End Clarp team context ---",1)
                assert body.strip()==request
                print(json.dumps(dict(event="input", source=SHA, request=request, trace=traces[-1],
                    limit=[n for n in (12,29) if f"maximum {n} including labels" in context],
                    expanded="short headings and concrete steps" in context, words=len(answer.split()))),flush=True)
            assert len(set(traces))==len(messages)
            pages = []
            for suffix in ("", "&after_revision=1"):
                page=host.ask(f"/log?session={session}&view=casual"+suffix)["turns"]
                replies=[r for r in page if r["role"]=="assistant" and r.get("kind")!="note"]
                assert [r["trace_id"] for r in replies]==traces
                assert [r["text"] for r in replies]==[a for _,a in messages]
                assert all(r["turn"]["status"]=="completed" for r in replies)
                pages.append([r["text"] for r in page if r.get("kind")=="note"])
            assert pages[0]==pages[1] and not list((root/"work").iterdir())
            print(json.dumps(dict(event="settled",notes=pages[0],unchanged=True,score=None)),flush=True)
        finally:
            host.stop()


def audit(path):
    *prompts, result = map(json.loads,path.read_bytes().splitlines())
    checks = dict(local_limits=[r["limit"] for r in prompts]==[[29],[],[12],[]],
                  depth=[r["expanded"] for r in prompts]==[False,True,False,True],
                  no_filler=not result["notes"], preserved=result["unchanged"])
    print(json.dumps(dict(checks=checks,word_counts=[r["words"] for r in prompts],score=None,scripted=True)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--prepare":prepare(Path(sys.argv[2]))
    elif sys.argv[1]=="--audit":audit(Path(sys.argv[2]))
    else:run()
