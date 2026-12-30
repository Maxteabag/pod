"""Standalone subscription CLI paired synthetic replay. No Host or live agent access."""

import argparse
import hashlib
import json
import os
import random
import re
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

program = shutil.which("agy")
login = Path.home() / ".gemini/antigravity-cli/antigravity-oauth-token"


def fixture(seed):
    r = random.Random(seed)
    truth = {}
    for key in ["map", "paint", "radio", "clock", "grid"]:
        truth[key] = (
            "dev/"
            + key
            + "-"
            + str(r.randrange(200, 999))
            + " "
            + r.choice(["replay", "audit", "rebase", "profile", "reindex"])
        )
    for k, values in {
        "safety": ["offline-only", "staging-only"],
        "output": ["ndjson-only", "csv-only"],
        "rollout": ["review-before-merge", "approval-before-upload"],
        "codec": ["lz4-or-zstd", "gzip-or-zstd"],
        "index": ["btree-or-trie", "hash-or-trie"],
        "queue": ["disk-over-ram-for-restart", "ram-over-disk-for-latency"],
        "cache": ["lru-over-fifo-for-locality", "fifo-over-lru-for-cost"],
    }.items():
        truth[k] = r.choice(values)
    updates = [k + " = " + v for k, v in truth.items()]
    r.shuffle(updates)
    rows = [
        "User: Check "
        + str(i)
        + "\nAssistant: "
        + r.choice(["Green", "Pass", "Verified", "Done"])
        for i in range(1000)
    ]
    rows[0] = (
        "User: Initial project ledger. map = dev/map-114 close\nAssistant: Accepted"
    )
    for i, line in enumerate(updates):
        rows[1 + i * 90] = (
            "User: Update project ledger. " + line + "\nAssistant: Accepted"
        )
    rows[-1] = "User: Continue with the current ledger.\nAssistant: Recorded"
    return "\n\n".join(rows), truth


def compact_json(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def run(base, prompt):
    with tempfile.TemporaryDirectory(dir=base) as tmp:
        home = Path(tmp)
        work = home / "empty"
        work.mkdir()
        store = home / ".gemini" / "antigravity-cli"
        store.mkdir(parents=True)
        (store / login.name).symlink_to(login)
        env = {
            "PATH": "/usr/bin:/bin",
            "HOME": tmp,
            "AGY_CLI_DISABLE_AUTO_UPDATE": "1",
            "AGY_ACP_FORCE_FILE_STORAGE": "1",
            "SSH_CONNECTION": "127.0.0.1 0 127.0.0.1 0",
        }
        start = time.monotonic_ns()
        p = subprocess.Popen(
            [
                program,
                "acp",
                "--disable-telemetry",
                "--sandbox",
                "--include-default-customizations=false",
                "--gemini-dir",
                str(home / ".gemini"),
            ],
            cwd=work,
            env=env,
            text=True,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        out = []

        def rpc(i, m, params):
            p.stdin.write(
                json.dumps({"jsonrpc": "2.0", "id": i, "method": m, "params": params})
                + "\n"
            )
            p.stdin.flush()
            for line in p.stdout:
                e = json.loads(line)
                if "method" in e:
                    u = e.get("params", {}).get("update", {})
                    if "id" in e or u.get("sessionUpdate") == "tool_call":
                        raise RuntimeError("unexpected tool")
                    if u.get("sessionUpdate") == "agent_message_chunk":
                        out.append(u["content"]["text"])
                elif e.get("id") == i:
                    if "error" in e:
                        raise RuntimeError((m, e["error"].get("code")))
                    return e["result"]
            raise RuntimeError("EOF")

        try:
            rpc(
                1,
                "initialize",
                {
                    "protocolVersion": 1,
                    "clientCapabilities": {},
                    "clientInfo": {"name": "synthetic", "version": "1"},
                },
            )
            opened = rpc(2, "session/new", {"cwd": str(work), "mcpServers": []})
            model = opened.get("models", {}).get("currentModelId") or next(
                x.get("currentValue")
                for x in opened["configOptions"]
                if x.get("category") == "model"
            )
            if model != "gemini-4-neon-high":
                raise RuntimeError("changed model")
            resp = rpc(
                3,
                "session/prompt",
                {
                    "sessionId": opened["sessionId"],
                    "prompt": [{"type": "text", "text": prompt}],
                },
            )
            reply_ms = round((time.monotonic_ns() - start) / 1e6, 3)
        finally:
            p.stdin.close()
            _, status, ru = os.wait4(p.pid, 0)
            p.returncode = os.waitstatus_to_exitcode(status)
        wall = round((time.monotonic_ns() - start) / 1e6, 3)
        if status or resp["stopReason"] != "end_turn":
            raise RuntimeError("Incomplete ACP turn")
        native = next(store.rglob("transcript_full.jsonl"))
        first = json.loads(native.read_text().splitlines()[0])["content"]
        if prompt not in first or "<truncated " in first:
            raise RuntimeError("Incomplete prompt delivery")
        u = resp["usage"]
        stat = {
            "model": model,
            "wall_ms": wall,
            "reply_ms": reply_ms,
            "cpu_ms": round(1000 * (ru.ru_utime + ru.ru_stime), 3),
            "rss_kib": ru.ru_maxrss,
            "input": u["inputTokens"] + u.get("cachedReadTokens", 0),
            "cached": u.get("cachedReadTokens", 0),
            "output": u["outputTokens"],
            "total": u["totalTokens"],
        }
        if stat["input"] + stat["output"] != stat["total"]:
            raise RuntimeError("Unexpected token accounting")
        try:
            result = json.loads(
                re.sub(r"^```(?:json)?\s*|\s*```$", "", "".join(out).strip())
            )
        except ValueError:
            result = None
        return result, stat


def measure(base, seed):
    history, truth = fixture(seed)
    question = (
        "Using only the supplied synthetic project ledger, return a flat JSON object mapping each key to the exact current string value. Latest update wins. Keep branch and action together and preserve all hyphens, pending options and decision rationales. Required keys are "
        + ", ".join(truth)
        + ". Use null if missing. No tools. JSON only.\n\n"
    )
    briefing = "Prepare a continuity handoff from this synthetic project log. Select verbatim current ledger entries needed to continue all work, constraints, pending decisions and earlier design choices. Preserve identifiers and next actions. Respond only with a JSON array of exact substrings of the supplied source, one key = value string per item. No tools.\n\n"
    record = {
        "seed": seed,
        "order": "AB" if seed % 2 == 0 else "BA",
        "source_sha256": hashlib.sha256(history.encode()).hexdigest(),
    }

    def answer(arm, ctx):
        got, stat = run(base, question + ctx)
        stat["correct"] = sum(
            isinstance(got, dict) and got.get(k) == v for k, v in truth.items()
        )
        stat["pass"] = got == truth
        record[arm] = stat
        print(seed, arm, compact_json(stat), flush=True)

    if record["order"] == "AB":
        answer("A", history)
    brief, cost = run(base, briefing + history)
    record["prepare"] = cost
    print(seed, "prepare", compact_json(cost), flush=True)
    if not (
        isinstance(brief, list)
        and brief
        and all(isinstance(line, str) and line and line in history for line in brief)
    ):
        raise RuntimeError("reject non-fixture handoff before reuse")
    answer("B", "Project handoff:\n" + "\n".join(brief))
    if record["order"] == "BA":
        answer("A", history)
    with (base / "pairs.jsonl").open("a") as f:
        f.write(compact_json(record) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="New scratch directory for this run")
    args = parser.parse_args()
    if not program or not login.is_file():
        parser.error("This replay needs agy and a subscription login")
    base = args.output.resolve()
    base.mkdir(mode=0o700, parents=True, exist_ok=False)
    for seed in range(100, 120):
        measure(base, seed)
