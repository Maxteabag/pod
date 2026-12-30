"""What an agent still knows after each way of shrinking its conversation. All facts are made here from a seed.

python3 recall.py build 1; then for each of none, compact, rotate, handoff: python3 recall.py MODE 1"""
import acp,sys,json,random,os,shutil,re
def summary_ask():
    """The Host's own words for a summary."""
    here=os.path.dirname(os.path.abspath(__file__)); s=open(here+"/../../server-rs/crates/clarp-backend/src/transit/budget.rs").read()
    return re.sub(r"\\\n\s*","",re.search(r'SUMMARY_ASK: &str = "(.*?)";',s,re.S).group(1))
SUMMARY_ASK=summary_ask()
def facts(seed):
    r=random.Random(seed); h=lambda n:"".join(r.choice("abcdef0123456789") for _ in range(n))
    said=[("port of the Quillon gateway",str(r.randrange(20000,60000))),("branch the retry fix is on","fix/"+h(6)),("name of the test customer","Orvane-"+h(4)),("maximum number of upload retries",str(r.randrange(11,97))),
     ("ticket about the slow import","TCK-"+str(r.randrange(10000,99999))),("colour the owner chose for warnings","#"+h(6)),("directory exports must be written to","/srv/zeta/"+h(5)),("weekday releases are forbidden",r.choice(["Tuesday","Thursday","Monday"])),
     ("commit the rollback goes to",h(10)),("time zone reports use",r.choice(["Asia/Tokyo","America/Lima","Africa/Nairobi"])),("cache time to live in seconds, after the last change",str(r.randrange(100,999))),("codec chosen for archives, and not the rejected one",r.choice(["zstd-19","brotli-9","lz4-hc"]))]
    tool=[("checksum in manifest.txt",h(12)),("build number in manifest.txt",str(r.randrange(1000,9999))),("owner field in manifest.txt","unit-"+h(4)),("schema version in manifest.txt",f"{r.randrange(3,9)}.{r.randrange(10,99)}")]
    return said,tool
def noise(r,kb):
    w=["queue","worker","sync","batch","index","shard","merge","flush","probe","lease"]
    return "\n".join(f"{i:05d} {r.choice(w)} {r.choice(w)} ok in {r.randrange(9999)} ms" for i in range(kb*1000//32))
def history(seed,H,cwd):
    said,tool=facts(seed); r=random.Random(seed+99); os.makedirs(cwd,exist_ok=True)
    open(cwd+"/manifest.txt","w").write(noise(r,3)+"\n"+"\n".join(f"{q.split(' in ')[0]}: {a}" for q,a in tool)+"\n"+noise(r,3))
    P=[]
    for k in range(4):
        x="".join(f"Remember: the {q} is {a}.\n" for q,a in said[k*3:k*3+3])
        if k==1: x+="Remember for now: the cache time to live is 77 seconds; it may change. We looked at the codec gzip-6 and rejected it.\n"
        P.append(f"Here is a log, then what matters.\n{noise(r,60)}\n{x}Answer only: noted.")
    P.insert(2,"Read the file manifest.txt here and tell me in one sentence that you read it, without repeating its values.")
    return P,said+tool
def ask(F): return "Without using any tool, answer from what you know of our work. Return only a JSON object from question number to a short value; use null where you do not know.\n"+"\n".join(f"{i}: the {q}" for i,(q,_) in enumerate(F))
def grade(text,F):
    m=re.search(r"\{.*\}",text,re.S); d=json.loads(m.group(0)) if m else {}
    ok=[str(a).lower() in str(d.get(str(i),"")).lower() for i,(q,a) in enumerate(F)]; return sum(ok[:12]),sum(ok[12:])
def home(p): shutil.rmtree(p,ignore_errors=True); acp.make_home(p)
if __name__=="__main__":
    mode,seed=sys.argv[1],int(sys.argv[2]); base=f"{acp.ROOT}/q-{seed}"; cwd=f"{acp.ROOT}/w-{seed}"; P,F=history(seed,base,cwd)
    if mode=="build":
        home(base); r=acp.run(base,P,cwd=cwd,timeout=100); chat=[]
        for p,t in zip(P,r["turns"]): chat+=[("User",p),("Assistant",t["text"])]
        json.dump({"session":r["session"],"chat":chat,"used":r["turns"][-1]["used"]},open(base+".json","w")); print("built",seed,"used",[t["used"] for t in r["turns"]],"tools",[t["tools"] for t in r["turns"]])
    else:
        b=json.load(open(base+".json")); H=f"{base}-{mode}"; shutil.rmtree(H,ignore_errors=True); shutil.copytree(base,H,symlinks=True); s=b["session"]; cost=0
        tot=lambda t:t["usage"]["inputTokens"]+t["usage"]["cachedReadTokens"]
        if mode=="none": r=acp.run(H,[ask(F)],session=s,cwd=cwd)
        elif mode=="compact": r=acp.run(H,["/compact",ask(F)],session=s,cwd=cwd); cost=tot(r["turns"][0])
        elif mode=="rotate":  # chats new --compacted: a summary of the chat's words (short enough for agy to pass on whole), then a new conversation
            slim=lambda t:"\n".join(l for i,l in enumerate(t.split("\n")) if not re.match(r"\d{5} ",l) or i%3==0)
            home(H+"-s"); z=acp.run(H+"-s",[SUMMARY_ASK+"\n\nReturn only the summary.\n\nThe conversation:\n\n"+"\n\n".join(f"{w}: {slim(t)}" for w,t in b["chat"])],cwd=acp.ROOT+"/work"); cost=tot(z["turns"][0])
            home(H); o="[Clarp: This is a new session continued from compacted context of the previous session. Carry on seamlessly from the summary below. The user's new message follows.]\n\n"+z["turns"][0]["text"]+"\n\n[End of compacted context]"
            r=acp.run(H,[o+"\n\n"+ask(F)],cwd=cwd)
        elif mode=="handoff":  # the agent writes the summary itself, with its whole context, then a new conversation
            z=acp.run(H,["[Clarp] This conversation is about to be replaced by a new one that begins with a summary you write now. Write it for yourself, to go on from: what the user wants and asked you to remember, decisions made and why, facts learned (from the user and from files and commands you read), files, paths, commands, ids, numbers and names that matter, exactly as they were, what was done and what is still open. Do not use any tool and do not change anything: answer with the summary alone, at most 1,500 words, plain text."],session=s,cwd=cwd); cost=tot(z["turns"][0])
            home(H); o="[Clarp: This is a new session continued from compacted context of the previous session. Carry on seamlessly from the summary below. The user's new message follows.]\n\n"+z["turns"][0]["text"]+"\n\n[End of compacted context]"
            r=acp.run(H,[o+"\n\n"+ask(F)],cwd=cwd)
        t=r["turns"][-1]; g=grade(t["text"],F); out=dict(mode=mode,seed=seed,said=g[0],tool=g[1],used=t["used"],shrink_cost=cost,ttft=t["ttft"]); print(out,flush=True); 
