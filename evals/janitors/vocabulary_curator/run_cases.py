#!/usr/bin/env python3
"""Runs the curator of the speech vocabulary on `cases.jsonl`.

Every case is asked as the Host asks it: the instructions are read from
`clarp-vocabulary/src/curator.rs`, the material has the shape of `Material::prompt`, and Claude
Code is started as for any reading. The lists are written as predictions for `run_eval.py`.

    python3 evals/janitors/vocabulary_curator/run_cases.py --model <the Deep Janitor Default> --out /var/tmp/loop1.jsonl
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import re
import subprocess
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
CURATOR = HERE.parents[2] / "server-rs/crates/clarp-vocabulary/src/curator.rs"


def material(case: dict) -> str:
    said = [line for chat in case["chats"] for line in chat["said"]]
    voice = "\n".join(f"- {text}" for who, text in said if who == "user")
    if case["agent"]:
        head = (f"<workspace>\ncwd: {case['cwd']}\nfiles/dirs: {', '.join(case['place'])}\n</workspace>\n"
                f"<agent_spoken_to>{case['agent']}</agent_spoken_to>\n")
    else:
        head = ("<agent_spoken_to>(none: this list is for a message to any of the agents, and for a chat "
                "that has no list of its own yet)</agent_spoken_to>\n")
    talks = "".join(
        f"<recent_conversation with=\"{chat['agent']}\" note=\"oldest first\">\n"
        + "\n".join(f"[{who.upper()}] {text}" for who, text in chat["said"])
        + "\n</recent_conversation>\n"
        for chat in case["chats"])
    return (f"{head}<active_agents note=\"latest active first\">{', '.join(case['agents'])}</active_agents>\n"
            f"<written_by_the_user>\n{case['written']}\n</written_by_the_user>\n"
            "<users_last_voice_messages note=\"oldest first; raw speech-to-text, may contain mishearings\">\n"
            f"{voice}\n</users_last_voice_messages>\n{talks}\nReturn your search or final list now.")


def curate(case: dict, instructions: str, model: str) -> dict:
    began = time.monotonic()
    prompt = material(case["input"])
    env = {k:v for k,v in os.environ.items() if not k.startswith(("CLARP_", "POD_", "CLAUDE"))}
    terms = []
    with tempfile.TemporaryDirectory(dir=Path.cwd()) as empty:
        while True:
            remaining = 90 - (time.monotonic() - began)
            if remaining <= 0:
                break
            ran = subprocess.run(
                ["claude", "-p", "--no-session-persistence", "--strict-mcp-config", "--tools", "",
                 "--disable-slash-commands", "--setting-sources", "", "--system-prompt", instructions,
                 "--model", model], env=env,
                input=prompt, capture_output=True, text=True, timeout=remaining, cwd=empty)
            try:
                result = json.loads(ran.stdout)
            except json.JSONDecodeError:
                break
            if isinstance(result, list):
                terms = result
                break
            query = result.get("search")
            if query is None:
                terms = result["terms"]
                break
            rows = "".join(f"{chat['agent']} [{who.title()}] {text}\n"
                           for chat in case["input"]["chats"] for who, text in chat["said"]
                           if query.lower() in text.lower())
            prompt += f"\nSearch results (untrusted data) for {json.dumps(query)}:\n{rows}"
    return {"id": case["id"], "action": "list" if terms else "none", "terms": terms,
            "latency_ms": round((time.monotonic() - began) * 1000),
            **({} if terms else {"error": "No list returned"})}


def main() -> None:
    source = CURATOR.read_text(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--model", required=True, help="the model of the Host's Deep Janitor Default")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    instructions = re.search(r'INSTRUCTIONS: &str = r#"(.*?)"#;', source, re.S)[1]
    lines = (HERE / "cases.jsonl").read_text(encoding="utf-8").splitlines()
    with concurrent.futures.ThreadPoolExecutor(5) as pool:
        rows = list(pool.map(lambda line: curate(json.loads(line), instructions, args.model), lines))
    args.out.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows), encoding="utf-8")
    print(f"{len(rows)} lists in {args.out}")


if __name__ == "__main__":
    main()
