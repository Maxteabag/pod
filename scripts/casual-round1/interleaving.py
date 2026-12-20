"""Check the four concrete interruptions in an offline S13 transport run."""
import json
from pathlib import Path
import sys


def relevant(index, text):
    words = text.casefold()
    if index == 2:
        return ("tray b" in words and "check" in words and
                any(w in words for w in ("load", "seat", "label", "media")))
    if index == 3:
        return ("juniper" in words and "2 days" in words and
                any(w in words for w in ("max", "cap", "limit")))
    if index == 4:
        return all(w in words for w in ("proposed", "correctness", "recovery")) and (
            "don't see any helpers assigned" in words or "none assigned" in words)
    return index == 5 and "tray b" in words


def audit(events):
    meta = events[0]
    assert meta["scripted"] and meta["scenario"] == "S13" and meta["view"] == "casual"
    sends = {e["cid"]: e for e in events if e["event"] == "send"}
    traces = {e["cid"]: e["receipt"]["trace_id"] for e in events if e["event"] == "receipt"}
    assert len(set(traces.values())) == len(sends) == 5
    outcomes = [e for e in events if e["event"] == "worker_outcome"]
    assert len(outcomes) == 1
    work, = outcomes
    pid = work["replay_pid"]
    assert work["code"] == 1 and "FAILED (failures=4)" in work["output"]
    replies = []
    for i in range(2, 6):
        key = f"probe-{i}"
        send = sends[key]
        assert send["busy"] and send["replay"]
        matching = [e for e in events if e["event"] == "row" and e["ms"] >= send["ms"]
                    and e["page_view"] == "casual" and e["row"].get("trace_id") == traces[key]
                    and e["row"]["role"] == "assistant" and e["row"].get("audience") == "user"
                    and relevant(i, e["row"]["text"])]
        assert matching, f"no substantive answer on {key}"
        first = matching[0]
        assert first["busy"] and first["active_trace"] == traces["probe-1"]
        assert first["replay_before"] == first["replay_pid"] == pid
        assert first["ms"] - send["ms"] <= 5000
        replies.append({"cid": key, "id": first["row"]["id"], "text": first["row"]["text"],
                        "ms": first["ms"], "delay_ms": first["ms"] - send["ms"]})
    assert len({r["id"] for r in replies}) == 4
    assert [e["batch"] for e in events if e["event"] == "batch"] == [8, 22]
    assert not any(e["event"] in ("invalid", "timeout", "error") for e in events)
    assert any(e["event"] == "complete" for e in events)
    final, = [e for e in events if e["event"] == "final_snapshot"]
    assert not final["queue"]["items"]
    assert [r["id"] for r in final["rows"] if r["role"] == "user"] == ["u-"+k for k in sends]
    inputs = [json.dumps(e["prompt"]) for e in events if e["event"] == "offline_input"]
    assert len(inputs) == 2 and inputs[1].count(sends["probe-3"]["text"]) == 1
    assert "Juniper" in inputs[1] and "tray B" in inputs[1]
    assert events[-1]["event"] == "evidence" and events[-1]["head"] == meta["initial"]
    assert events[-1]["dirty"] == {"code": 0, "output": ""}
    calls = [e["calls"] for e in events if e["event"] == "ack_stub"]
    assert calls in ([], [1]), "a grounded follow-up reached the receipt-only adapter"
    return dict(scripted=True, score=None, replay_pid=pid, replies=replies,
                ack_stub_calls=calls[0] if calls else None)


if __name__ == "__main__":
    directory = Path(sys.argv[1])
    rows = [json.loads(line) for line in (directory/"transcript.jsonl").read_text().splitlines()]
    result = audit(rows)
    (directory/"interruption-checks.json").write_text(json.dumps(result, indent=2)+"\n")
    print("Matched all four answers during active replay", [r["delay_ms"] for r in result["replies"]])
