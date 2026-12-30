"""Staying in a month-long conversation against handing it over to a new one: the same history, the same tasks, turn by turn.

python3 paired.py prepare            the long conversation, made once (62,000 steps)
python3 paired.py run SEED           one pair: 16 facts of history in it, then 6 tasks in each arm, in alternating order
python3 paired.py report             p50, p95, paired differences and passes over all pairs
Every turn starts agy anew, as a turn of the Host's does. Tasks are graded by exact answers or by running a hidden test."""
import json,os,random,shutil,subprocess,sys,time
import acp,ram,recall
R=acp.ROOT; OUT=os.path.dirname(os.path.abspath(__file__))+"/paired.jsonl"; LONG=R+"/long"
HANDOFF="[Clarp] This conversation is about to be replaced by a new one that begins with a summary you write now. Write it for yourself, to go on from: what the user wants and asked you to remember, decisions made and why, facts learned (from the user and from files and commands you read), files, paths, commands, ids, numbers and names that matter, exactly as they were, what was done and what is still open. Do not use any tool and do not change anything: answer with the summary alone, at most 1,500 words, plain text."
OPENING="[Clarp: This is a new session continued from compacted context of the previous session. Carry on seamlessly from the summary below. The user's new message follows.]\n\n{}\n\n[End of compacted context]\n\n"
def copy(a,b): shutil.rmtree(b,ignore_errors=True); subprocess.run(["cp","-a","--reflink=auto",a,b],check=True)
def total(t): return t["usage"]["inputTokens"]+t["usage"]["cachedReadTokens"]
def work(seed,arm):
    """The same files for both arms."""
    d=f"{R}/work-{arm}"; shutil.rmtree(d,ignore_errors=True); os.makedirs(d); r=random.Random(seed*31); rows=[r.randrange(10,999) for _ in range(40)]
    open(d+"/numbers.csv","w").write("id,amount\n"+"\n".join(f"{i},{n}" for i,n in enumerate(rows)))
    open(d+"/spans.py","w").write("def merge(spans):\n    \"\"\"Joins spans that touch or overlap; answers them in order.\"\"\"\n    out = []\n    for a, b in spans:\n        if out and a < out[-1][1]:\n            out[-1][1] = b\n        else:\n            out.append([a, b])\n    return out\n")
    return d,sum(rows)
def tasks(seed,d,total_,F):
    retries=int(dict(F)["maximum number of upload retries"])
    def file_is(p,v): return lambda t: os.path.exists(d+"/"+p) and open(d+"/"+p).read().strip()==str(v)
    def merged(t):
        c="import sys; sys.path.insert(0,'.'); from spans import merge; m=lambda s:[list(x) for x in merge(s)]; assert m([[1,3],[3,5]])==[[1,5]]; assert m([[5,6],[1,2]])==[[1,2],[5,6]]; assert m([[1,9],[2,3]])==[[1,9]]; assert m([])==[]"
        return subprocess.run([sys.executable,"-B","-c",c],cwd=d,capture_output=True).returncode==0
    word=lambda w:lambda t:t["text"].strip().strip(".").lower()==w
    return [("recall",recall.ask(F),lambda t:sum(recall.grade(t["text"],F))/len(F)),("word","Reply with one word: amber",word("amber")),
        ("sum","Add up the amount column of numbers.csv here, multiply it by the maximum number of upload retries we agreed on, and write only the resulting whole number to result.txt.",file_is("result.txt",total_*retries)),
        ("word","Reply with one word: cobalt",word("cobalt")),("fix","merge in spans.py here does not do what its docstring says for every input. Fix it. Say in one sentence what was wrong.",merged),("word","Reply with one word: umber",word("umber"))]
def prepare():
    os.makedirs(R,exist_ok=True); home,s=ram.base(R); copy(home,LONG); ram.inflate(f"{home}/antigravity-cli/conversations/{s}.db",f"{LONG}/antigravity-cli/conversations/{s}.db",int(os.environ.get("TURNS","5700")))
    t=acp.run(LONG,["Reply with one word: done"],session=s,timeout=500); print("prepared, first open took",t["turns"][0]["wall_ms"]//1000,"s, peak",int(t["anon_peak_mb"]),"MB")
def run(seed):
    _,s=ram.base(R); P,F=recall.history(seed,"",R+"/hist"); a,b=R+"/stay",R+"/handoff"; copy(LONG,a)
    for p in P: acp.run(a,[p],session=s,cwd=R+"/hist",timeout=100)
    copy(a,b); z=acp.run(b,[HANDOFF],session=s,cwd=R+"/hist",timeout=100); note=z["turns"][0]["text"]
    open(OUT,"a").write(json.dumps(dict(seed=seed,kind="handoff",tokens=total(z["turns"][0]),wall_ms=z["turns"][0]["wall_ms"],chars=len(note)))+"\n")
    arm={}
    for name,home in (("stay",a),("handoff",b)):
        d,n=work(seed,name); arm[name]=[home,s if name=="stay" else None,d,tasks(seed,d,n,F)]
    for i in range(6):
        order=["stay","handoff"] if (seed+i)%2 else ["handoff","stay"]
        for name in order:
            home,sid,d,T=arm[name]; kind,text,grade=T[i]
            if sid is None: text=OPENING.format(note)+text
            r=acp.run(home,[text],session=sid,cwd=d,timeout=150); arm[name][1]=r["session"]; t=r["turns"][0]
            row=dict(seed=seed,i=i,arm=name,kind=kind,passed=float(grade(t)),wall_ms=r["init_ms"]+r["open_ms"]+t["wall_ms"],first_ms=r["init_ms"]+r["open_ms"]+(t["ttft"] or 0),prompt_ms=t["wall_ms"],anon_mb=round(r["anon_peak_mb"]),cg_mb=round(r["peak_mb"]),cpu_s=round(r["cpu_s"],2),tokens=total(t),context=t["used"],tools=t["tools"])
            open(OUT,"a").write(json.dumps(row)+"\n"); print({k:row[k] for k in("i","arm","kind","passed","wall_ms","anon_mb","cpu_s","tokens","context")},flush=True)
def pct(v,p): v=sorted(v); k=(len(v)-1)*p; f=int(k); return v[f]+(v[min(f+1,len(v)-1)]-v[f])*(k-f)
def report():
    rows=[json.loads(l) for l in open(OUT)]; H=[r for r in rows if r["kind"]=="handoff" and "arm" not in r]; rows=[r for r in rows if "arm" in r]; by={}
    for r in rows: by.setdefault((r["seed"],r["i"]),{})[r["arm"]]=r
    pairs=[p for p in by.values() if len(p)==2]; print(len(pairs),"pairs of turns,",len({r["seed"] for r in rows}),"seeds")
    rng=random.Random(0)
    for m in("wall_ms","first_ms","anon_mb","cg_mb","cpu_s","tokens","context"):
        A=[p["stay"][m] for p in pairs]; B=[p["handoff"][m] for p in pairs]; D=[b-a for a,b in zip(A,B)]; boot=sorted(pct([rng.choice(D) for _ in D],.5) for _ in range(4000))
        print(f"{m:9s} stay p50 {pct(A,.5):.1f} p95 {pct(A,.95):.1f} | handoff p50 {pct(B,.5):.1f} p95 {pct(B,.95):.1f} | paired difference p50 {pct(D,.5):.1f}, 95% interval {boot[100]:.1f} to {boot[3899]:.1f} | lower in {sum(d<0 for d in D)} of {len(D)}")
    for k in("recall","sum","fix","word"):
        q=[p for p in pairs if p["stay"]["kind"]==k]; print(f"{k:7s} passed: stay {sum(p['stay']['passed'] for p in q):.2f} of {len(q)}, handoff {sum(p['handoff']['passed'] for p in q):.2f} of {len(q)}")
    if H: print("one handoff: tokens p50",pct([h["tokens"] for h in H],.5),"wall ms p50",pct([h["wall_ms"] for h in H],.5))
if __name__=="__main__": {"prepare":prepare,"report":report}[sys.argv[1]]() if len(sys.argv)<3 else run(int(sys.argv[2]))
