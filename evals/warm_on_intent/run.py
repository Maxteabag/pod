"""What a lane warmed while the user writes saves the message they then send, on the real tools and a Host of the
run's own (`server-rs/tools/turn-timings`, whose Host and measures it borrows). Invented text only.

python3 run.py BIN_DIR [ROUNDS] [TOOL,TOOL]     rows.jsonl, one row per turn
python3 run.py report                           medians and paired differences of rows.jsonl

A round is one turn of each arm on the same agent, in an order drawn anew, each from no lane: `cold` (Send alone, which
starts the lane as it does today), and `POST /agents/{session}/warm` 1 s and 3 s before Send (`lead1`, `lead3`).
"""
import importlib.machinery, importlib.util, json, random, re, statistics, sys, tempfile, threading, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROWS = HERE / "rows.jsonl"
loader = importlib.machinery.SourceFileLoader("turn_timings", str(HERE.parents[1] / "server-rs/tools/turn-timings"))
tt = importlib.util.module_from_spec(importlib.util.spec_from_loader("turn_timings", loader))
sys.dont_write_bytecode = True
loader.exec_module(tt)
TOOLS = {"claude": ("sonnet", "low", "cll"), "codex": ("gpt-6-luna", "low", "cxg"), "agy-acp": ("", "", "agy")}
ARMS = {"cold": None, "lead1": 1.0, "lead3": 3.0}
SHOWN = ("first_reply", "first_activity", "end_to_end")


def lane(host, agent, op):
    import socket
    path = host.root / "run" / f"{agent.agent_id}-{TOOLS[agent.backend][2]}.sock"
    if op == "gone":
        return not path.exists()
    try:
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(5); s.connect(str(path)); s.sendall(json.dumps({"op": op}).encode() + b"\n")
            return json.loads(s.makefile().readline() or "{}")
    except (OSError, ValueError):
        return {}


def retire(host, agent):
    until = time.monotonic() + 30
    while time.monotonic() < until:
        if lane(host, agent, "gone"):
            time.sleep(2.5)  # its tool ends after its socket
            return
        lane(host, agent, "retire"); time.sleep(.2)
    raise RuntimeError("the lane did not leave")


def one(host, agent, arm, n):
    retire(host, agent)
    lead, said = ARMS[arm], None
    if lead:
        began = time.monotonic()
        status, said = host.ask("POST", f"/agents/{agent.session}/warm")
        answered = time.monotonic() - began
        assert status == 200 and said["warming"], said
        time.sleep(max(0, lead - answered))
    found = tt.case_plain(agent, n)
    m, spool, sent = found["measures"], found["spool"], found["sent"]["t_send"]
    row = dict(tool=agent.backend, arm=arm, round=n, first_reply=tt.seconds(sent, spool.get("first_reply")),
               first_activity=m["first_activity"], end_to_end=m["end_to_end"], load=round(tt.load()["load1"], 1))
    if lead:
        row["warm_answer_ms"] = round(answered * 1000, 1)
    return row


def main(bins, rounds, tools):
    root = Path(tempfile.mkdtemp(prefix="turn-timings-", dir="/var/tmp"))
    host, out, lock = tt.Host(root, Path(bins).resolve()), open(ROWS, "a"), threading.Lock()
    failed = []

    def tool(name):
        try:
            model, effort, _ = TOOLS[name]
            agent = tt.make_agent(host, name, model, effort)
            sent = agent.send("Warm-up. Reply with exactly one word: ok")
            assert agent.wait_ended(sent["t_send"]), f"{name}: the first turn did not end"
            agent.wait_idle()
            for n in range(1, rounds + 1):
                for arm in random.sample(list(ARMS), len(ARMS)):
                    row = one(host, agent, arm, n)
                    with lock:
                        host.remember()
                        print(json.dumps(row), flush=True); out.write(json.dumps(row) + "\n"); out.flush()
        except Exception as error:
            failed.append(f"{name}: {type(error).__name__}: {error}")
    try:
        host.start()
        assert host.ask("GET", "/peers") == (200, []) or host.ask("GET", "/peers")[1] in ([], {"peers": []}), "it has peers"
        host.configure(dict(claude_chat_lane="true", codex_chat_lane="true", agy_acp_chat_lane="true",
                            codex_lane_idle_minutes=5))
        each = [threading.Thread(target=tool, args=(name,)) for name in tools]
        [t.start() for t in each]; [t.join() for t in each]
    finally:
        host.stop()
        print("logins:", tt.login_links(root), "settings:", tt.undo_mentions(root) + tt.drop_claude_sessions(root))
        if failed:
            print("FAILED", *failed, sep="\n"); print((root / "host.log").read_text()[-3000:])
        import shutil
        shutil.rmtree(root, ignore_errors=True)
    return bool(failed)


def report():
    rows = [json.loads(line) for line in open(ROWS)]
    for tool in TOOLS:
        at = {(r["round"], r["arm"]): r for r in rows if r["tool"] == tool}
        for arm in ARMS:
            some = [r for (_, a), r in at.items() if a == arm]
            if some:
                print(f"{tool:8} {arm:6} n={len(some)}", *(f"{k} {statistics.median(told):.2f}" for k in SHOWN if (told := [r[k] for r in some if r[k]])))
        for arm in ("lead1", "lead3"):
            for k in SHOWN:
                d = [at[n, arm][k] - r[k] for (n, a), r in at.items() if a == "cold" and (n, arm) in at and r[k] and at[n, arm][k]]
                if d:
                    boot = sorted(statistics.median(random.Random(i).choices(d, k=len(d))) for i in range(2000))
                    print(f"{tool:8} {arm} minus cold, {k}: median {statistics.median(d):+.2f} s (95% {boot[50]:+.2f} to {boot[1949]:+.2f}), faster in {sum(x < 0 for x in d)} of {len(d)}")
    warm = [r["warm_answer_ms"] for r in rows if "warm_answer_ms" in r]
    print(f"POST /warm answered in {statistics.median(warm):.1f} ms (most {max(warm):.1f})")


if __name__ == "__main__":
    if sys.argv[1] == "report":
        report()
    else:
        sys.exit(main(sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 10, sys.argv[3].split(",") if len(sys.argv) > 3 else list(TOOLS)))
