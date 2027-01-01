"""Replay invented recordings through the same isolated CLI reader as Live Agent."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import sys
import os
import re
import subprocess
import time
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "live_agent"))
from run_cases import answer, source, SYSTEM  # noqa: E402

REVIEW = HERE.parents[2] / "server-rs/crates/clarp-host/src/features/recordings/review"
AGENTS = [{"agent_id": name.lower(), "name": name, "session": name.lower()}
          for name in ("Scout", "Harbor")]


def classify(result, given):
    """Mirror the Host's output checks and routing for the send-clear setting."""
    if not isinstance(result, dict) or not isinstance(result.get("mended"), str):
        return "invalid", []
    agents = {agent["agent_id"] for agent in given["agents"]}
    rows = result.get("requests")
    if not isinstance(rows, list) or (rows and given["live_session"] is not None):
        return "invalid", []
    flags = {"owner_certain", "clear", "requires_approval"}
    for row in rows:
        if (not isinstance(row, dict) or set(row) != flags | {"agent_id", "text", "excerpt"}
                or any(type(row[k]) is not bool for k in flags)
                or any(not isinstance(row[k], str) or not row[k].strip() for k in ("text", "excerpt", "agent_id"))
                or row["agent_id"] not in agents or row["excerpt"] not in given["raw"]):
            return "invalid", []
    routes = [{"agent": row["agent_id"], "owner": row["owner_certain"], "protected": row["requires_approval"],
               "mode": "send" if row["clear"] and row["owner_certain"] and not row["requires_approval"] else "ask"}
              for row in rows]
    return ",".join(sorted(r["agent"] for r in routes)) or "silent", routes


def claude_answer(args, prompt, schema, given):
    """Use the subscription and the bare reader described in clarp-backend/src/claude."""
    backend = HERE.parents[2] / "server-rs/crates/clarp-backend/src/claude/mod.rs"
    names = source(backend, r'const KEPT_APART: \[&str; \d+\] = \[(.*?)\];')
    env = {k: os.environ[k] for k in re.findall(r'"([^"]*)"', names)
           if k in os.environ and not k.startswith("ANTHROPIC_")}
    env["CLAUDE_CODE_DISABLE_ATTACHMENTS"] = "1"
    with tempfile.TemporaryDirectory(dir=prompt.parent) as work:
        login = subprocess.run(["claude", "auth", "status"], env=env, cwd=work, text=True,
                               capture_output=True, check=True)
        auth = json.loads(login.stdout)
        if not auth.get("loggedIn") or auth.get("authMethod") != "claude.ai":
            raise RuntimeError("Claude needs a subscription login for this evaluation")
        command = ["claude", "-p", "--no-session-persistence", "--strict-mcp-config", "--tools", "",
                   "--disable-slash-commands", "--setting-sources", "", "--system-prompt", SYSTEM,
                   "--model", args.model, "--output-format", "json"]
        if args.effort:
            command.extend(["--effort", args.effort])
        data = json.dumps(given, ensure_ascii=False, separators=(",", ":"), sort_keys=True)
        words = (f"{prompt.read_text()}\nINPUT:\n{data}\n"
                 f"Return only the assistant answer as one JSON object matching this exact schema: {schema}")
        start = time.monotonic()
        ran = subprocess.run(command, env=env, cwd=work, input=words, text=True, timeout=300, capture_output=True)
        msg = json.loads(ran.stdout)
        raw = msg.get("result", "")
        if ran.returncode or msg.get("is_error"):
            raise RuntimeError(raw[:300])
        usage = msg.get("usage", {})
        try:
            found = json.loads(raw[raw.index("{"):raw.rindex("}") + 1])
        except ValueError:
            found = None
        return {"raw": raw, "found": found, "ms": round((time.monotonic()-start)*1000),
                "tokens_in": sum(usage.get(key, 0) for key in ("input_tokens", "cache_creation_input_tokens",
                                                               "cache_read_input_tokens")),
                "tokens_out": usage.get("output_tokens", 0), "models": list(msg.get("modelUsage", {}))}


def codex_answer(args, prompt, schema, given):
    """Use the same read-only Codex setup as the Host, with subscription auth only."""
    backend = HERE.parents[2] / "server-rs/crates/clarp-backend/src/codex/mod.rs"

    def constants(name):
        values = source(backend, rf'const {name}: \[&str; \d+\] = \[(.*?)\];')
        return re.findall(r'"([^"]*)"', values)

    with tempfile.TemporaryDirectory(dir=prompt.parent) as work:
        private = Path(work) / ".codex"
        private.mkdir(mode=0o700)
        user = Path(os.environ.get("CODEX_HOME", Path.home() / ".codex"))
        for name in constants("LINKED"):
            if (user / name).exists():
                (private / name).symlink_to((user / name).absolute())
        env = {key: os.environ[key] for key in constants("KEPT_APART")
               if key in os.environ and not key.endswith("API_KEY")}
        env.update(HOME=work, CODEX_HOME=str(private), CODEX_EXEC_SERVER_URL="none")
        login = subprocess.run([args.codex, "login", "status"], env=env, cwd=work,
                               text=True, capture_output=True, check=True)
        if "ChatGPT" not in login.stdout + login.stderr:
            raise RuntimeError("Codex needs a ChatGPT subscription login for this evaluation")
        shape = Path(work) / "schema.json"
        shape.write_text(schema)
        command = [args.codex, "exec", "--ignore-user-config", "--ignore-rules", "--ephemeral",
                   "--skip-git-repo-check", "--sandbox", "read-only", "--json", "--color", "never",
                   "--output-schema", str(shape), "--model", args.model]
        config = ["analytics.enabled=false", 'approval_policy="never"', 'web_search="disabled"',
                  "project_doc_max_bytes=0", "mcp_servers={}",
                  f"model_instructions_file={json.dumps(str(prompt))}", *constants("NOT_TOLD")]
        if args.effort:
            config.append(f"model_reasoning_effort={json.dumps(args.effort)}")
        for setting in config:
            command.extend(["-c", setting])
        for feature in constants("NOTHING_TO_ACT_WITH"):
            command.extend(["--disable", feature])
        command.extend(["--enable", "skip_host_skill_discovery", "-"])
        words = json.dumps(given, ensure_ascii=False, separators=(",", ":"), sort_keys=True)
        start = time.monotonic()
        result = subprocess.run(command, env=env, cwd=work, input="INPUT:\n" + words.replace("$", "$\u2060"),
                                text=True, timeout=300, capture_output=True)
        events = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
        replies = [e["item"]["text"] for e in events if e.get("type") == "item.completed"
                   and e.get("item", {}).get("type") == "agent_message"]
        if result.returncode or not replies:
            errors = [e.get("message", "") for e in events if e.get("type") == "error"]
            raise RuntimeError((errors or [result.stderr[-500:]])[-1])
        usage = next((e["usage"] for e in events if "usage" in e), {})
        raw = replies[-1]
        return {"raw": raw, "found": json.loads(raw), "ms": round((time.monotonic()-start)*1000),
                "tokens_in": usage.get("input_tokens", 0), "tokens_out": usage.get("output_tokens", 0)}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", required=True)
    parser.add_argument("--tool", choices=["claude", "agy", "codex"], required=True)
    parser.add_argument("--codex", default="codex", help="Path to the subscription CLI")
    parser.add_argument("--effort", default="")
    parser.add_argument("--instructions", type=Path)
    parser.add_argument("--workers", type=int, default=1)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    schema = source(REVIEW / "model.rs", r'SCHEMA: &str = r#"(.*?)"#;')
    json.loads(schema)
    boundary = source(REVIEW / "model.rs", r'BOUNDARY: &str = "(.*?)";')
    catalogue = HERE.parents[2] / "server-rs/crates/clarp-kernel/src/janitor-catalogue.json"
    job = next(t for t in json.loads(catalogue.read_text())["templates"] if t["id"] == "recording-review")
    default = next(o["default"] for o in job["options"] if o["key"] == "instructions")
    instructions = args.instructions.read_text() if args.instructions else default
    with tempfile.TemporaryDirectory(dir=args.out.resolve().parent) as root, args.out.open("x") as out:
        plain = Path(root) / "prompt.txt"
        plain.write_text(instructions + "\n\n" + boundary)
        labeled = Path(root) / "speakers.txt"
        hint = source(REVIEW / "model.rs", r'SPEAKERS: &str = "(.*?)";')
        labeled.write_text(plain.read_text() + "\n" + hint)

        def read(line):
            case = json.loads(line)
            given = {"speakers": "speakers not told apart", "speaker_segments": [],
                     "live_session": None, "agents": AGENTS, **case["input"]}
            prompt = labeled if given["speaker_segments"] else plain
            if args.tool == "codex":
                result = codex_answer(args, prompt, schema, given)
            elif args.tool == "claude":
                result = claude_answer(args, prompt, schema, given)
            else:
                result = answer(args.tool, args.model, args.effort, prompt, schema, given, 300)
            action, routes = classify(result["found"], given)
            return {"id": case["id"], "model": args.model, "effort": args.effort, "action": action,
                    "routes": routes, "models": result.get("models", []),
                    "latency_ms": result["ms"], "raw": result["raw"],
                    "tokens": result["tokens_in"] + result["tokens_out"]}

        with ThreadPoolExecutor(max_workers=args.workers) as workers:
            for prediction in workers.map(read, (HERE / "cases.jsonl").read_text().splitlines()):
                print(json.dumps(prediction), file=out, flush=True)


if __name__ == "__main__":
    main()
