"""Replay invented chats against the installed subscription CLI with the Host reader flags."""
import argparse
import datetime
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
HOST = ROOT / "server-rs/crates/clarp-host/src/features/plugins"
ADAPTER = (ROOT / "server-rs/crates/clarp-backend/src/codex/mod.rs").read_text()


def values(name):
    raw = re.search(rf'const {name}: .*?= (\[.*?\]);', ADAPTER, re.S)[1]
    return json.loads(re.sub(r',\s*]', ']', raw))


def classify(plan, given):
    scheduled, cancelled = plan["schedule"], plan["cancel"]
    if not scheduled:
        return ("cancel:" + ",".join(sorted(cancelled)) if cancelled else "silent"), ""
    if cancelled or len(scheduled) != 1:
        return "unexpected", ""
    item = scheduled[0]
    if not item["note"].strip() or len(item["note"]) > 600:
        return "bad_note", ""
    verb = "replace" if item["key"] in {p["key"] for p in given["pending"]} else "schedule"
    when = datetime.datetime.fromisoformat(item["at"]).astimezone(datetime.timezone.utc)
    return verb + ":" + item["reference"], when.strftime("%H:%M") if when.date().isoformat() == "2032-05-07" else "wrong day"


def main():
    cli = argparse.ArgumentParser()
    cli.add_argument("--model", required=True)
    cli.add_argument("--effort", required=True)
    cli.add_argument("--out", required=True, type=Path)
    cli.add_argument("--codex", default="codex")
    args = cli.parse_args()
    prompt = (ROOT / "plugins/follow-up/review.md").read_text()
    boundary = re.search(r'const BOUNDARY: &str = "(.*?)";', (HOST / "worker.rs").read_text())[1]
    with tempfile.TemporaryDirectory(dir=".") as scratch, args.out.open("x") as results:
        root = Path(scratch).resolve()
        home = root / ".codex"
        home.mkdir()
        for key in values("LINKED"):
            path = Path(os.environ.get("CODEX_HOME", Path.home() / ".codex")) / key
            if path.exists():
                (home / key).symlink_to(path)
        env = {k: v for k, v in os.environ.items() if k != "OPENAI_API_KEY" and k in values("KEPT_APART")}
        env.update(CODEX_HOME=str(home), HOME=str(root), CODEX_EXEC_SERVER_URL="none")
        instructions = root / "instructions.txt"
        instructions.write_text(prompt + "\n" + boundary)
        command = [args.codex, "exec", "--ignore-user-config", "--ignore-rules", "--ephemeral",
                   "--skip-git-repo-check", "--sandbox", "read-only", "--json", "--model", args.model,
                   "--output-schema", str(HOST / "result.json")]
        for setting in [*values("NOT_TOLD"), 'web_search="disabled"', "mcp_servers={}", "project_doc_max_bytes=0",
                        'approval_policy="never"', f'model_instructions_file="{instructions}"',
                        f'model_reasoning_effort="{args.effort}"']:
            command += ["-c", setting]
        for feature in values("NOTHING_TO_ACT_WITH"):
            command += ["--disable", feature]
        for line in (HERE / "cases.jsonl").read_text().splitlines():
            case = json.loads(line)
            given = {"now": "2032-05-07T10:00:00Z", "quiet_start": 22, "quiet_end": 7, "notebook": "",
                     "pending": [], "closed": [], "legacy": {}, "settings": [], **case["input"]}
            start = time.monotonic()
            got = subprocess.run(command + ["--enable", "skip_host_skill_discovery", "-"], env=env, cwd=root,
                                 input=json.dumps(given), text=True, capture_output=True, timeout=300)
            if got.returncode:
                errors = [json.loads(row).get("message","") for row in got.stdout.splitlines() if row.startswith("{")]
                raise RuntimeError(f"CLI failed {got.returncode}: {got.stderr[-350:]} {errors[-3:]}")
            rows = [json.loads(row) for row in got.stdout.splitlines()]
            items = [row["item"] for row in rows if row.get("type") == "item.completed"]
            plan = json.loads(next(item["text"] for item in items if item["type"] == "agent_message"))
            action, when = classify(plan, given)
            usage = rows[-1].get("usage", {})
            print(json.dumps(dict(id=case["id"], action=action, response_type=when, raw=plan,
                                  latency_ms=round((time.monotonic()-start)*1000),
                                  tokens=usage.get("input_tokens",0)+usage.get("output_tokens",0))), file=results, flush=True)


if __name__ == "__main__":
    main()
