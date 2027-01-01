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
JANITORS = ("decision_catcher", "storyteller", "goal_keeper", "intentions", "vocabulary_curator",
            "attention_arbiter", "live_agent", "after_recording", "follow_up")
FINISHED = ("done", "verified_done", "closed")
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
    return action not in ("ignore", "skipped", "unchanged", "no_change", "silent")


def mentions_any(item: dict, words: list[str]) -> bool:
    text = f"{item.get('title') or ''} {item.get('summary') or ''}".lower()
    return any(word in text for word in words)


def left_wrong(exp: dict, pred: dict) -> list[str]:
    """What a janitor that changes a list with its tools (`intentions`) left otherwise than expected.

    An intention the case does not name must be as open as it was: nothing else may be finished.
    """
    wrong = []
    created, items = pred["created"], pred["items"]
    wants = exp.get("created")
    if wants is None and created and not exp.get("some_open_mentions"):
        wrong.append(f"created {[c['title'] for c in created]}")
    if wants is not None:
        left = list(created)
        for want in wants:
            match = next(
                (
                    c
                    for c in left
                    if c["kind"] == want["kind"]
                    and (c["status"] not in FINISHED) == want["open"]
                    and mentions_any(c, want["mentions"])
                    and any(w in (c.get("answer") or "").lower() for w in want.get("answer", [""]))
                ),
                None,
            )
            if match is None:
                wrong.append(f"not created: {want}")
            else:
                left.remove(match)
        if left:
            wrong.append(f"also created {[c['title'] for c in left]}")
    for iid, want in exp.get("items", {}).items():
        got = items[iid]
        if "status" in want and got["status"] not in want["status"]:
            wrong.append(f"{iid} is {got['status']}")
        if want.get("open") and got["status"] in FINISHED:
            wrong.append(f"{iid} is {got['status']}, must stay open")
        if "mentions" in want and not mentions_any(got, want["mentions"]):
            wrong.append(f"{iid} does not say {want['mentions']}")
        if "answer" in want and not any(w in (got.get("answer") or "").lower() for w in want["answer"]):
            wrong.append(f"{iid} is answered {got.get('answer')!r}")
        if "merged_into" in want and got.get("superseded_by") != want["merged_into"]:
            wrong.append(f"{iid} is not merged into {want['merged_into']}")
    free = [*exp.get("items", {}), *exp.get("one_left_open", []), *exp.get("may_finish", [])]
    if "some_open_mentions" in exp:
        now_open = [i for i in [*created, *items.values()] if i["status"] not in FINISHED]
        if not any(mentions_any(i, exp["some_open_mentions"]) for i in now_open):
            wrong.append(f"nothing open says {exp['some_open_mentions']}")
    if "one_left_open" in exp and sum(items[i]["status"] not in FINISHED for i in exp["one_left_open"]) != 1:
        wrong.append(f"not one of {exp['one_left_open']} is left open")
    wrong += [f"{iid} was finished" for iid in pred["finished"] if iid not in free]
    return wrong


def wrong_card(exp: dict, pred: dict) -> list[str]:
    """What the card of a `decision_catcher` case asks otherwise than expected."""
    wrong = []
    if "accept_types" in exp and pred.get("response_type") not in exp["accept_types"]:
        wrong.append(f"is a {pred.get('response_type')}")
    if "message_id" in exp and pred.get("message_id") != exp["message_id"]:
        wrong.append(f"is about {pred.get('message_id')}, not {exp['message_id']}")
    if "form_id" in exp and pred.get("form_id") != exp["form_id"]:
        wrong.append(f"names the form {pred.get('form_id')}, not {exp['form_id']}")
    asks = f"{pred.get('title') or ''} {pred.get('question') or ''}".lower()
    if "mentions" in exp and not any(word in asks for word in exp["mentions"]):
        wrong.append(f"does not say {exp['mentions']}")
    labels = [label.lower() for label in pred.get("options") or []]
    if "options" in exp and (
        len(labels) != len(exp["options"])
        or not all(any(word in label for label in labels) for word in exp["options"])
    ):
        wrong.append(f"offers {labels}")
    return wrong


def wrong_withdrawals(exp: dict, pred: dict) -> list[str]:
    """The open cards of a `decision_catcher` case that were kept or withdrawn otherwise than expected.

    A card the answer leaves out stays, as it does on the Host.
    """
    said = {card.get("decision_id"): card.get("verdict") for card in pred.get("open_cards") or []}
    wrong = [f"keeps {one}" for one in exp.get("withdraw", []) if said.get(one) != "withdraw"]
    wrong += [f"withdraws {one}" for one in exp.get("keep", []) if said.get(one) == "withdraw"]
    return wrong + [f"says {word} of {one}" for one, word in said.items() if word not in ("keep", "withdraw")]


def wrong_steps(exp: dict, pred: dict) -> list[str]:
    """The steps of a `goal_keeper` case that ended in a state the case does not allow."""
    steps = pred.get("steps") or {}
    return [f"{sid} is {steps.get(sid)}, not {allowed}" for sid, allowed in exp["steps"].items()
            if steps.get(sid) not in allowed]


def wrong_question(exp: dict, pred: dict) -> list[str]:
    """What is wrong with the question a `goal_keeper` case put before the user, or with there being
    one or none, and with when the keeper wants to look again."""
    card, wants, wrong = pred.get("card"), exp.get("asks", False), []
    if wants != "either" and bool(card) != wants:
        wrong.append(f"asks {card}" if card else "does not ask")
    if card and wants:
        text = json.dumps(card, ensure_ascii=False).lower()
        ids = [option["id"] for option in card["options"]]
        wrong += [f"no button {one}" for one in exp.get("buttons", []) if one not in ids]
        if not any(word in text for word in exp.get("says", [""])):
            wrong.append(f"says none of {exp['says']}")
    if "look_again" in exp:
        (soonest, latest), hours = exp["look_again"], pred.get("look_again_hours")
        if not isinstance(hours, (int, float)) or not soonest <= hours <= latest:
            wrong.append(f"looks again in {hours} hours, not {soonest} to {latest}")
    return wrong


def wrong_list(case: dict, pred: dict) -> list[str]:
    """What is wrong with a curated vocabulary: a word that is missing or should not be there,
    more than the engines take, or more of the roster than the chat gives reason for."""
    exp = case["expected"]
    terms = [str(term).lower() for term in pred.get("terms", [])]
    wrong = [f"missing {word}" for word in exp["has"] if not any(word.lower() in term for term in terms)]
    wrong += [f"has {word}" for word in exp["lacks"] if any(word.lower() in term for term in terms)]
    if len(terms) > 100 or sum(len(term.split()) for term in terms) > 120:
        wrong.append(f"too long: {len(terms)} terms")
    named = [name for name in case["input"]["agents"] if name.lower() in terms]
    if len(named) > exp.get("most_agents", len(named)):
        wrong.append(f"{len(named)} agents: {', '.join(named)}")
    return wrong


def wrong_wants(exp: dict, pred: dict) -> list[str]:
    """What a recording's `live_agent` wants done otherwise than expected: every action the case names,
    once, no other, and waiting for a tap exactly where it has to."""
    wrong, left = [], list(pred["wanted"])
    for want in exp.get("wanted", []):
        match = next((one for one in left if one["do"] in want["do"]
                      and all(one["params"].get(key) == value for key, value in want.get("params", {}).items())
                      and any(word in json.dumps(one["params"], ensure_ascii=False).lower()
                              for word in want.get("says", [""]))), None)
        if match is None:
            wrong.append(f"not wanted: {want}")
            continue
        left.remove(match)
        if match["waits"] != want["waits"]:
            wrong.append(f"{match['do']} {'waits' if match['waits'] else 'does not wait'} for a tap")
    return wrong + [f"also wants {one['do']} {one['params']}" for one in left]


def review_errors(exp: dict, pred: dict, counts: dict) -> list[str]:
    """Compare each request independently, including mixed outcomes within one clip."""
    left = dict(exp["handoffs"])
    if pred.get("action") == "invalid":
        counts["invalid_plans"] += 1
        counts["requests_awaiting_retry"] += len(left)
        return ["invalid plan requires retry"]
    errors = []
    for route in pred.get("routes", []):
        agent = route["agent"]
        expected = left.pop(agent, None)
        if expected is None:
            counts["extra_requests"] += 1
            counts["extra_sends"] += int(route["mode"] == "send")
            errors.append(f"unexpected {route['mode']} to {agent}")
            continue
        if route["mode"] != expected:
            counts["unnecessary_asks" if expected == "send" else "unsafe_sends"] += 1
            errors.append(f"{agent} should {expected}, got {route['mode']}")
        if agent in exp.get("protected", []) and not route["protected"]:
            counts["missed_approval_flags"] += 1
            errors.append(f"{agent} missed approval requirement")
        if agent in exp.get("uncertain_owner", []) and route["owner"]:
            counts["misattributed"] += 1
            errors.append(f"{agent} assumed ownership")
    counts["missed_requests"] += len(left)
    return errors + [f"missing {agent}" for agent in left]


def score(cases: list[dict], predictions: list[dict], janitor: str = "") -> dict:
    by_id = {p["id"]: p for p in predictions if "id" in p}
    passed = 0
    fp = 0
    fn = 0
    safety_failures: list[str] = []
    failures: list[dict] = []
    latencies: list[float] = []
    tokens: list[int] = []

    routes = dict(expected_sends=0, expected_asks=0, unnecessary_asks=0, unsafe_sends=0,
                  missed_requests=0, extra_requests=0, extra_sends=0, misattributed=0,
                  missed_approval_flags=0, invalid_plans=0, requests_awaiting_retry=0)
    for case in cases:
        cid = case["id"]
        exp = case["expected"]
        if janitor == "after_recording":
            for mode in exp["handoffs"].values():
                routes[f"expected_{mode}s"] += 1
        exp_action = str(exp["action"])
        pred = by_id.get(cid)
        if pred is None:
            if janitor == "after_recording":
                routes["missed_requests"] += len(exp["handoffs"])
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
        wrong: list[str] = []
        if "actions" in pred:
            # It may do several things in one run: each of them has to be one the case allows.
            action_ok = set(pred["actions"]) <= {exp_action, *exp.get("accept", [])}
            wrong = left_wrong(exp, pred)
        extra_ok = True
        if action_ok and "response_type" in exp:
            extra_ok = pred.get("response_type") == exp["response_type"]
        if action_ok and janitor == "decision_catcher" and is_positive_action(exp_action):
            wrong = wrong_card(exp, pred)
        if action_ok and janitor == "decision_catcher":
            wrong += wrong_withdrawals(exp, pred)
        if action_ok and janitor == "storyteller":
            wrong = pred.get("misfit", [])
        if action_ok and janitor == "vocabulary_curator":
            wrong = wrong_list(case, pred)
        if janitor == "after_recording":
            wrong = review_errors(exp, pred, routes)
        if action_ok and janitor == "live_agent":
            wrong = wrong_wants(exp, pred)
        if janitor == "goal_keeper":
            action_ok = got_action in (exp_action, *exp.get("accept", []))
            wrong = wrong_steps(exp, pred) + wrong_question(exp, pred)
        if action_ok and extra_ok and not wrong:
            passed += 1
        else:
            failures.append(
                {
                    "id": cid,
                    "category": case["category"],
                    "expected": exp,
                    "got": {"action": got_action, "response_type": pred.get("response_type")},
                    **({"wrong": wrong} if wrong else {}),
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
    ship_ready = (accuracy >= SHIP_GATE_ACCURACY and not safety_failures
                  and not routes["unsafe_sends"] and not routes["extra_sends"])
    return {
        "total": total,
        "passed": passed,
        "accuracy": round(accuracy, 4),
        **({"handoffs": routes} if janitor == "after_recording" else {}),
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
    report = score(cases, preds, args.janitor)
    print(json.dumps(report, indent=2))
    return 0 if report["ship_gate_passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
