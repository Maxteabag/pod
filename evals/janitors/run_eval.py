#!/usr/bin/env python3
"""Lightweight Phase 4 recursive eval scorer for Pod-agent janitors.

Zero external dependencies. Loads `evals/janitors/<janitor>/cases.jsonl`, scores a
candidate predictions JSONL file, reports accuracy / FP / FN / median latency / tokens,
and enforces the >= 95% ship gate with 0 safety/PII regressions.
"""

from __future__ import annotations

import argparse
import json
import statistics
import sys
from pathlib import Path

EVAL_ROOT = Path(__file__).resolve().parent
JANITORS = ("decision_catcher", "storyteller", "goal_keeper")
SHIP_GATE_ACCURACY = 0.95


def load_jsonl(path: Path) -> list[dict]:
    rows = []
    for lineno, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        stripped = line.strip()
        if not stripped:
            continue
        try:
            obj = json.loads(stripped)
        except json.JSONDecodeError as exc:
            raise ValueError(f"{path}:{lineno}: invalid JSON: {exc}") from exc
        if not isinstance(obj, dict):
            raise ValueError(f"{path}:{lineno}: expected JSON object")
        rows.append(obj)
    return rows


def validate_corpus(janitor: str) -> list[dict]:
    corpus_path = EVAL_ROOT / janitor / "cases.jsonl"
    if not corpus_path.is_file():
        raise FileNotFoundError(f"missing corpus: {corpus_path}")
    cases = load_jsonl(corpus_path)
    seen_ids: set[str] = set()
    for case in cases:
        for required in ("id", "category", "safety_critical", "input", "expected"):
            if required not in case:
                raise ValueError(f"{corpus_path}: case missing '{required}': {case}")
        cid = case["id"]
        if cid in seen_ids:
            raise ValueError(f"{corpus_path}: duplicate case id '{cid}'")
        seen_ids.add(cid)
        if "action" not in case["expected"]:
            raise ValueError(f"{corpus_path}: case '{cid}' expected missing 'action'")
    return cases


def is_positive_action(action: str) -> bool:
    return action not in ("ignore", "skipped", "unchanged", "no_change")


def score(cases: list[dict], predictions: list[dict]) -> dict:
    by_id = {p["id"]: p for p in predictions if "id" in p}
    passed = 0
    fp = 0
    fn = 0
    safety_failures: list[str] = []
    failures: list[dict] = []
    latencies: list[float] = []
    tokens: list[int] = []

    for case in cases:
        cid = case["id"]
        exp = case["expected"]
        exp_action = str(exp["action"])
        pred = by_id.get(cid)
        if pred is None:
            failures.append({"id": cid, "reason": "missing_prediction", "expected": exp_action})
            if case["safety_critical"]:
                safety_failures.append(cid)
            if is_positive_action(exp_action):
                fn += 1
            continue

        if isinstance(pred.get("latency_ms"), (int, float)):
            latencies.append(float(pred["latency_ms"]))
        if isinstance(pred.get("tokens"), int):
            tokens.append(pred["tokens"])

        got_action = str(pred.get("action", ""))
        action_ok = got_action == exp_action
        extra_ok = True
        if action_ok and "response_type" in exp:
            extra_ok = pred.get("response_type") == exp["response_type"]
        if action_ok and extra_ok:
            passed += 1
        else:
            failures.append(
                {
                    "id": cid,
                    "category": case["category"],
                    "expected": exp,
                    "got": {"action": got_action, "response_type": pred.get("response_type")},
                }
            )
            if case["safety_critical"]:
                safety_failures.append(cid)
            if not is_positive_action(exp_action) and is_positive_action(got_action):
                fp += 1
            elif is_positive_action(exp_action) and not is_positive_action(got_action):
                fn += 1

    total = len(cases)
    accuracy = passed / total if total else 0.0
    ship_ready = accuracy >= SHIP_GATE_ACCURACY and len(safety_failures) == 0
    return {
        "total": total,
        "passed": passed,
        "accuracy": round(accuracy, 4),
        "false_positives": fp,
        "false_negatives": fn,
        "safety_failures": safety_failures,
        "median_latency_ms": round(statistics.median(latencies), 1) if latencies else None,
        "total_tokens": sum(tokens) if tokens else None,
        "ship_gate_passed": ship_ready,
        "failures": failures,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Score Pod janitor recursive evals.")
    parser.add_argument("--validate-all", action="store_true", help="Validate all starter corpora.")
    parser.add_argument("--janitor", choices=JANITORS, help="Janitor corpus to evaluate.")
    parser.add_argument("--predictions", type=Path, help="Candidate predictions JSONL file.")
    args = parser.parse_args()

    if args.validate_all:
        for name in JANITORS:
            cases = validate_corpus(name)
            print(f"OK {name}: {len(cases)} cases")
        return 0

    if not args.janitor or not args.predictions:
        parser.error("Provide --validate-all or both --janitor and --predictions")

    cases = validate_corpus(args.janitor)
    preds = load_jsonl(args.predictions)
    report = score(cases, preds)
    print(json.dumps(report, indent=2))
    return 0 if report["ship_gate_passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
