"""Run invented cases with the Host's isolated Claude reader. Page bodies are fixtures."""
import argparse
import json
import os
import re
import subprocess
import tempfile
import time
import tomllib
from pathlib import Path

from run_cases import HERE, ROOT, HOST, classify

def main():
    cli = argparse.ArgumentParser()
    cli.add_argument("--model", required=True)
    cli.add_argument("--effort", required=True)
    cli.add_argument("--claude", default="claude")
    cli.add_argument("--out", type=Path, required=True)
    args = cli.parse_args()
    env = {k: v for k,v in os.environ.items() if k in ("HOME","LANG","USER","LOGNAME","PATH",
           "XDG_RUNTIME_DIR","DBUS_SESSION_BUS_ADDRESS","CLAUDE_CONFIG_DIR","CLAUDE_CODE_OAUTH_TOKEN")}
    env["CLAUDE_CODE_DISABLE_ATTACHMENTS"] = "1"
    adapter = (ROOT / "server-rs/crates/clarp-backend/src/claude/mod.rs").read_text()
    system = re.search(r'const READ_SYSTEM_PROMPT: &str = "(.*?)";', adapter)[1]
    web = tomllib.loads((ROOT / "plugins/follow-up/pod-plugin.toml").read_text())["access"].get("web", False)
    prompt = (ROOT / "plugins/follow-up/review.md").read_text()+"\n"+(HOST / "boundary.txt").read_text()
    schema = (HOST / "result.json").read_text()
    tools = "WebSearch" if web else ""
    cmd = [args.claude, "-p", "--no-session-persistence", "--strict-mcp-config", "--tools", tools,
           "--disable-slash-commands", "--setting-sources", "", "--system-prompt", system]
    if web:
        cmd += ["--allowedTools", tools]
        prompt += (HOST / "pages.txt").read_text()
        schema = '{"oneOf":[' + schema + ',{"type":"object","required":["read_page"],"additionalProperties":false,"properties":{"read_page":{"type":"string"}}}]}'
    json.loads(schema)
    cmd += ["--model", args.model, "--effort", args.effort]
    with tempfile.TemporaryDirectory(dir=".") as work, args.out.open("x") as results:
        auth = subprocess.run([args.claude,"auth","status"],cwd=work,env=env,text=True,capture_output=True,check=True)
        login = json.loads(auth.stdout)
        if not login.get("loggedIn") or login.get("authMethod")!="claude.ai":
            raise RuntimeError("Claude subscription login required")
        for line in (HERE / "cases.jsonl").read_text().splitlines():
            case = json.loads(line)
            given = {"now":"2032-05-07T10:00:00+00:00[UTC]", "web":web, "quiet_start":22, "quiet_end":7,
                     "settings":[], "messages":[], "notebook":"", "pending":[], "closed":[],
                     "legacy":{}, "refusals":[], **case["input"]}
            start = time.monotonic()
            while True:
                question = prompt+"\n"+json.dumps(given,ensure_ascii=False,separators=(",",":"))+"\nReturn only the assistant answer as one JSON object matching this exact schema: "+schema
                call = subprocess.run(cmd,cwd=work,env=env,input=question,text=True,capture_output=True,timeout=300,check=True)
                raw = call.stdout
                try:
                    plan = json.loads(raw[raw.index("{"):raw.rindex("}")+1])
                except ValueError:
                    plan = {"invalid_response":raw}
                    break
                if "read_page" not in plan:
                    break
                pages = given.setdefault("pages",{})
                if not web or plan["read_page"] in pages:
                    raise RuntimeError("Unexpected page request")
                pages[plan["read_page"]] = None
            try:
                action, when = classify(plan,given)
            except (KeyError, TypeError, ValueError):
                action, when = "invalid", ""
            print(json.dumps(dict(id=case["id"], model=args.model, effort=args.effort,
                                  action=action, response_type=when, raw=plan,
                                  latency_ms=round((time.monotonic()-start)*1000))),file=results,flush=True)

if __name__ == "__main__":
    main()
