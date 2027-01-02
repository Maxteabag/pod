"""Run only under a disposable GitHub runner user with its own systemd manager."""
import contextlib
import hashlib
import http.client
import json
import os
from pathlib import Path
import secrets
import subprocess
import time

home = Path.home()
assert os.environ.get("TRIAL_ONLY") == "pulse-5127820eb7"
assert home.name.startswith("trialpulse") and home.parent == Path("/home")
assert home.stat().st_uid == os.getuid()
assert Path(os.environ["XDG_RUNTIME_DIR"]) == Path("/run/user") / str(os.getuid())
timer = "pulse-briefing-refresh.timer"
service = "pulse-briefing-refresh.service"
units = home / ".config/systemd/user"
units.mkdir(parents=True, exist_ok=True)
for name in (timer, service):
    assert not (units/name).exists()
count = home / "timer-calls"
program = home / "pulse-count"
program.write_text("#!/bin/sh\necho tick >> \"$HOME/timer-calls\"\n")
program.chmod(0o700)
(units/service).write_text(f"""[Unit]
Description=Trial briefing counter
[Service]
Type=oneshot
ExecStart={program}
""")
(units/timer).write_text("""[Unit]
Description=Trial briefing clock
[Timer]
OnActiveSec=1s
OnUnitActiveSec=2s
AccuracySec=100ms
[Install]
WantedBy=timers.target
""")
def ticks():
    return len(count.read_text().splitlines()) if count.exists() else 0

def wait(label, predicate):
    until = time.monotonic() + 40
    while not predicate():
        if time.monotonic() >= until:
            raise RuntimeError("Timed out: " + label)
        time.sleep(0.2)

def system(*words, check=True):
    return subprocess.run(["systemctl","--user", *words], text=True, capture_output=True, check=check)

def mode(active):
    for command in ("is-active","is-enabled"):
        state = system(command, timer, check=False)
        assert state.stdout.strip() == (("active" if active else "inactive") if command=="is-active" else ("enabled" if active else "disabled")), (command, state)

def hash_files():
    return [hashlib.sha256((units/name).read_bytes()).hexdigest() for name in [service,timer]]

def call(method,path,data=None):
    assert host.poll() is None
    conn = http.client.HTTPConnection("127.0.0.1",port,timeout=15)
    conn.request(method,path,None if data is None else json.dumps(data),{"Authorization":"Bearer "+token,"Content-Type":"application/json"})
    res=conn.getresponse()
    result=json.loads(res.read())
    assert res.status==200,(res.status,path,result)
    conn.close()
    return result

def get(path):
    return call("GET",path)
def post(path,data):
    return call("POST",path,data)

reader=home/"reader"
reader.write_text("""#!/usr/bin/env python3
from pathlib import Path
import json, sys, time
root = Path(__file__).parent
data=json.load(sys.stdin)
(root/'review-started').touch()
while (root/'waiting').is_file():
    time.sleep(.05)
answer={"notebook":"[]","schedule":[],"cancel":[]}
print(json.dumps({"type":"item.completed","item":{"id":"answer","type":"agent_message","text":json.dumps(answer)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":80,"output_tokens":12}}))
""")
reader.chmod(0o700)
for folder in ["data","work","run","tmp"]:
    (home/folder).mkdir(exist_ok=True)
token=secrets.token_hex(32)
env=dict(HOME=str(home),PATH="/usr/bin:/bin",LANG="C.UTF-8",TZ="UTC",XDG_RUNTIME_DIR=os.environ["XDG_RUNTIME_DIR"],DBUS_SESSION_BUS_ADDRESS=os.environ["DBUS_SESSION_BUS_ADDRESS"],CLARP_HOST_TOKEN=token,CLARP_CODEX_PROGRAM=str(reader),CLARP_CLAUDE_PROGRAM=str(reader),TMPDIR=str(home/"tmp"))
args=[str(home/"clarp-host"),"--data",str(home/"data"),"--run",str(home/"run"),"--cwd",str(home/"work"),"--listen","127.0.0.1:0","--network-down-file",str(home/"offline"),"--lane-limits-default","fixed","--no-lane-pressure","--launcher","direct","--shim",str(home/"clarp-shim")]
system("daemon-reload")
baseline=hash_files()
system("enable","--now",timer)
wait("original running",lambda:ticks()>=2)
mode(True)
with (home/"host.log").open("w") as log, contextlib.ExitStack() as stack:
    host=subprocess.Popen(args,env=env,cwd=home,stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=log)
    stack.callback(host.wait)
    stack.callback(host.kill)
    wait("listen",lambda:"clarp-host listens on 127.0.0.1:" in (home/"host.log").read_text())
    port=int(next(row.rsplit(":",1)[1] for row in (home/"host.log").read_text().splitlines() if row.startswith("clarp-host listens on 127.0.0.1:")))
    assert get("/peers")==[]
    page="/dashboards/pulse-briefing"
    prior={"kind":"native","title":"Original","spec":{"blocks":[{"type":"hero","title":"Previous briefing"}]}}
    call("PUT",page,prior)
    post("/agents",{"session":"paused-studio","name":"Studio","backend":"claude"})
    post("/janitors",{"session":"paused-studio","template_id":"scheduled-prompt","attachments":[{"attachment_id":"trial","trigger_id":"schedule","config":{"cron":"* * * * *","timezone":"UTC"}}],"options":{"instructions":"Check the studio.","max_interval_seconds":120}})
    def still_paused():
        assert get("/janitors/paused-studio")["janitor"]["enabled"] is False
        assert not get("/janitors/paused-studio/runs")["runs"]
    still_paused()
    p=post("/plugins/preview",{"own_folder":"pulse"})
    row=post("/plugins/install",{"digest":p["digest"],"revision":0,"own_dashboard":True})
    assert row["enabled"] is False
    path="/plugins/pod.pulse"
    row=call("PATCH",path+"/settings",{"revision":row["revision"],"backend":"codex","interval_seconds":5})
    (home/"waiting").touch()
    post(path+"/enable",{"revision":row["revision"]})
    wait("reader held",lambda:(home/"review-started").exists())
    assert get(page)["title"]=="Original"
    mode(True)
    before=ticks()
    wait("prior still firing",lambda:ticks()>before)
    print("PULSE_TRIAL prior timer enabled, active and firing until first publication",ticks(),flush=True)
    (home/"waiting").unlink()
    wait("takeover",lambda:"All caught up" in str(get(page)))
    mode(False)
    still_paused()
    time.sleep(.5)
    after=ticks()
    wait("second publication",lambda:len(get("/functions/pod.pulse")["janitors"][0]["run_log"])>=2)
    assert ticks()==after
    print("PULSE_TRIAL previous timer disabled and inactive across two plugin reviews",after,flush=True)
    row=get("/functions/pod.pulse")
    post(path+"/disable",{"revision":row["revision"]})
    mode(False)
    still_paused()
    row=get("/functions/pod.pulse")
    result=call("DELETE",path+"?keep_data=false&revision="+str(row["revision"]))
    assert result["timer_restored"] is True,result
    assert get(page)["spec"]==prior["spec"]
    mode(True)
    wait("restored timer fires twice",lambda:ticks()>=after+2)
    assert hash_files()==baseline
    still_paused()
    print("PULSE_TRIAL restored original page and timer, both unit files identical, two fresh firings, old janitor paused",ticks(),flush=True)
system("disable","--now",timer)
