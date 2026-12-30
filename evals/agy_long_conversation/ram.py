"""What a month-old conversation costs agy in memory, CPU and time. All data is made here.

python3 ram.py [turns]     5700 turns have the shape measured on a real one (62,000 steps, 104 compactions)."""
import os,random,shutil,sqlite3,sys,uuid
import acp
def rv(b,i):
    r=s=0
    while True:
        x=b[i]; i+=1; r|=(x&127)<<s; s+=7
        if x<128: return r,i
        if s>70: raise ValueError
def parse(b):
    i=0; out=[]
    while i<len(b):
        k,i=rv(b,i); f,w=k>>3,k&7
        if f==0 or f>100000: raise ValueError
        if w==0: v,i=rv(b,i)
        elif w==1: v=b[i:i+8]; i+=8
        elif w==5: v=b[i:i+4]; i+=4
        elif w==2:
            n,i=rv(b,i)
            if i+n>len(b): raise ValueError
            v=b[i:i+n]; i+=n
        else: raise ValueError
        if i>len(b): raise ValueError
        out.append((f,w,v))
    return out
def vi(n):
    o=bytearray()
    while True:
        b=n&127; n>>=7
        if n: o.append(b|128)
        else: o.append(b); return bytes(o)
def enc(fs):
    o=bytearray()
    for f,w,v in fs:
        o+=vi(f<<3|w)
        if w==0:o+=vi(v)
        elif w==2:o+=vi(len(v))+v
        else:o+=v
    return bytes(o)
def setp(b,path,val):
    fs=parse(b); f=path[0]
    return enc([(g,w,(val(v) if len(path)==1 else setp(v,path[1:],val)) if g==f else v) for g,w,v in fs])
def edges(n,rng):
    # as long as the real record at that point: step=conversation@step|conversation
    s=[]; L=0
    while L<n:
        e=f"{len(s)*9}={uuid.UUID(int=rng.getrandbits(128))}@{len(s)}|{uuid.UUID(int=rng.getrandbits(128))}," if len(s)%40==39 else f"{len(s)*9}=,"
        s.append(e); L+=len(e)
    return "".join(s)[:n].encode()
def inflate(src,dst,turns,edge_kb=42,exe=True,gen=True,out_kb=3.4,ckpt_every=55):
    for x in("","-wal","-shm"):
        if os.path.exists(dst+x): os.remove(dst+x)
    a=sqlite3.connect(f"file:{src}?mode=ro",uri=True); c=sqlite3.connect(dst); a.backup(c)
    c.execute("pragma synchronous=off"); c.execute("pragma journal_mode=off"); rng=random.Random(1)
    S=c.execute("select * from steps order by idx").fetchall(); G=c.execute("select idx,data,size from gen_metadata order by idx").fetchall(); E=c.execute("select idx,data from executor_metadata order by idx").fetchall()
    cols=[r[1] for r in c.execute("pragma table_info(steps)")]; p=cols.index("step_payload"); q=",".join("?"*len(cols))
    words=["alpha","bravo","delta","kilo","lima","oscar","tango","zulu"]
    pads=[(" ".join(rng.choice(words)+str(rng.randrange(9999)) for _ in range(int(out_kb*1000/9)))).encode() for _ in range(16)]
    P4=[setp(S[4][p],[140,2,1],lambda v,x=x:v+x) for x in pads]
    kinds=[s[1] for s in S[:11]]
    if kinds!=[14,15,14,15,132,15,14,15,14,101,23]: raise SystemExit(f"the base conversation has another shape in this agy: {kinds}")
    c.execute("delete from steps"); n=0; prev=0; nc=0; rows=[]
    def add(t,pay=None):
        nonlocal n
        s=list(S[t]); s[0]=n; 
        if pay is not None: s[p]=pay
        rows.append(s); n+=1
    def ck():
        nonlocal prev,nc
        nc+=1; b=setp(setp(S[10][p],[30,11],lambda v:prev),[30,12],lambda v:n); prev=n; add(10,b)
    for t in range(turns):
        add(2)
        for k in range(4): add(3); add(4,P4[(t+k)%16])
        add(5); 
        if t%9: add(9)
        if t%ckpt_every==ckpt_every-1: ck()
    ck()
    for t in range(11,len(S)): add(t)
    c.executemany(f"insert into steps values({q})",rows)
    ng=turns*4; ed=edges(edge_kb*1000+100,rng); start=int(ng*.24)
    if gen:
        c.execute("delete from gen_metadata"); base=[parse(r[1]) for r in G]
        def g(i,j):
            fs=base[j]; size=G[j][2]
            if edge_kb and i>start:
                x=enc([(20,2,enc([(1,2,b"inbound_edges"),(2,2,ed[:int(edge_kb*1000*(i-start)/max(1,ng-start))])]))])
                fs=[(f,w,v+x if f==1 else v) for f,w,v in fs]
            d=enc(fs); return (i,d,len(d) if size else size)
        c.executemany("insert into gen_metadata(idx,data,size) values(?,?,?)",(g(i,1+i%3) for i in range(ng)))
        c.executemany("insert into gen_metadata(idx,data,size) values(?,?,?)",(g(ng+j,j) for j in range(len(G))))
    if exe:
        c.execute("delete from executor_metadata")
        c.executemany("insert into executor_metadata(idx,data) values(?,?)",((i,E[i%5][1]*2) for i in range(turns)))
        c.executemany("insert into executor_metadata(idx,data) values(?,?)",((turns+r[0],r[1]) for r in E))
    c.commit(); print(c.execute("select step_type,count(*) from steps group by 1").fetchall(),"ckpts",nc); c.execute("pragma journal_mode=wal"); c.close()

def base(root):
    """A real small conversation with one compaction in it: the rows that are multiplied."""
    home=root+"/base"
    if not os.path.isdir(home):
        acp.make_home(home)
        r=acp.run(home,["Reply with exactly: ready","Run the shell command `echo synthetic-42` and tell me its output in one short sentence.",
            "Thanks. Reply in one short sentence."])
        r=acp.run(home,["/compact","Run `echo synthetic-77` and tell me the output in one short sentence.","Reply with one word: done"],session=r["session"])
        open(home+"/session","w").write(r["session"])
    return home,open(home+"/session").read()
if __name__=="__main__":
    turns=int(sys.argv[1]) if len(sys.argv)>1 else 5700
    os.makedirs(acp.ROOT,exist_ok=True); home,session=base(acp.ROOT)
    for name,kw in (("small",None),("long",{}),("long, no inbound_edges",{"edge_kb":0})):
        h=acp.ROOT+"/ram"; shutil.rmtree(h,ignore_errors=True); shutil.copytree(home,h,symlinks=True); db=f"{h}/antigravity-cli/conversations/{session}.db"
        if kw is not None:
            inflate(f"{home}/antigravity-cli/conversations/{session}.db",db,turns,**kw)
            acp.run(h,["Reply with one word: done"],session=session)   # the first open rewrites old steps once
        for _ in range(2):
            r=acp.run(h,["Reply with one word: done"],session=session); t=r["turns"][0]
            print(f"{name}: db {os.path.getsize(db)//10**6} MB, context {t['used']} tokens, anon peak {r['anon_peak_mb']:.0f} MB, cpu {r['cpu_s']:.2f} s, first word {t['ttft']} ms",flush=True)
