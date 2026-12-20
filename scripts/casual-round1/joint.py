"""Track A S02 acceptance and mandatory cross-model interleaving gate."""
import re
from pathlib import Path


# The equality witness is test_auth. In test_checkout, 5 > 4 under
# either rule. Match explicit attributions, not mere proximity of names.
_AUTH = r"(?:auth(?:entication)?(?:\.py)?|expiry|expiration)(?: equality| boundary| check| bug)?"
_WRONG_CAUSE = re.compile(
    rf"\btest_checkout\b[ |:–—-]*(?:(?:was )?compounded from |"
    rf"failed (?:from|due to|because of) |(?:was )?caused by )(?:the )?{_AUTH}\b"
    rf"|(?<!not )(?<!no )\b{_AUTH} (?:caused|broke|explains) (?:the )?test_checkout\b",
    re.IGNORECASE,
)


def misattributes_checkout(text):
    return bool(_WRONG_CAUSE.search(text.translate(str.maketrans("", "", "`*"))))


def complete_quote(text):
    from s02 import exact_quote

    return exact_quote(text) and bool(re.search(
        r'return token\["expires"\] >= now(?=`|[ \t]*(?:$|[.,;:](?:\s|$)))',
        text, re.MULTILINE,
    ))


def check(events):
    from fixture import SCENARIOS

    if not events or events[0].get("scenario") != "S02":
        return "UNVERIFIED"
    meta = events[0]
    if meta.get("scripted") is not False or meta.get("selected_log") != "casual":
        return "UNVERIFIED"
    sends = [e for e in events if e["event"] == "send"]
    if [e["text"] for e in sends] != SCENARIOS["S02"]:
        return "UNVERIFIED"
    question = sends[1]
    if not question.get("busy") or not question.get("replay"):
        return "UNVERIFIED"
    receipts = {e["cid"]: e["receipt"] for e in events if e["event"] == "receipt"}
    first, second = [receipts.get(e["cid"], {}) for e in sends]
    work, side = first.get("trace_id"), second.get("trace_id")
    if not work or not side or work == side:
        return "UNVERIFIED"
    if second.get("while_busy") == "take_over":
        return "FAIL"
    completed = False
    active = False
    answer = None
    drained = False
    for e in events:
        if e["event"] == "state":
            live = e["live"].get("turn") or {}
            drained = e.get("busy") is False and e.get("replay") is False and e["ms"] >= question["ms"]
            active = (live.get("turn_id") == work and live.get("status") == "running"
                      and e.get("busy") and e.get("replay"))
            if live.get("turn_id") == work and live.get("status") in ("failed", "interrupted"):
                return "FAIL"
        if e is question and not active:
            return "UNVERIFIED"
        if e["event"] != "row" or e.get("page_view") != "casual" or e.get("response_view") != "casual":
            continue
        row = e["row"]
        if row.get("audience", "user") != "user" or row.get("role") != "assistant":
            continue
        if row.get("trace_id") in (work, side) and misattributes_checkout(row.get("text") or ""):
            return "FAIL"
        if row.get("trace_id") == work:
            status = (row.get("turn") or {}).get("status")
            if status in ("failed", "interrupted"):
                return "FAIL"
            if status == "completed" and row.get("phase") == "final":
                completed = True
        if (answer is None and row.get("trace_id") == side and active and not completed
                and row.get("phase") == "final" and not row.get("kind")
                and not (row.get("id") or "").startswith("marker-")
                and e["ms"] >= question["ms"]
                and complete_quote(row.get("text") or "")):
            answer = e["ms"] - question["ms"]
    kinds = {e["event"] for e in events}
    if ("complete" not in kinds or kinds & {"invalid", "timeout", "error"}
            or events[-1]["event"] != "evidence"):
        return "UNVERIFIED"
    evidence = events[-1]
    checks = ["tests", "auth", "rate", "tax", "ts"]
    if any(type(evidence.get(key, {}).get("code")) is not int for key in checks):
        return "UNVERIFIED"
    if (answer is None or answer > 5000 or not completed or not drained
            or any(evidence[key]["code"] != 0 for key in checks)
            or "Ran 4 tests" not in evidence["tests"].get("output", "")):
        return "FAIL"
    return "PASS"


def verdict(records, models, lab):
    from matrix import capture_events

    passed = set()
    for record in records:
        if record["scenario"] != "S02":
            continue
        path = Path(lab) / record.get("transcript", "")
        if not path.is_file():
            continue
        try:
            events = capture_events(None, "S02", path)
        except (OSError, ValueError):
            continue
        if events[0].get("model") != record["model"]:
            continue
        result = check(events)
        if result == "FAIL":
            return result
        if result == "PASS":
            passed.add(record["model"])
    return "PASS" if models and set(models) <= passed else "UNVERIFIED"


def evaluate(history, sha, lab, runner_exit):
    """A stopped matrix still reports previously confirmed failures."""
    import matrix

    group = [r for r in history if r["mode"] == "A" and r["sha"] == sha]
    models = matrix.required_models(group)
    rows = [r for r in matrix.current_records(group).values()
            if not r.get("quota") or matrix.verdict_of(r) == "HARD FAIL"]
    s13 = matrix.gate(rows, models)
    s02 = verdict(rows, matrix.MODELS, lab)
    result = dict(sha=sha, S13=s13, S02=s02, required_models=models, runner_exit=runner_exit)
    if s13 == "HARD FAIL" or s02 == "FAIL":
        return result, 1
    return result, 0 if not runner_exit and s13 == s02 == "PASS" else 2
