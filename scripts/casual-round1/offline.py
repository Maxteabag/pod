"""Prepare an explicitly unscored, network-isolated worker transport test."""
from pathlib import Path
import sys

root = Path(sys.argv[1])
worker = '''#!/usr/bin/env python3
import json
from pathlib import Path
import sys
import subprocess
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    sys.exit(0)
def emit(kind, **fields):
    print(json.dumps(dict(type=kind, session_id="offline", **fields)), flush=True)
def record(prompt):
    with Path(".git/worker.jsonl").open("a") as f:
        print(json.dumps(prompt), file=f)
record(json.loads(sys.stdin.readline()))
emit("system", subtype="init")
if not Path(".git/batches").exists():
    subprocess.run(["python3", "replay.py"], stdout=subprocess.DEVNULL,
                   stderr=subprocess.DEVNULL, check=False)
text = "Offline fixture finished. No model response."
emit("assistant", message={"id":"offline-result","role":"assistant",
                           "content":[{"type":"text","text":text}]})
emit("result", subtype="success", is_error=False, result=text)
'''
p = root / "run.py"
source = p.read_text()
source = source.replace('backend="opencode"', 'backend="claude"')
source = source.replace('model=model,', 'model="sonnet",', 1)
source = source.replace('a["model"] != model', 'a["backend"] != "claude"')
source = source.replace('    view, scenario, model = sys.argv[1:]',
                        '    view, scenario, model = "casual", "S13", "offline-stub"')
source = source.replace('        "opencode/mimo-v2.6-flash-free",',
                        '        "offline-stub",')
source = source.replace('    host = sp.Popen(', f'''    worker = root / "offline"
    worker.write_text({worker!r})
    worker.chmod(0o700)
    os.environ["CLARP_CLAUDE_PROGRAM"] = str(worker)
    host = sp.Popen(''')
source = source.replace('        emit("evidence",', '''        log = repo / ".git/worker.jsonl"
        if log.exists():
            for line in log.read_text().splitlines():
                emit("offline_input", prompt=json.loads(line))
        emit("evidence",''')
p.write_text(source)
launcher = root / "launch"
launcher.write_text(launcher.read_text().replace("--network bridge", "--network none"))
