"""Replay synthetic card and barge-in prompts against the Fast model via its CLI."""
import argparse
import concurrent.futures
import json
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE.parent / "decision_catcher"))
from run_cases import run, verdict_of
from run_eval import load_jsonl, score

CRATES = HERE.parents[2] / "server-rs/crates"
CARDS = CRATES / "clarp-kernel/src/artifacts"
BARGE = (CRATES / "clarp-host/src/voice/barge_in_arbiter.rs").read_text()


def prompt(given):
    payload = dict(given)
    if "recent" in payload:
        payload["user_utterance"] = payload.pop("transcript")
        instructions = BARGE.split('ARBITER_INSTRUCTIONS: &str = "', 1)[1].split('";', 1)[0]
        instructions = instructions.removeprefix(chr(92)).replace(chr(92) + '"', '"')
        schema = re.search(r'ARBITER_SCHEMA: &str = r#"(.+?)"#;', BARGE)[1]
    else:
        instructions = (CARDS / "voice-match.txt").read_text()
        source = (CARDS / "voice_match.rs").read_text()
        schema = re.search(r'SCHEMA: &str = r#"(.+?)"#;', source)[1]
        payload.update(context="", commands=None)
    return f"{instructions}\\n{json.dumps(payload, ensure_ascii=False)}\\nReturn only JSON matching {schema}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model", required=True)
    parser.add_argument("--tool", choices=["agy", "claude"], required=True)
    args = parser.parse_args()
    cases = load_jsonl(HERE / "cases.jsonl")

    def ask(case):
        got = run(case, args.model, 90, prompt, args.tool)
        answer = verdict_of(got["raw"])
        if got["action"] == "option":
            got["action"] = answer.get("option_id")
        return got

    with concurrent.futures.ThreadPoolExecutor(5) as pool:
        result = score(cases, list(pool.map(ask, cases)))
    print(json.dumps(result, indent=2))
    return 0 if result["ship_gate_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
