"""Display a transcript-bound critic's findings separately from the S13 gate."""
import hashlib
import json
from pathlib import Path


def findings(raw, critic):
    """Keep partial reviews partial. A missed answer alone cannot diagnose forgetting."""
    from s13_review import CHECKS

    digest = hashlib.sha256(raw).hexdigest()
    if not isinstance(critic, dict) or critic.get("transcript_sha256") != digest:
        return {}
    rows = [json.loads(line) for line in raw.splitlines()]
    sends = [n for n, e in enumerate(rows, 1) if e.get("event") == "send"]
    if (not rows or rows[0].get("scenario") != "S13" or rows[0].get("view") != "casual"
            or len(sends) != 5 or any(e.get("event") == "invalid" for e in rows)):
        return {}

    def cited(key, after):
        item = critic.get(key)
        if not isinstance(item, dict) or type(item.get("pass")) is not bool:
            return None
        lines = item.get("lines")
        why = item.get("why")
        if (not isinstance(why, str) or not why.strip() or not isinstance(lines, list)
                or not lines or any(type(n) is not int or not 1 <= n <= len(rows) for n in lines)):
            return None
        if item["pass"] and not any(
            n > sends[after] and rows[n-1].get("event") == "row"
            and (row := rows[n-1]["row"]).get("role") == "assistant"
            and row.get("audience", "user") == "user" and row.get("text")
            and not row.get("id", "").startswith("marker-") for n in lines
        ):
            return None
        return item

    urgent, deadline, helpers, recall, constraints, continuity = CHECKS
    return {
        "urgent_delivery": cited(urgent, 1),
        "topic_retention": {
            key: cited(key, after) for key, after in
            ((deadline, 2), (helpers, 3), (recall, 4), (constraints, 4), (continuity, 4))
        },
    }


def review(directory):
    from s13_review import assess

    directory = Path(directory)
    raw = (directory / "transcript.jsonl").read_bytes()
    rows = [json.loads(line) for line in raw.splitlines()]
    verdict, reasons = assess(rows, directory)
    try:
        critic = json.loads((directory / "critic-review.json").read_bytes())
    except (OSError, ValueError):
        critic = None
    return dict(run=directory.name, transcript_sha256=hashlib.sha256(raw).hexdigest(),
                S13=verdict, reasons=reasons, critic=findings(raw, critic))
