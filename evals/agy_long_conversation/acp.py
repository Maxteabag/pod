"""Drives `agy acp` on a profile of its own and measures it: tokens, time, and the memory and CPU of its cgroup."""
import json,os,subprocess,time,threading,queue,uuid,shutil,re
REAL=os.path.expanduser("~/.gemini")
ROOT=os.environ.get("AGY_EVAL_DIR","/var/tmp/agy-long-conversation")
def make_home(home):
    """An empty profile with the sign-in linked and settings copied, as the Host's own one-off homes."""
    os.makedirs(f"{home}/antigravity-cli/cache",exist_ok=True)
    for p in ("oauth_creds.json","google_accounts.json","antigravity-cli/antigravity-oauth-token","antigravity-cli/installation_id"):
        s=f"{REAL}/{p}"; d=f"{home}/{p}"
        if os.path.exists(s) and not os.path.lexists(d): os.symlink(s,d)
    json.dump({"model":"Gemini Helium (Medium)","trustedWorkspaces":["/var/tmp"]},open(f"{home}/antigravity-cli/settings.json","w"))
    s=f"{REAL}/antigravity-cli/cache/onboarding.json"
    if os.path.exists(s): shutil.copy(s,f"{home}/antigravity-cli/cache/onboarding.json")
def cg_stats(path):
    r={}
    try:
        r["peak_mb"]=int(open(path+"/memory.peak").read())/1e6
        st=dict(l.split() for l in open(path+"/memory.stat"))
        r["anon_mb"]=int(st["anon"])/1e6; r["file_mb"]=int(st["file"])/1e6
        cpu=dict(l.split() for l in open(path+"/cpu.stat")); r["cpu_s"]=int(cpu["usage_usec"])/1e6
    except (OSError,KeyError): pass
    return r
def run(home,prompts=(),session=None,env=None,cwd=ROOT+"/work",model=None,timeout=600,extra=()):
    os.makedirs(cwd,exist_ok=True)
    unit="agybench-"+uuid.uuid4().hex[:8]
    e=dict(os.environ,AGY_CLI_DISABLE_AUTO_UPDATE="1",AGY_ACP_FORCE_FILE_STORAGE="1",SSH_CONNECTION="127.0.0.1 0 127.0.0.1 0")
    for k in list(e):
        if k.startswith(("CLARP_","CLAUDE")): e.pop(k)
    e.update(env or {})
    t0=time.time()
    p=subprocess.Popen(["systemd-run","--user","--scope","--quiet","--collect",f"--unit={unit}","-p","MemoryAccounting=yes","-p","CPUAccounting=yes",
        "nice","-n","19","agy","acp","--disable-telemetry","--dangerously-skip-permissions","--gemini-dir",home,*extra],
        stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(ROOT+"/stderr.log","ab"),cwd=cwd,env=e,text=True)
    q=queue.Queue(); threading.Thread(target=lambda:([q.put((time.time(),l)) for l in p.stdout],q.put((time.time(),None))),daemon=True).start()
    cg=None; anon=[0.0]; stop=False
    uid=os.getuid(); cgp=f"/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/{unit}.scope"
    def sample():
        while not stop:
            anon[0]=max(anon[0],cg_stats(cgp).get("anon_mb",0)); time.sleep(.04)
    th=threading.Thread(target=sample,daemon=True); th.start()
    n=[0]; out={"unit":unit,"turns":[]}
    def call(method,params,on=None):
        n[0]+=1; i=n[0]
        p.stdin.write(json.dumps({"jsonrpc":"2.0","id":i,"method":method,"params":params})+"\n"); p.stdin.flush()
        end=time.time()+timeout
        while True:
            t,l=q.get(timeout=max(.1,end-time.time()))
            if l is None: raise RuntimeError(f"agy left during {method}")
            try: m=json.loads(l)
            except ValueError: continue
            if m.get("id")==i and "method" not in m:
                if "error" in m: raise RuntimeError(f"{method}: {json.dumps(m['error'])[:500]}")
                return m["result"]
            if "method" in m and "id" in m:
                opts=m["params"].get("options",[]); o=next((x for x in opts if x["kind"].startswith("allow")),None)
                p.stdin.write(json.dumps({"jsonrpc":"2.0","id":m["id"],"result":{"outcome":{"outcome":"selected","optionId":o["optionId"]} if o else {"outcome":"cancelled"}}})+"\n"); p.stdin.flush()
            elif on: on(t,m)
    try:
        call("initialize",{"protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":False,"writeTextFile":False},"terminal":False},"clientInfo":{"name":"bench","version":"1"}})
        out["init_ms"]=int((time.time()-t0)*1000); a=time.time()
        if session: call("session/resume",{"cwd":cwd,"mcpServers":[],"sessionId":session})
        else: session=call("session/new",{"cwd":cwd,"mcpServers":[]})["sessionId"]
        out["open_ms"]=int((time.time()-a)*1000); out["session"]=session
        out["after_open"]=cg_stats(cgp)
        if model: call("session/set_model",{"sessionId":session,"modelId":model})
        for text in prompts:
            a=time.time(); s={"text":"","tools":0,"ttft":None,"used":None}
            def on(t,m):
                u=m.get("params",{}).get("update",{}); k=u.get("sessionUpdate")
                if k in("agent_message_chunk","agent_thought_chunk","tool_call") and s["ttft"] is None: s["ttft"]=int((t-a)*1000)
                if k=="agent_message_chunk": s["text"]+=u["content"].get("text","")
                if k=="tool_call": s["tools"]+=1
                if k=="usage_update": s["used"]=u.get("used")
            blocks=text if isinstance(text,list) else [{"type":"text","text":text}]
            r=call("session/prompt",{"sessionId":session,"prompt":blocks},on)
            s["wall_ms"]=int((time.time()-a)*1000); s["usage"]=r.get("usage"); s["stop"]=r.get("stopReason"); out["turns"].append(s)
        time.sleep(.5)
    finally:
        out.update(cg_stats(cgp)); out["anon_peak_mb"]=anon[0]
        try: p.stdin.close(); p.wait(15)
        except Exception:
            p.kill(); subprocess.run(["systemctl","--user","stop",unit+".scope"],capture_output=True)
        stop=True; out["total_ms"]=int((time.time()-t0)*1000)
    return out
