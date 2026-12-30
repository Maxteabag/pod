"""The real Host, before and after, on the same long chat. Invented text only.

python3 hostchat.py rotate|move SEED BEFORE_BIN AFTER_BIN
KB=N sets the size of each of 12 messages, FULLER=1 puts as many again between them.
rotate: an agy-acp chat, then `sessions/new` compacted; what is in the summary and known afterwards?
move:   a chat on the scripted tool, moved to agy-acp; is the user's new message answered, and what is known afterwards?
Both arms start from the same snapshot, in an order drawn from the seed. The grader sees an answer and the key, never the arm."""
import json,os,random,re,secrets,shutil,subprocess,sys,threading,time,urllib.request,urllib.error
import sqlite3
import acp,ram
import recall as qual
from pathlib import Path
ROOT=Path("/var/tmp/agy-host-chat"); REAL=Path.home()/".gemini"; AGY=os.path.realpath(shutil.which("agy"))
class Host:
    def __init__(self,bin_): self.bin=Path(bin_); self.token="eval"+secrets.token_hex(16)
    def __enter__(self):
        r=ROOT; h=r/"home"
        for p in("bin","data","run","work","config","home/.gemini/antigravity-cli/cache"): (r/p).mkdir(parents=True,exist_ok=True,mode=0o700)
        for n in("clarp-host","clarp-shim"): shutil.copy2(self.bin/n,r/"bin"/n)
        (h/".gemini/antigravity-cli/settings.json").write_text(json.dumps({"model":"Gemini Helium (Medium)","trustedWorkspaces":[str(r)]}))
        (r/"bin/agy").write_text(f"#!/bin/sh\nexport SSH_CONNECTION='127.0.0.1 0 127.0.0.1 0' AGY_ACP_FORCE_FILE_STORAGE=1\nexec {AGY} \"$@\"\n"); (r/"bin/agy").chmod(0o755)
        box=["bwrap","--die-with-parent","--unshare-pid","--unshare-ipc","--unshare-uts","--clearenv","--proc","/proc","--dev","/dev","--tmpfs","/tmp","--ro-bind","/usr","/usr","--ro-bind","/etc","/etc",
             "--ro-bind-try","/run/systemd/resolve","/run/systemd/resolve","--ro-bind",AGY,AGY,"--bind",str(r),str(r),"--chdir",str(r/"work")]
        for l in("bin","lib","lib64"): box+=["--symlink",f"usr/{l}",f"/{l}"]
        for f in("oauth_creds.json","google_accounts.json","antigravity-cli/antigravity-oauth-token","antigravity-cli/installation_id","antigravity-cli/cache/onboarding.json"):
            if (REAL/f).exists(): box+=["--ro-bind",os.path.realpath(REAL/f),str(h/".gemini"/f)]
        env={"PATH":f"{r}/bin:/usr/bin:/bin","HOME":str(h),"USER":"eval","LANG":"C.UTF-8","TMPDIR":"/tmp","CLARP_CONFIG_DIR":str(r/"config"),"CLARP_HOST_TOKEN":self.token,"CLARP_HEARTBEATS_DISABLED":"1","CLARP_VOICE_NAMES_WORKER":"0",
             "CLARP_MODULES_DISABLE":"stories,intentions,recordings,meetings","CLARP_AGY_PROGRAM":str(r/"bin/agy"),**{f"CLARP_{x}_PROGRAM":"/nonexistent" for x in("CLAUDE","CODEX","GROK","OPENCODE","MUSE")}}
        for k,v in env.items(): box+=["--setenv",k,v]
        self.said=[]; up=threading.Event()
        self.unit="agyhost-"+secrets.token_hex(4); uid=os.getuid(); self.cg=f"/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/{self.unit}.scope"
        self.p=subprocess.Popen(["systemd-run","--user","--scope","--quiet","--collect","--unit="+self.unit,"-p","MemoryAccounting=yes","nice","-n","19",*box,str(r/"bin/clarp-host"),"--data",str(r/"data"),"--run",str(r/"run"),"--cwd",str(r/"work"),"--listen","127.0.0.1:0","--shim",str(r/"bin/clarp-shim"),"--launcher","direct","--accounts","none","--config",str(r/"config"),"--name","agy-host-chat"],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.PIPE,text=True)
        def read():
            for l in self.p.stderr:
                self.said.append(l.rstrip())
                if l.startswith("clarp-host listens on "): self.at="http://"+l.split()[-1]; up.set()
            up.set()
        threading.Thread(target=read,daemon=True).start()
        if not up.wait(40) or not hasattr(self,"at"): raise RuntimeError("no Host: "+" / ".join(self.said[-8:]))
        return self
    def __exit__(self,*_):
        self.p.terminate()
        try: self.p.wait(15)
        except subprocess.TimeoutExpired: self.p.kill(); self.p.wait()
    def ask(self,m,path,body=None,timeout=200):
        q=urllib.request.Request(self.at+path,method=m,data=None if body is None else json.dumps(body).encode(),headers={"Authorization":f"Bearer {self.token}","Content-Type":"application/json"})
        try: return json.loads(urllib.request.urlopen(q,timeout=timeout).read() or b"{}")
        except urllib.error.HTTPError as e: raise RuntimeError(f"{m} {path}: {e.code} {e.read()[:300]}")
    def turns(self,s): return self.ask("GET",f"/log?session={s}&limit=60")["turns"]
    def say(self,s,text,within=100):
        """Sends and waits for the reply of this message."""
        mid=secrets.token_hex(8); n=len([t for t in self.turns(s) if t["role"]=="assistant"]); self.ask("POST","/send",{"session":s,"text":text,"client_msg_id":mid}); end=time.time()+within
        while time.time()<end:
            time.sleep(.4); row=next((a for a in self.ask("GET","/agents/snapshot")["agents"] if a["session"]==s),{})
            a=[t for t in self.turns(s) if t["role"]=="assistant"]
            if len(a)>n and row.get("latest_state") in("done","idle",None): return a[-1]["text"]
        raise RuntimeError("no reply: "+json.dumps([(t["role"],t["text"][-80:]) for t in self.turns(s)][-4:])+json.dumps({k:row.get(k) for k in("state","error","latest_state")})+" "+" / ".join(self.said[-5:]))
def spent():
    """Tokens in over every call of a model, as agy keeps them with each conversation."""
    n=0
    for f in (ROOT/"home/.gemini/antigravity-cli/conversations").glob("*.db"):
        for (d,) in sqlite3.connect(f"file:{f}?mode=ro",uri=True).execute("select data from gen_metadata"):
            for a,w,top in ram.parse(d):
                if a==1 and w==2:
                    for b,w2,use in ram.parse(top):
                        if b==4 and w2==2: n+=sum(v for c,w3,v in ram.parse(use) if w3==0 and c in(2,5))
    return n
def snap(to,frm): shutil.rmtree(to,ignore_errors=True); subprocess.run(["cp","-a","--reflink=auto",str(frm),str(to)],check=True)
def chat(seed,kb):
    F,_=qual.facts(seed); r=random.Random(seed); return F,[f"{qual.noise(r,kb)}\nRemember: the {q} is {a}.\nAnswer only: noted." for q,a in F]
def fuller(P,seed,kb):
    """As many messages again without a fact in them, one before each."""
    r=random.Random(seed+500); return [x for p in P for x in (f"{qual.noise(r,kb)}\nNothing to remember here. Answer only: noted.",p)]
def knows(text,F): return "".join("x" if a.lower() in text.lower() else "." for q,a in F)
if __name__=="__main__":
    mode,seed=sys.argv[1],int(sys.argv[2]); bins={"before":sys.argv[3],"after":sys.argv[4]}; only=sys.argv[5:] ; F,P=chat(seed,int(os.environ.get("KB","32")))
    if os.environ.get("FULLER"): P=fuller(P,seed,int(os.environ.get("KB","32")))
    keep=ROOT.with_name(f"{ROOT.name}-kept")
    shutil.rmtree(ROOT,ignore_errors=True); t=time.time()
    with Host(bins["before"]) as h:
        s=h.ask("POST","/agents",{"name":f"Vakt {seed}","backend":"agy-acp" if mode=="rotate" else "scripted","test":True})["session"]
        for p in P: h.say(s,p)
    snap(keep,ROOT); print("chat made in %.0f s,"%(time.time()-t),sum(len(p.encode()) for p in P)//1000,"KB",flush=True)
    arms=["before","after"]; random.Random(seed*7).shuffle(arms)
    for arm in only or arms:
        shutil.rmtree(ROOT); snap(ROOT,keep); out=dict(mode=mode,seed=seed,arm=arm,kb=sum(len(p.encode()) for p in P)//1000)
        with Host(bins[arm]) as h:
            t=time.time()
            try:
                if mode=="rotate":
                    z=h.ask("POST",f"/agents/{s}/sessions/new",{"mode":"compacted"}); out["rotate_s"]=round(time.time()-t,1); out["in_summary"]=knows(z["compacted_summary"],F)
                    a=h.say(s,qual.ask(F)); g=[c=="x" for c in knows(a,F)]; out["answered"]=knows(a,F); out["newest6"]=sum(g[6:]); out["oldest6"]=sum(g[:6])
                else:
                    rid=secrets.token_hex(6); x=h.ask("POST","/agent-transit",{"session":s,"backend":"agy-acp","model":"","request_id":rid})["transit_id"]
                    while (w:=h.ask("GET",f"/agent-transit?session={s}&transit_id={x}"))["phase"] not in("done","failed"): time.sleep(.3)
                    out["phase"],out["carried"]=w["phase"],w.get("carried"); word="WORD-"+secrets.token_hex(3)
                    t=time.time(); a=h.say(s,f"New task: reply with the code {word} and, after it, the {F[-1][0]}."); out["first_turn_s"]=round(time.time()-t,1); out["new_message_answered"]=word in a; out["newest_fact"]=F[-1][1].lower() in a.lower(); k=knows(h.say(s,qual.ask(F)),F); out["then_knows"]=k; out["of_12"]=k.count("x")
            except RuntimeError as e: out["error"]=str(e)[:300]
            c=acp.cg_stats(h.cg); out["cg_mb"]=round(c.get("peak_mb",0)); out["cpu_s"]=round(c.get("cpu_s",0),2); out["tokens"]=spent()
        print(json.dumps(out),flush=True); open(Path(__file__).with_name("host_chat.jsonl"),"a").write(json.dumps(out)+"\n")
    shutil.rmtree(keep,ignore_errors=True)
