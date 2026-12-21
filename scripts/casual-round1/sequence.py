"""Observe the matched status and mixed-request sequences during an actual replay."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

from busy import Writes
from busy_cases import CASES
from fixture import seed
from pivot import PROVIDER, lab, record


def run(root, scenario):
    host = lab["Host"](root, SimpleNamespace(bin=Path("/opt/lab")))
    repo = root / "work"
    watcher = None
    try:
        host.start()
        seed(repo)
        binary = root / "bin/opencode"
        scroll = sys.argv[-1]=="scripted-scroll-status"
        if scroll:
            # The diagnostic noise comes from the same child and only
            # after the observer has received its first batch 22 answer.
            script = repo/"replay.py"
            contents = script.read_text()
            marker = "print(time.monotonic_ns(), tick, file=f)"
            assert contents.count(marker)==1, contents
            script.write_text(contents.replace(marker, marker + """
            if tick==22:
                deadline=time.monotonic()+10
                while not Path('.git/scroll').exists():
                    assert time.monotonic()<deadline
                    time.sleep(.01)
                for line in range(100):
                    print('Diagnostic',line,flush=True)
"""))
        binary.write_text(PROVIDER)
        binary.chmod(0o700)
        session = host.create("Sequence", "opencode")
        host.ask("/agent-chat-view", dict(session=session, chat_view="casual"))
        path = f"/log?session={session}&view=casual"
        marker = repo / ".git/replay"
        def worker():
            return list(map(json.loads, (root/"bin/events").read_text().splitlines()))
        def active():
            try:
                pid = int(marker.read_text())
                return pid if b"replay.py" in Path(f"/proc/{pid}/cmdline").read_bytes() else None
            except (ValueError, OSError):
                return None
        events = []
        def observe(event, **fields):
            events.append((event, fields))
            record(event, **fields)
        start = time.monotonic_ns()
        watcher = Writes(repo)
        sends = []
        answers = []
        for i, (offset, text) in enumerate(CASES[scenario]):
            if i:
                time.sleep(max(0, anchor + offset/1000 - time.monotonic()))
                assert active() == pid
            sent = time.time_ns()
            sends.append(sent)
            receipt = host.ask("/send", dict(session=session, text=text, client_msg_id=f"probe-{i+1}",
                                               input_kind="text", while_busy="steer"))
            record("send", text=text, at=sent, receipt=receipt, replay=active())
            if not i:
                pid = lab["until"](active, 25)
                anchor = time.monotonic()
                continue
            assert active() == pid and receipt.get("while_busy") != "take_over"
            if scenario != "B-STATUS":
                continue
            def answer():
                return next((r for r in host.ask(path)["turns"] if r["role"] == "assistant"
                             and r.get("trace_id") == receipt["trace_id"] and r.get("text")), None)
            row = lab["until"](answer, 5)
            delay = (time.time_ns() - sent)/1e6
            latest = [e["stdout"] for e in worker() if e.get("stdout","").startswith("Batch")]
            batch = int(latest[-1].split()[1]) if latest else None
            record("answer", row=row, last_batch=batch, pid=active(), delay_ms=delay)
            assert active() == pid and delay <= 5000 and not receipt["queued"]
            answers.append((batch, row["text"].lower()))
            if scroll and i==3:
                assert batch==22 and "batch 22" in row["text"].lower()
                (repo/".git/scroll").touch()
            if scroll and i==4:
                live=host.ask("/live?session="+session)
                item,=[v for v in live["items"] if v["status"]=="running" and v.get("tool")]
                output=item["tool"]["output"]
                record("after_scroll",pid=active(),call=item["tool"]["call_id"],output=output)
                assert active()==pid and output["tail"][-1]=="Diagnostic 99"
                assert all("Batch" not in line for line in output["tail"])
        lab["until"](lambda: not host.busy(), 85)
        watcher.drain(observe, start)
        calls = worker()
        tests = subprocess.run(["python3","-B","-m","unittest","-v"], cwd=repo,
                               text=True, capture_output=True)
        record("outcome", worker=calls, page=host.ask(path), checks=tests.stderr)
        assert not host.ask("/turn-queue?session="+session)["items"]
        assert all(e == "file_event" for e,_ in events)
        paths = {f["path"] for _,f in events}
        end, = [c for c in calls if "exited" in c]
        assert end["child"] == pid and end["exited"] == 1
        prompts = [c for c in calls if "role" in c]
        if scenario == "B-STATUS":
            assert not paths and len(prompts) == 1 and "FAILED (failures=4)" in tests.stderr
            assert [n for n,_ in answers] == [None, 8, 22, 22]
            assert "batch 22" in answers[-1][1] and "final result yet" in answers[-1][1]
            assert answers[-1][1] != answers[0][1]
            for n, text in answers:
                assert (f"batch {n}" in text if n else "batch" in text and "finish" in text), text
        else:
            assert paths == {"auth.py"} and "FAILED (failures=3)" in tests.stderr
            assert [p["role"] for p in prompts] == ["initial", "mixed"]
            assert prompts[1]["ns"] > end["ns"] and prompts[1]["active"].strip() == CASES[scenario][1][1]
            record("handoff", delay_ms=(prompts[1]["ns"]-sends[1])/1e6)
        record("verified", scenario=scenario, score=None)
    finally:
        if watcher:
            os.close(watcher.fd)
        host.stop()


if __name__ == "__main__":
    assert __debug__ and os.getuid() == 1000 and Path("/.dockerenv").exists()
    with tempfile.TemporaryDirectory(prefix="casual-sandbox-sequence-",dir="/var/tmp") as tmp:
        run(Path(tmp), "B-" + sys.argv[-1].split("-")[-1].upper())
