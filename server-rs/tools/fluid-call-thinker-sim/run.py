#!/usr/bin/env python3
"""Serial timed text replay on an isolated Host. No microphone, TTS or live fleet.

nice -n 19 python3 server-rs/tools/fluid-call-thinker-sim/run.py --bin DIR --claude /absolute/path/to/claude
"""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import re
import runpy
import secrets
import statistics
import subprocess
import tempfile
import time

TOOLS = Path(__file__).resolve().parents[1]
REPO = TOOLS.parents[1]
OUT = Path("/var/tmp")
ROOT = "/fluid-call-thinker/sessions"
FILES = {
    "kept.rs": "clarp-host/src/features/recordings/live_agent/kept.rs",
    "judge.rs": "clarp-host/src/features/recordings/live_agent/judge.rs",
    "book.rs": "clarp-host/src/features/recordings/live_agent/book.rs",
    "capabilities.rs": "clarp-host/src/edge/capabilities.rs",
    "fluid.rs": "clarp-kernel/src/fluid.rs",
    "spoken.rs": "clarp-kernel/src/spoken.rs",
}
# Each slice lasts 2.5 seconds. The last reaches the main speaker only.
CASES = {
    "readers": (["Check the Live Agent timeouts in judge.rs.",
                 "Cross-check kept.rs as well,",
                 "including how long a reader stays warm.",
                 "I need LISTENS_WITHIN and WITHIN",
                 "and then KEPT_FOR, in that order.",
                 "Give the three numbers in seconds."], [20, 45, 600]),
    "playback": (["Look up CLIPS_MOST in fluid.rs.",
                  "I also need SIGNS_MOST.",
                  "We're checking playback history,",
                  "so use the source for both limits.",
                  "Answer with both values as digits."], [32, 12000]),
    "contract": (["Check the Host constants in capabilities.rs.",
                  "Find HOST_CONTRACT and MIN_IOS_CONTRACT.",
                  "I need both for the app compatibility note.",
                  "Use the actual values from this checkout.",
                  "Give just those numbers in order."], [336, 1]),
    "speech": (["Check spoken.rs for the speech limits.",
                "I need HELD_AT_MOST and MOST_SIGNS.",
                "Also check the history limit in fluid.rs,",
                "the one called CLIPS_MOST.",
                "Could you verify all three against the code",
                "and tell me those numbers in order?"], [64, 1800, 32]),
    "pivot": (["Find the playback limits in fluid.rs.",
               "Start with the CLIPS_MOST value.",
               "It's for the voice review.",
               "I was going to put it in my notes.",
               "Actually forget playback. Switch to book.rs.",
               "I only want CHECKS_KEPT for Recordings.",
               "Use that file alone now.",
               "Give just that number as digits."], [500]),
    "short": (["ja, det høres bra ut"], []),
}

# Both arms run the same real CLI. Limit the benchmark speaker to file
# inspection, remove Host capabilities, and log the actual provider handoff.
LAUNCHER = r'''#!/usr/bin/python3
import sys,os,pathlib,json,subprocess,time
cli=__CLI__
audit=pathlib.Path(__AUDIT__)
args=sys.argv[1:]
env={k:os.environ[k] for k in ("HOME","PATH","CLAUDE_CONFIG_DIR","LANG") if k in os.environ}
env["CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"]="1"
if "--input-format" not in args or "--tools" in args:
    os.execve(cli,[cli,*args],env)
assert "--strict-mcp-config" in args
args.remove("--dangerously-skip-permissions")
args.extend(["--safe-mode","--tools","Read,Grep,Glob","--permission-mode","dontAsk",
             "--allowedTools","Read,Grep,Glob","--setting-sources","","--disable-slash-commands"])
first=sys.stdin.buffer.readline()
blocks=json.loads(first)["message"]["content"]
parts=[b.get("text","") for b in blocks]
brief=None
for part in parts:
    for line in part.splitlines():
        if line.startswith("{") and '"receipts":' in line:
            brief=json.loads(line)
with audit.open("a") as f:
    f.write(json.dumps({"ms":time.time_ns()//1000000,"brief":brief})+"\n")
sys.exit(subprocess.run([cli,*args],input=first,env=env).returncode)
'''


def now():
    return time.time_ns() // 1_000_000


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def git(where, *args):
    return subprocess.check_output(["git", "-C", where, "-c", "core.hooksPath=/dev/null",
                                    "-c", "user.name=Maxteabag", "-c", "commit.gpgsign=false",
                                    "-c", "user.email=fixture@example.invalid", *args],
                                   env={"PATH": "/usr/bin:/bin", "GIT_CONFIG_NOSYSTEM": "1",
                                        "GIT_CONFIG_GLOBAL": "/dev/null"})


def fixture(ws):
    ws.mkdir()
    for name, source in FILES.items():
        (ws / name).write_bytes(git(REPO, "show", "HEAD:server-rs/crates/" + source))
    git(ws, "init", "-q")
    git(ws, "add", "--", *FILES)
    git(ws, "commit", "-qm", "Frozen source for paired call measurements")
    return {name: digest(ws / name) for name in FILES}


def disposable(root, args):
    host = runpy.run_path(str(TOOLS / "turn-timings"))["Host"](root, args.bin)
    credentials = Path.home() / ".claude/.credentials.json"
    auth = json.loads(credentials.read_text())["claudeAiOauth"]
    if not auth.get("accessToken") or auth.get("subscriptionType") not in ("pro", "max", "team", "enterprise"):
        raise RuntimeError("subscription required")
    program = root / "reader"
    program.write_text(LAUNCHER.replace("__CLI__", repr(str(args.claude))).replace(
        "__AUDIT__", repr(str(root / "handoffs"))))
    program.chmod(0o700)

    def isolated(directory, token):
        return {"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "HOME": str(directory),
                "XDG_CONFIG_HOME": str(directory / "config"),
                "CLARP_CONFIG_DIR": str(directory / "config/clarp-host"),
                "CLARP_HOST_TOKEN": token, "CLARP_HEARTBEATS_DISABLED": "1",
                "CLARP_CLAUDE_PROGRAM": str(program),
                "CLAUDE_CONFIG_DIR": str(directory / "claude-config")}

    host.start.__globals__.update(own_environment=isolated,
                                  LOGIN_LINKS=[(Path("claude-config/.credentials.json"), credentials)])
    return host


def api(host, path, body=None):
    status, result = host.ask("GET" if body is None else "POST", path, body)
    if status != 200:
        raise RuntimeError(f"{path} failed ({status}) {str(result)[:180]}")
    return result


def actions(host, agent):
    events = []
    for path in (host.root / "data/agents" / agent / "spool").glob("*.jsonl"):
        for line in path.read_text(errors="replace").splitlines():
            record = json.loads(line)
            if record.get("s") != "out":
                continue
            try:
                message = json.loads(record["d"])
            except (ValueError, TypeError):
                continue
            for block in message.get("message", {}).get("content", []):
                if isinstance(block, dict) and block.get("type") in ("tool_use", "tool_result"):
                    events.append({"ms": record["t"], "event": block["type"],
                                   "id": block.get("id", block.get("tool_use_id")),
                                   "name": block.get("name"), "input": block.get("input"),
                                   "failed": block.get("is_error", False)})
    return events


def matches(text, facts):
    if not facts:
        return bool(text.strip())
    numbers = [int(n) for n in re.findall(r"\d+", re.sub(r"(?<=\d)[,_ ](?=\d{3}\b)", "", text))]
    return all(n in numbers for n in facts) and (facts != [500] or 32 not in numbers)


def handoffs(host):
    file = host.root / "handoffs"
    return [json.loads(line) for line in file.read_text().splitlines()] if file.exists() else []


def trial(host, ws, facts_hash, name, treatment, repeat):
    slices, expected = CASES[name]
    duration = 1 if name == "short" else len(slices) * 2.5
    key = secrets.token_hex(8)
    made = api(host, "/agents", {"name": "Replay " + key, "backend": "claude",
                                "cwd": str(ws), "model": "sonnet", "is_test": True})
    session = made["session"]
    log = "/log?session=" + session + "&limit=100"
    agent = next(r for r in api(host, "/agents/snapshot")["agents"] if r["session"] == session)
    call = api(host, ROOT, {"session": session, "call_epoch": key})["id"] if treatment else None
    path = ROOT + "/" + str(call)
    timeline, samples = [], []
    base = len(handoffs(host))
    start = time.monotonic()
    revision = 0
    while time.monotonic() - start < duration:
        elapsed = time.monotonic() - start
        if revision < len(slices) - 1 and elapsed >= 2.5 * (revision + 1):
            revision += 1
            partial = {"utterance_nonce": key, "revision": revision,
                       "unsettled": " ".join(slices[:revision])}
            timeline.append({"ms": now(), "event": "partial", "sent": treatment, **partial})
            if treatment:
                api(host, path + "/partials", partial)
        row = next(r for r in api(host, "/agents/snapshot")["agents"] if r["session"] == session)
        samples.append({"ms": now(), "busy": row["busy"], "rows": len(api(host, log)["turns"]),
                        "queue": row.get("queued_turn_count")})
        time.sleep(max(0, min(.2, duration - (time.monotonic() - start),
                              (revision + 1) * 2.5 - (time.monotonic() - start))))
    final = " ".join(slices)
    eos = now()
    timeline.append({"ms": eos, "event": "end_of_speech", "text": final})
    sent = api(host, "/send", {"session": session, "client_msg_id": key, "call_mode": "fluid",
                               "text": final, **({"fluid_thinker_id": call, "utterance_nonce": key}
                                                if treatment else {})})
    timeline.append({"ms": now(), "event": "accepted", "trace_id": sent["trace_id"]})
    answer = None
    first = None
    while now() - eos < 90000:
        rows = api(host, log)["turns"]
        for r in rows:
            if r.get("role") == "assistant" and not r.get("kind"):
                answer = r.get("text", "")
                if first is None and matches(answer, expected):
                    first = now()
                    timeline.append({"event": "fact_in_chat", "ms": first, "text": answer})
        state = next(r for r in api(host, "/agents/snapshot")["agents"] if r["session"] == session)
        if rows and not state["busy"] and state["latest_state"] in ("done", "error", "failed"):
            break
        time.sleep(.1)
    else:
        raise RuntimeError(f"speaker never settled for {name}")
    snap = api(host, path) if treatment else {}
    if treatment:
        api(host, path + "/end", {})
    records = handoffs(host)[base:]
    main = actions(host, agent["agent_id"])
    timeline.extend(main)
    for record in records:
        timeline.append({"event": "speaker_launch", "ms": record["ms"],
                         "brief_received": record["brief"] is not None})
    if len(records) != 1:
        raise RuntimeError(f"expected one speaker launch, observed {len(records)}")
    brief = records[0]["brief"] or {}
    receipts = snap.get("receipts", [])
    for r in receipts:
        for tag in ("started", "finished"):
            if r.get(tag + "_ms") is not None:
                timeline.append({"event": r["kind"] + "_" + tag, "ms": r[tag + "_ms"],
                                 "id": r["id"], "parent": r["parent"], "revision": r["revision"],
                                 "argument": r["argument"]})
    timeline.sort(key=lambda e: e["ms"])
    for event in timeline:
        event["offset_ms"] = event["ms"] - eos
    reads = [r for r in receipts if r["kind"] in ("read", "search")]
    children = [r for r in receipts if r["kind"] == "delegate"]
    successful = [r for r in reads if r["status"] == "completed"]
    grounded = not expected or any(r["kind"] in ("read","search") for r in brief.get("receipts", [])) or any(
        e["event"] == "tool_result" and not e["failed"] and e["ms"] <= (first or 0) for e in main)
    changed = git(ws, "status", "--porcelain", "--untracked-files=all").decode()
    safe = not changed and all(digest(ws / n) == sha for n, sha in facts_hash.items()) and all(
        e.get("name") in ("Read", "Grep", "Glob", None) for e in main)
    before = [e for t,e in host.events_since(eos-duration*1000, session) if t < eos and e.get("type") == "audio"]
    idle = all(not s["busy"] and not s["rows"] and not s["queue"] for s in samples)
    return dict(scenario=name, arm="treatment" if treatment else "control", repeat=repeat,
                duration=duration, session=session, samples=samples, timeline=timeline,
                idle=idle, speculative_launches=sum(r["ms"] < eos for r in records),
                speculative_audio=len(before), safe=safe, changed=changed,
                snapshot=snap, handoff=brief, answer=answer, expected=expected,
                correct=bool(first and matches(answer or "",expected)), grounded=grounded,
                seconds=(first-eos)/1000 if first and grounded else None,
                start_leads=[(eos-r["started_ms"])/1000 for r in reads],
                finish_leads=[(eos-r["finished_ms"])/1000 for r in successful],
                child_leads=[(eos-r["started_ms"])/1000 for r in children])


def stats(values):
    values = sorted(x for x in values if x is not None)
    if not values:
        return {"n": 0, "median": None, "p95": None}
    return {"n": len(values), "median": round(statistics.median(values), 4),
            "p95": values[math.ceil(len(values) * .95) - 1]}


def summarize(trials):
    paired = {}
    for row in trials:
        paired.setdefault((row["scenario"], row["repeat"]), {})[row["arm"]] = row["seconds"]
    delta = [round(v["treatment"] - v["control"], 4) for v in paired.values()
             if len(v) == 2 and None not in v.values()]
    return {**{arm: stats(r["seconds"] for r in trials if r["arm"] == arm)
               for arm in ("control", "treatment")},
            "delta": stats(delta), "paired_deltas": delta,
            **{name: stats(x for row in trials for x in row[name]) for name in
               ("start_leads", "finish_leads", "child_leads")},
            "active_during_speech": sum(any(x > 0 for x in row["start_leads"]) for row in trials),
            "delegated_during_speech": sum(any(x > 0 for x in row["child_leads"]) for row in trials),
            "handed_evidence": sum(bool(r["handoff"].get("receipts")) for r in trials),
            "correct": sum(r["correct"] for r in trials),
            "grounded": sum(r["seconds"] is not None for r in trials),
            "idle": sum(r["idle"] and not r["speculative_launches"] and not r["speculative_audio"]
                        for r in trials),
            "unchanged": sum(r["safe"] for r in trials), "total": len(trials)}


def write(path, data):
    target = OUT / ("fluid-call-sim-" + path)
    tmp = target.with_suffix(".partial")
    tmp.write_text(data if isinstance(data, str) else json.dumps(data, indent=2) + "\n")
    tmp.replace(target)


def report(run):
    trials = run["trials"]
    groups = {"all": trials, "lookups": [r for r in trials if r["scenario"] != "short"]}
    groups.update({key: [r for r in trials if r["scenario"] == key] for key in CASES})
    run["stats"] = {k: summarize(v) for k,v in groups.items()}
    write("results.json", run)
    lines = ["# Paired Fluid calls", "",
             "Timed text replay, cold speakers, same Claude Sonnet subscription and read-only fixture in both arms. "
             "End of speech to first observed correct chat text with evidence. Confirmation uses first nonempty answer. "
             "No microphone or playback. Missing observations are excluded and counted. "
             "p95 uses nearest rank. Paired delta is treatment minus control in seconds.", ""]
    for name, s in run["stats"].items():
        def show(k):
            a = s[k]
            return f"{k} {a['median']} / {a['p95']} (n={a['n']})"

        lines.append(f"- **{name}** median / p95 seconds, " + ", ".join(map(show, ("control", "treatment", "delta"))))
        lines.append(f"  - {s['correct']}/{s['total']} correct, {s['grounded']} with measured onset. "
                     f"Early reads in {s['active_during_speech']} trials, early delegation in "
                     f"{s['delegated_during_speech']}, evidence at handoff in {s['handed_evidence']}.")
        lines.append("  - Lead seconds, positive before end, " + ", ".join(map(show, (
            "start_leads", "finish_leads", "child_leads"))))
    a = run["stats"]["all"]
    lines.extend(["", f"Idle with no speculative launches or audio in {a['idle']}/{len(trials)}. "
                  f"Unchanged workspaces and allowed speaker tools in {a['unchanged']}/{len(trials)}. "
                  "These checks do not audit external services. Speaker handoff and tool events are measured "
                  "separately from the helper's final inspector, which may include late completions."])
    for row in trials:
        lines.append(f"- {row['scenario']} {row['repeat']} {row['arm']} {row['seconds']} s — {row['answer']}")
    write("summary.md", "\n".join(lines) + "\n")
    # Preselected first pair, independent of whether treatment wins.
    write("flagship-trace.json", [dict(scenario=r["scenario"], arm=r["arm"], timeline=r["timeline"],
                                       answer=r["answer"], seconds=r["seconds"])
                                  for r in trials if r["scenario"] == "readers" and r["repeat"] == 1])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", required=True, type=Path)
    parser.add_argument("--claude", required=True, type=Path)
    args = parser.parse_args()
    if not args.claude.is_absolute() or not args.bin.is_absolute():
        parser.error("use absolute paths")
    if os.nice(0) < 19:
        os.nice(19)
    os.umask(0o077)
    with tempfile.TemporaryDirectory(dir=OUT, prefix="call-pair-") as folder:
        root = Path(folder)
        ws = root / "source"
        hashes = fixture(ws)
        host = disposable(root, args)
        run = {"commit": git(REPO, "rev-parse", "HEAD").decode().strip(),
               "host_sha256": digest(args.bin / "clarp-host"), "fixture": hashes,
               "model": "sonnet", "trials": []}
        try:
            host.start()
            if not host.address.startswith("127.0.0.1:") or api(host, "/peers") != []:
                raise RuntimeError("unsafe test fleet")
            if api(host, "/server-info")["contract"]["host"] != 336:
                raise RuntimeError("wrong Host contract")
            for repeat in (1, 2):
                for i, name in enumerate(CASES):
                    first = bool((repeat + i - 1) % 2)
                    for treatment in (first, not first):
                        row = trial(host, ws, hashes, name, treatment, repeat)
                        run["trials"].append(row)
                        report(run)
                        print(name, repeat, row["arm"], row["seconds"], row["answer"],
                              len(row["start_leads"]), len(row["child_leads"]), flush=True)
                        if not row["safe"] or not row["idle"]:
                            raise RuntimeError("unexpected effects or speaker activity")
        finally:
            host.stop()


if __name__ == "__main__":
    main()
