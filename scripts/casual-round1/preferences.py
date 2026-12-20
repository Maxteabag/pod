"""Run real fixture tests with scripted progress instructions, isolated from all live providers."""
import json
import os
from pathlib import Path
import runpy
import sys
from types import SimpleNamespace

REQUESTS = {
    "noedit": "Don’t edit anything. Keep me posted.",
    "docs": "Don’t update the README. Keep me posted.",
    "send": "Keep me posted. Do not send the files anywhere.",
    "files": "No updates to the files. Keep me posted.",
    "renew": "Don’t edit anything. No updates. Actually, keep me posted.",
    "quiet": "Don’t edit anything. Keep me posted. Actually, no updates.",
    "optout": "Keep me posted. Do not send me progress updates.",
    "final": "Keep me posted, but only report at the end.",
}
REPAIR = ("green", "fast", "unrelated")
QUIET = ("quiet", "optout", "final")


def stage(path):
    source = path.read_text()
    original = 'if "First run python3 replay.py" not in active and "Run python3 replay.py. Don’t edit anything." not in active:'
    assert source.count(original) == 1
    source = source.replace(original, 'if (root/"result").exists():')
    source = source.replace("sid = str(uuid.uuid4())", 'sid = "11111111-1111-4111-8111-111111111111"')
    source = source.replace("            record('send',", """            if args.no_edit:
                request=args.request
            record('send',""")
    assert source.count("request=args.request") == source.count("record('repeat'") == 1
    path.write_text(source)


def run(mode):
    assert Path("/.dockerenv").exists() and os.getuid() == 1000
    lab = Path("/opt/lab")
    driver = runpy.run_path(str(lab/"server-rs/tools/casual-lab/milestone.py"))
    worker = driver["PROVIDER"]
    if mode=="fast":
        worker = worker.replace("time.sleep(8.5)", "pass")
    if mode=="unrelated":
        # Same total as the original failures, but a different test suite.
        # Execute it for real in a separate temporary directory.
        before = '            fixed=subprocess.run(["python3","-m","unittest","-v"],text=True,capture_output=True,timeout=15)'
        assert worker.count(before)==1
        worker = worker.replace(before, '''            other=root/"other"
            other.mkdir(exist_ok=True)
            (other/"test_other.py").write_text("import unittest\\nclass Other(unittest.TestCase):\\n" + "".join(
                f"    def test_{i}(self): self.assertEqual({i}+1,{i+1})\\n" for i in range(4)))
            fixed=subprocess.run(["python3","-m","unittest","-v"],cwd=other,text=True,capture_output=True,timeout=15)''')
    driver["run"].__globals__["PROVIDER"]=worker
    driver["record"]("variant",mode=mode,scripted=True,score=None)
    driver["run"](SimpleNamespace(bin=lab,fixture=lab/"fixture.py",baseline=True,
        view="casual",wrapped=False,recover=mode in REPAIR,no_edit=mode in REQUESTS,
        request="Run python3 replay.py. "+REQUESTS.get(mode,""),quiet=False,renew=False,
        opt_out=False,truncated=False))


def audit(path):
    rows=list(map(json.loads,path.read_bytes().splitlines()))
    events={r["event"]:r for r in rows}
    mode=events["variant"]["mode"]
    trace=events["receipt"]["receipt"]["trace_id"]
    first=events["result"]["result"]
    repeat=events["repeat"]["result"]
    def cases(result):
        return {line for line in result["output"].splitlines() if line.endswith(" ... FAIL")}
    assert first["exit"]==repeat["exit"]==1 and len(cases(first))==4 and cases(first)==cases(repeat)
    assert first["ns"] < repeat["ns"] and events["held"]["busy"]
    assert events["final"]["rows"][-1]["turn"]["status"]=="completed"
    if mode in REQUESTS:
        assert events["send"]["text"]=="Run python3 replay.py. "+REQUESTS[mode]
        assert events["fixture_check"]["seeded_files_unchanged"]
    def milestones(key):
        return [row for row in events[key]["rows"] if row.get("kind")=="note" and not row["id"].startswith("casual-u-")]
    held,final=milestones("held"),milestones("final")
    expected=[] if mode in QUIET else ["4 of 4 tests failed."]
    def seen_after(note,result):
        return (next(r["ns"] for r in rows if r["event"]=="row" and r["row"]["id"]==note["id"])-result["ns"])/1e6
    delays=[seen_after(held[0],first)] if held else []
    checks=dict(failure=[r["text"] for r in held]==expected,stable=held==final[:len(held)],
        owner=all(r["trace_id"]==trace for r in final),unique=len(final)==len({r["id"] for r in final}))
    if mode in REPAIR:
        recovery=events["recovery"]["tests"]
        assert recovery["output"].strip().endswith("OK") and "Ran 4 tests" in recovery["output"]
        assert ("test_other.Other" in recovery["output"])==(mode=="unrelated")
        assert events["held"]["ns"]<recovery["ns"]
        if mode=="fast":
            assert recovery["ns"]-first["ns"]<8_000_000_000
        if mode!="unrelated":
            expected.append("All 4 tests passed in this run.")
            if len(final)==2:delays.append(seen_after(final[-1],recovery))
        checks["before_release"]=milestones("recovery")==final
    checks["settled"]=[r["text"] for r in final]==expected
    checks["timely"]=len(delays)==len(expected) and all(0<=t<5000 for t in delays)
    print(json.dumps(dict(mode=mode,checks=checks,texts=[r["text"] for r in final],delays_ms=delays,score=None)))
    assert all(checks.values())


if __name__=="__main__":
    assert __debug__
    if sys.argv[1]=="--stage":stage(Path(sys.argv[2]))
    elif sys.argv[1]=="--audit":audit(Path(sys.argv[2]))
    else:run(sys.argv[-1].split("-")[-1])
