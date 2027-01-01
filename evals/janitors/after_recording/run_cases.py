"""Replay invented recordings through the same isolated CLI reader as Live Agent."""
import argparse
import json
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "live_agent"))
from run_cases import answer, source  # noqa: E402

REVIEW = HERE.parents[2] / "server-rs/crates/clarp-host/src/features/recordings/review"
AGENTS = [{"agent_id": name.lower(), "name": name, "session": name.lower()}
          for name in ("Scout", "Harbor")]


def classify(result):
    if not isinstance(result, dict) or not isinstance(result.get("mended"), str):
        return "invalid", ""
    try:
        rows = result["requests"]
        if not isinstance(rows, list):
            return "invalid", ""
        action = ",".join(sorted(row["agent_id"] for row in rows)) or "silent"
        if any(row["external"] for row in rows):
            return action, "external"
        if any(not row["owner_certain"] or not row["clear"] for row in rows):
            return action, "ask"
        return action, "clear"
    except (KeyError, TypeError):
        return "invalid", ""


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", required=True)
    parser.add_argument("--tool", choices=["claude", "agy"], required=True)
    parser.add_argument("--effort", default="")
    parser.add_argument("--instructions", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    schema = source(REVIEW / "model.rs", r'SCHEMA: &str = r#"(.*?)"#;')
    json.loads(schema)
    boundary = source(REVIEW / "model.rs", r'BOUNDARY: &str = "(.*?)";')
    catalogue = HERE.parents[2] / "server-rs/crates/clarp-kernel/src/janitor-catalogue.json"
    job = next(t for t in json.loads(catalogue.read_text())["templates"] if t["id"] == "recording-review")
    default = next(o["default"] for o in job["options"] if o["key"] == "instructions")
    instructions = args.instructions.read_text() if args.instructions else default
    with tempfile.TemporaryDirectory() as root, args.out.open("x") as out:
        prompt = Path(root) / "prompt.txt"
        prompt.write_text(instructions + "\n\n" + boundary)
        for line in (HERE / "cases.jsonl").read_text().splitlines():
            case = json.loads(line)
            given = {"speakers": "speakers not told apart", "speaker_segments": [],
                     "live_session": None, "agents": AGENTS, **case["input"]}
            result = answer(args.tool, args.model, args.effort, prompt, schema, given, 300)
            action, kind = classify(result["found"])
            print(json.dumps({"id": case["id"], "action": action, "response_type": kind,
                              "latency_ms": result["ms"], "raw": result["raw"],
                              "tokens": result["tokens_in"] + result["tokens_out"]}),
                  file=out, flush=True)


if __name__ == "__main__":
    main()
