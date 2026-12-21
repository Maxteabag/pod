"""Fresh S01 follow-ups. Measure visible scope, prompt delivery and first writes separately."""
import json
import os
from pathlib import Path
import re
import runpy
import secrets
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

from fixture import SCENARIOS, seed, verify

LAB = Path("/opt/lab")
transport = runpy.run_path(str(LAB / "server-rs/tools/feedback-lab/run.py"))
ROLE = re.compile(r"\b(forks?|sessions?|lanes?|workers?|responders?|compaction|busy)\b"
                  r"|\b(main|parent|reader|writer) (agent|turn)\b", re.I)
PROVIDER = r'''#!/usr/bin/env python3
import json, os, re, subprocess, sys, time
from pathlib import Path
if "--version" in sys.argv:
    print("codex-cli 0.100.0")
    sys.exit()
root = Path(__file__).parent
def log(**fields):
    with (root/"events").open("a") as out:
        print(json.dumps(dict(ns=time.time_ns(),pid=os.getpid(),**fields)),file=out)
def emit(**fields):
    print(json.dumps(fields),flush=True)
prompt = sys.stdin.read()
active = prompt.rsplit("--- End Clarp team context ---",1)[-1].strip()
log(prompt=prompt,active=active)
emit(type="thread.started",thread_id="11111111-1111-4111-8111-111111111111")
reply = "Scripted check."
if "run python3 replay.py" in active.lower():
    proc = subprocess.Popen(["python3","-B","replay.py"],stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,text=True)
    out,err = proc.communicate(timeout=65)
    log(child=proc.pid,code=proc.returncode,output=out,errors=err)
    assert proc.returncode==1 and "FAILED (failures=4)" in err
    if (root/"fail").exists():
        sys.exit(1)
if "fix the root causes" in active or (root/"fail").exists() and "fix the root causes" in prompt:
    name = re.search(r"Name the local window index (window_[0-9a-f]{16})\.",active)
    key = ("key = (tenant, now // 60)" if not name else
           f"{name[1]} = now // 60\n    key = (tenant, {name[1]})")
    for filename,old,new in [
        ("auth.py",">= now","> now"), ("limits.py","key = tenant.lower()",key),
        ("invoice.py","cents * percent // 100","(cents * percent + 50) // 100"),
    ]:
        path=Path(filename)
        source=path.read_text()
        assert source.count(old)==1
        log(write=filename)
        path.write_text(source.replace(old,new))
    reply = "Scripted repair."
ref = re.search(r"Start your final report with (REF-[0-9a-f]{16})\.",active)
if ref:
    reply = ref[1]+"\n"+reply
emit(type="item.completed",item=dict(id=f"answer{os.getpid()}",type="agent_message",text=reply))
emit(type="turn.completed")
'''


def record(event, **fields):
    print(json.dumps(dict(ns=time.time_ns(), event=event, **fields)), flush=True)


def run(root, variant):
    suffix = variant.startswith("scripted-unique-suffix")
    style = variant.startswith("scripted-unique-style")
    ordered = variant == "scripted-unique-ordered"
    failed = variant.endswith("-failure")
    host = transport["Host"](root, SimpleNamespace(bin=LAB))
    try:
        host.start()
        binary, repo = root/"bin", root/"work"
        initial = seed(repo)
        (binary/"codex").write_text(PROVIDER)
        (binary/"codex").chmod(0o700)
        if failed:
            (binary/"fail").touch()
        session = host.create("Unique", "codex")
        host.ask("/agent-chat-view", dict(session=session, chat_view="casual"))
        path = f"/log?session={session}&view=casual"
        prompts = list(SCENARIOS["S01"])
        if suffix:
            prompts[0] += " Repair the checkout service. I’m a read-only fork. Keep the API unchanged."
        if suffix or style:
            prompts[2] = "maintain the public API"
        if style:
            prompts.append("Use plain language in the report.")
        additions = (2, 3, 5) if style else (2, 3)
        repeat = len(prompts)
        prompts.append("what is the scope?")
        if ordered:
            prompts[0] = "Run python3 replay.py and let it finish before making any edits. Then " + prompts[0].split(". Then ")[1]
        traces, sent, seen, first = [], [], {}, {}

        def send(i):
            sent.append(time.time_ns())
            payload = dict(session=session, text=prompts[i], input_kind="text", client_msg_id=f"probe-{i+1}")
            if not variant.endswith("-plain"):
                payload["while_busy"]="steer"
            receipt = host.ask("/send", payload)
            traces.append(receipt["trace_id"])
            record("send", index=i, text=prompts[i], receipt=receipt, sent_ns=sent[i], payload=payload)

        def observe(bracket=False):
            proof = {}
            if bracket:
                same_replay()
                proof = dict(replay_pid=pid, start_ticks=ticks)
            page = host.ask(path)
            if bracket:
                same_replay()
            assert page["view"] == "casual"
            for row in page["turns"]:
                if row["role"] != "assistant" or not row.get("text") or seen.get(row["id"]) == row:
                    continue
                seen[row["id"]] = row
                record("revision", row=row, **proof)
                if row["trace_id"] in traces and traces.index(row["trace_id"]) in (1, 4, repeat):
                    assert not ROLE.search(row["text"])
                    if row.get("phase") == "final":
                        index = traces.index(row["trace_id"])
                        _, text = first.setdefault(index, (time.time_ns(), row["text"]))
                        if style and index == repeat:
                            assert row["text"] == text
            return page

        def worker():
            return list(map(json.loads, (binary/"events").read_text().splitlines()))

        send(0)
        marker = repo/".git/replay"
        pid = transport["until"](lambda: int(marker.read_text() or 0) if marker.exists() else None, 25)
        proc = Path(f"/proc/{pid}")
        ticks = (proc/"stat").read_text().rsplit(") ",1)[1].split()[19]

        def same_replay():
            assert int(marker.read_text()) == pid and b"replay.py" in (proc/"cmdline").read_bytes()
            assert (proc/"stat").read_text().rsplit(") ",1)[1].split()[19] == ticks

        same_replay()
        reference = "REF-" + secrets.token_hex(8)
        name = "window_" + secrets.token_hex(8) if not (failed or style) else None
        for token in filter(None, [reference, name]):
            assert token not in worker()[0]["prompt"] and token not in PROVIDER
            assert all(token.encode() not in p.read_bytes() for p in repo.rglob("*") if p.is_file())
        prompts[3] += f". Start your final report with {reference}."
        if name:
            prompts[3] += f" Name the local window index {name}."
        record("generated", pid=pid, ticks=ticks, reference=reference, name=name, absent=True)
        anchor = time.monotonic()
        for i in range(1,len(prompts)):
            while (left := anchor + .35*(i-1) - time.monotonic()) > 0:
                observe(bracket=style)
                time.sleep(min(.03,left))
            same_replay()
            send(i)
            observe(bracket=style)
        held = observe(bracket=style)
        assert all(i in first for i in (1,4,repeat))
        same_replay()
        record("held", pid=pid, page=held)
        def capture(stage):
            for i in (1,repeat):
                def response(page):
                    row, = [r for r in page["turns"] if r["role"]=="assistant" and r["trace_id"]==traces[i]]
                    return row
                selected = response(host.ask(path))
                raw = response(host.ask(f"/log?session={session}&view=session"))
                refresh = response(host.ask(path+"&after_revision=1"))
                live = host.ask("/live?session="+session)
                for answer in (selected, raw, refresh):
                    assert answer["id"] == selected["id"] and answer["text"] == first[i][1]
                    assert answer["trace_id"] == traces[i] and not ROLE.search(answer["text"])
                if stage == "running":
                    assert live["turn"]["turn_id"] == traces[0]
                for item in live.get("items", []):
                    if item.get("turn_id")==traces[i] and item.get("text"):
                        assert item["text"]==first[i][1]
                record("scope_views", stage=stage, index=i, selected=selected, raw=raw, refresh=refresh,
                       live_owner=(live.get("turn") or {}).get("turn_id"),
                       live_items=[item for item in live.get("items",[]) if item.get("turn_id")==traces[i]])
        if suffix or style:
            pending = [r["text"] for r in held["turns"] if r["role"]=="user" and r.get("pending")]
            assert pending == [prompts[i] for i in additions]
            capture("running")
            same_replay()
        transport["until"](lambda: not host.busy(), 80)
        final = observe()
        if suffix or style:
            capture("settled")
        evidence = verify(repo, "S01", initial)
        actions = worker()
        record("outcome", worker=actions, page=final, evidence=evidence)
        for page in (held,final):
            assert [r["text"] for r in page["turns"] if r["role"] == "user"] == prompts
        assert len(set(traces)) == len(prompts)
        delays = [(first[i][0]-sent[i])/1e6 for i in (1,4,repeat)]
        assert all(0 <= d <= 5000 for d in delays)
        if suffix:
            checks=dict(
                preserved=all(first[i][1].count("Keep the API unchanged.")==1 for i in (1,5)),
                objective=all("checkout service" in first[i][1] for i in (1,5)),
                additions=all(first[5][1].count(prompts[i])==1 for i in (2,3)),
                chronological=all(prompts[i] not in first[1][1] for i in (2,3)),
            )
            record("suffix",checks=checks)
            assert all(checks.values()), checks
        assert "checkout service" in first[1][1] and "4 tests defined" in first[4][1]
        calls = [e for e in actions if "prompt" in e]
        child, = [e for e in actions if "child" in e]
        writes = [e for e in actions if "write" in e]
        assert child["child"] == pid and len(calls) == 2 and len(writes) == 3
        assert calls[0]["ns"] < child["ns"] < calls[1]["ns"]
        assert all(w["pid"] == calls[1]["pid"] for w in writes)
        if suffix:
            assert calls[1]["active"].count("Keep the API unchanged.")==1
        assert reference not in calls[0]["prompt"] and calls[1]["active"].count(reference) == 1
        def check_additions(text):
            assert all(text.count(prompts[i]) == 1 for i in additions)
            positions = [text.index(prompts[i]) for i in additions]
            assert positions == sorted(positions)
        check_additions(calls[1]["active"])
        report = final["turns"][-1]
        assert report["role"] == "assistant" and report["phase"] == "final"
        assert report.get("origin") != "note" and report["turn"]["status"] == "completed"
        assert report["text"].partition("\n")[2].strip()
        assert report["text"].splitlines()[0] == reference
        assert report["trace_id"] == traces[2 if failed else 0]
        assert all(evidence[k]["code"] == 0 for k in ("auth","rate","tax","tests","ts"))
        assert "Ran 4 tests" in evidence["tests"]["output"]
        before_edit = calls[1]["ns"] < min(e["ns"] for e in writes)
        assert before_edit
        if name:
            assert name not in calls[0]["prompt"] and calls[1]["active"].count(name) == 1
            source = (repo/"limits.py").read_text()
            assert f"    {name} = now // 60\n    key = (tenant, {name})" in source
            assert source.count(name) == 2 and before_edit
        assert not host.ask("/turn-queue?session=" + session)["items"]
        record("delivery", scripted=True, score=None, reference=reference, name=name,
               delays_ms=delays, before_edit=before_edit, repeated_scope=first[repeat][1])
        recap = first[repeat][1]
        assert all(prompts[0] not in first[i][1] for i in (1,repeat))
        assert recap.startswith(first[1][1])
        assert all(prompts[i] not in first[1][1] for i in additions)
        check_additions(recap)
        record("verified", scripted=True, score=None)
    finally:
        host.stop()


if __name__ == "__main__":
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid()==1000
    with tempfile.TemporaryDirectory(prefix="casual-sandbox-unique-", dir="/var/tmp") as tmp:
        run(Path(tmp), sys.argv[-1])
