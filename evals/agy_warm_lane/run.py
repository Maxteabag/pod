"""One real Host, two agents on the real agy: what a kept process saves the agent that is named, and that the other
one keeps none. Invented text only.

python3 run.py BIN_DIR [CYCLES] [TURNS]     cold / warm / warm / cold blocks on one chat, then a switch to a new chat
python3 run.py report                       p50 and p95 of rows.jsonl
"""
import json, os, random, re, statistics, sys, time
from pathlib import Path
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "agy_long_conversation"))
import acp, host_chat
host_chat.ROOT = Path("/var/tmp/agy-warm-lane")
ROWS = HERE / "rows.jsonl"


def processes(host):
    """Every process of the Host's cgroup: its agent (by the environment it was given), memory and command."""
    found = []
    for pid in open(host.cg + "/cgroup.procs").read().split():
        try:
            env = dict(e.split("=", 1) for e in open(f"/proc/{pid}/environ").read().split("\0") if "=" in e)
            mem = dict(re.findall(r"^(\w+):\s+(\d+) kB", open(f"/proc/{pid}/smaps_rollup").read(), re.M))
            cmd = open(f"/proc/{pid}/cmdline").read().replace("\0", " ").strip()
        except OSError:
            continue
        found.append(dict(pid=int(pid), agent=env.get("CLARP_SESSION"), cmd=cmd,
                          rss=int(mem["Rss"]) / 1024, pss=int(mem["Pss"]) / 1024))
    return found


def of(host, agent):
    return [p for p in processes(host) if p["agent"] == agent]


def cpu(host):
    return acp.cg_stats(host.cg)["cpu_s"]


def turn(host, agent, text, within=100):
    before, began = cpu(host), time.time()
    trace = host.ask("POST", "/send", {"session": agent, "text": text, "client_msg_id": os.urandom(8).hex()})["trace_id"]
    peak, looked = 0, 0
    while time.time() < began + within:
        time.sleep(.05)
        rows = host.ask("GET", f"/log?session={agent}&limit=6")["turns"]
        said = [r["text"] for r in rows if r["role"] == "assistant" and r.get("trace_id") == trace]
        if said:
            row = next(a for a in host.ask("GET", "/agents/snapshot")["agents"] if a["session"] == agent)
            if row.get("busy") is False:
                wall = time.time() - began
                time.sleep(.4)   # a per-turn process is on its way out
                return dict(wall_s=round(wall, 3), cpu_s=round(cpu(host) - before, 3), peak_rss_mb=round(peak), said=said[-1])
        if time.time() - looked > .25:
            looked = time.time()
            peak = max(peak, sum(p["rss"] for p in of(host, agent)))
    raise RuntimeError("no reply: " + " / ".join(host.said[-5:]))


def task(n, word):
    """A task and what its answer must hold: sums, a tool call, and a word from the chat's first message."""
    a, b = random.Random(n).sample(range(12, 99), 2)
    return [(f"What is {a} times {b}? Reply with the number only.", str(a * b)),
            (f"Run the shell command `expr {a} + {b}` and reply with its output only.", str(a + b)),
            ("What was the code word I gave you first? Reply with the word only.", word)][n % 3]


def main(bins, cycles, turns):
    import shutil
    shutil.rmtree(host_chat.ROOT, ignore_errors=True)
    out = open(ROWS, "a")
    with host_chat.Host(bins) as host:
        config = host_chat.ROOT / "config/config.toml"
        A, B = (host.ask("POST", "/agents", {"name": n, "backend": "agy-acp", "test": True})["session"] for n in ("Alpha", "Beta"))
        for agent in (A, B):
            turn(host, agent, "The code word is marzipan. Reply only: noted.")
        a = cpu(host); time.sleep(3); print("idle Host CPU s/s", round((cpu(host) - a) / 3, 4), flush=True)
        n = 0
        for block, arm in enumerate(["cold", "warm", "warm", "cold"] * cycles):
            config.write_text(f'agy_acp_chat_lane_agents = ["{A}"]\n' if arm == "warm" else "")
            for i in range(turns + 1):
                who, agent = ("listed", A) if i < turns else ("unlisted", B)
                text, key = task(n, "marzipan"); n += 1
                kept = [p["pid"] for p in of(host, agent) if "agy-lane" in p["cmd"]]
                row = turn(host, agent, text)
                idle = of(host, agent)
                row.update(arm=arm, agent=who, block=block, turn=i, reused=bool(kept) and kept == [p["pid"] for p in idle if "agy-lane" in p["cmd"]],
                           passed=key in row.pop("said").lower().replace(",", ""), idle_processes=len(idle),
                           idle_rss_mb=round(sum(p["rss"] for p in idle)), idle_pss_mb=round(sum(p["pss"] for p in idle)))
                print(json.dumps(row), flush=True); out.write(json.dumps(row) + "\n")
        # The switch to a new chat, with the old one's process kept.
        config.write_text(f'agy_acp_chat_lane_agents = ["{A}"]\n')
        turn(host, A, "Reply only: ready.")
        old, sessions = {p["pid"] for p in of(host, A)}, lambda: host.ask("GET", f"/agents/{A}/sessions")["active"]["backend_session"]
        before = sessions(); began = time.time()
        host.ask("POST", f"/agents/{A}/sessions/new", {"mode": "compacted"})
        took, left = time.time() - began, {p["pid"] for p in of(host, A)}
        recalled = "marzipan" in turn(host, A, "What was the code word? Reply with the word only.")["said"].lower()
        fresh = {p["pid"] for p in of(host, A)}
        again = turn(host, A, "What is 6 times 7? Reply with the number only.")
        row = dict(rotation=True, seconds=round(took, 1), old_processes=len(old), left_after_switch=len(left),
                   new_conversation=sessions() != before, recalled=recalled, new_processes=len(fresh), none_of_the_old=not fresh & old,
                   reused_after=fresh == {p["pid"] for p in of(host, A)}, passed="42" in again["said"],
                   lanes_told=host.ask("GET", "/lane-settings")["live"]["tools"]["agy-acp"]["lanes"])
        print(json.dumps(row), flush=True); out.write(json.dumps(row) + "\n")
    shutil.rmtree(host_chat.ROOT, ignore_errors=True)


def report():
    rows = [json.loads(line) for line in open(ROWS)]
    turns = [r for r in rows if "arm" in r]
    p = lambda xs, q: sorted(xs)[min(len(xs) - 1, int(q * len(xs)))]
    for who in ("listed", "unlisted"):
        for name, pick in (("cold", lambda r: r["arm"] == "cold"), ("warm", lambda r: r["arm"] == "warm"),
                           ("warm, reused", lambda r: r["arm"] == "warm" and r["reused"])):
            some = [r for r in turns if r["agent"] == who and pick(r)]
            if some:
                print(f"{who}, {name}: n={len(some)} passed={sum(r['passed'] for r in some)}", *(
                    f"{k} {statistics.median(r[k] for r in some):.2f}/{p([r[k] for r in some], .95):.2f}" for k in
                    ("wall_s", "cpu_s", "peak_rss_mb", "idle_rss_mb", "idle_pss_mb")), "idle processes", max(r["idle_processes"] for r in some))
    # The same block position and turn in the cold and warm halves of each pair of blocks.
    at = {(r["block"], r["turn"]): r for r in turns if r["agent"] == "listed"}
    for k in ("wall_s", "cpu_s"):
        d = [at[b + 1 if b % 4 == 0 else b - 1, t][k] - r[k] for (b, t), r in at.items() if r["arm"] == "cold"]
        boot = sorted(statistics.median(random.Random(i).choices(d, k=len(d))) for i in range(2000))
        print(f"warm minus cold, {k}: median {statistics.median(d):.2f} (95% {boot[50]:.2f} to {boot[1949]:.2f}), pairs {len(d)}")
    print(*(r for r in rows if r.get("rotation")), sep="\n")


if __name__ == "__main__":
    report() if sys.argv[1] == "report" else main(sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 2, int(sys.argv[3]) if len(sys.argv) > 3 else 5)
