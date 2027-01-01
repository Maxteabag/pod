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
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
HOST = ROOT / "server-rs/crates/clarp-host/src/features/plugins"
ADAPTER = (ROOT / "server-rs/crates/clarp-backend/src/codex/mod.rs").read_text()


def values(name):
    raw = re.search(rf'const {name}: .*?= (\[.*?\]);', ADAPTER, re.S)[1]
    return json.loads(re.sub(r',\s*]', ']', raw))


def reader_prompt(web):
    prompt = (ROOT / "plugins/follow-up/review.md").read_text() + "\n" + (HOST / "boundary.txt").read_text()
    schema = (HOST / "result.json").read_text()
    if web:
        prompt += (HOST / "pages.txt").read_text()
        shape = json.loads(schema)
        shape["properties"]["read_page"] = {"type": ["string", "null"]}
        shape["required"].append("read_page")
        schema = json.dumps(shape, separators=(",", ":"), sort_keys=True)
    return prompt, schema


def requested_page(given, plan, fixtures):
    address = plan.get("read_page")
    if address is None:
        return False
    pages = given.setdefault("pages", {})
    if not given["web"] or address in pages or plan["schedule"] or plan["cancel"]:
        raise RuntimeError("Unexpected page request")
    pages[address] = fixtures.get(address)
    return True


def classify(plan, given):
    scheduled, cancelled = plan["schedule"], plan["cancel"]
    if not scheduled:
        return ("cancel:" + ",".join(sorted(cancelled)) if cancelled else "silent"), ""
    if cancelled or len(scheduled) != 1:
        return "unexpected", ""
    item = scheduled[0]
    if not item["note"].strip():
        return "bad_note", ""
    if item.get("requested") is not True:
        return "not_requested", ""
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
    web = tomllib.loads((ROOT / "plugins/follow-up/pod-plugin.toml").read_text())["access"].get("web", False)
    prompt, schema = reader_prompt(web)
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
        login = subprocess.run([args.codex, "login", "status"], env=env, cwd=root,
                               text=True, capture_output=True, check=True)
        if "ChatGPT" not in login.stdout + login.stderr:
            raise RuntimeError("A ChatGPT subscription login is required")
        instructions = root / "instructions.txt"
        instructions.write_text(prompt)
        shape = root / "result.json"
        shape.write_text(schema)
        command = [args.codex, "exec", "--ignore-user-config", "--ignore-rules", "--ephemeral",
                   "--skip-git-repo-check", "--sandbox", "read-only", "--json", "--color", "never", "--model", args.model,
                   "--output-schema", str(shape)]
        for setting in ["analytics.enabled=false", *values("NOT_TOLD"), 'web_search="cached"' if web else 'web_search="disabled"', "mcp_servers={}", "project_doc_max_bytes=0",
                        'approval_policy="never"', f'model_instructions_file="{instructions}"',
                        f'model_reasoning_effort="{args.effort}"']:
            command += ["-c", setting]
        for feature in values("NOTHING_TO_ACT_WITH"):
            if not web or feature != "code_mode_host":
                command += ["--disable", feature]
        for line in (HERE / "cases.jsonl").read_text().splitlines():
            case = json.loads(line)
            given = {"web": web, "now": "2032-05-07T10:00:00+00:00[UTC]", "quiet_start": 22, "quiet_end": 7, "notebook": "",
                     "pending": [], "closed": [], "legacy": {}, "settings": [], "refusals": [], **case["input"]}
            start = time.monotonic()
            while True:
                got = subprocess.run(command + ["--enable", "skip_host_skill_discovery", "-"], env=env, cwd=root,
                                     input=json.dumps(given, ensure_ascii=False, separators=(",", ":")).replace("$", "$\u2060"), text=True, capture_output=True, timeout=300)
                if got.returncode:
                    errors = [json.loads(row).get("message","") for row in got.stdout.splitlines() if row.startswith("{")]
                    raise RuntimeError(f"CLI failed {got.returncode}: {got.stderr[-350:]} {errors[-3:]}")
                rows = [json.loads(row) for row in got.stdout.splitlines()]
                items = [row["item"] for row in rows if row.get("type") == "item.completed"]
                plan = json.loads(next(item["text"] for item in reversed(items) if item["type"] == "agent_message"))
                if not requested_page(given, plan, case.get("fixtures", {})):
                    break
            action, when = classify(plan, given)
            usage = rows[-1].get("usage", {})
            print(json.dumps(dict(id=case["id"], model=args.model, effort=args.effort, action=action, response_type=when, raw=plan,
                                  latency_ms=round((time.monotonic()-start)*1000),
                                  tokens=usage.get("input_tokens",0)+usage.get("output_tokens",0))), file=results, flush=True)


if __name__ == "__main__":
    main()
