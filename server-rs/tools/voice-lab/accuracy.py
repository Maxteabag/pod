"""Compare returned tokens to the known synthetic prompt, counting failed turns."""

import argparse
import json
import re
import unicodedata
from pathlib import Path

from fixtures import PHRASES


def words(text):
    normalized = unicodedata.normalize("NFC", text).casefold()
    return re.findall(
        r"[^\W_]+(?:'[^\W_]+)*", re.sub(r"\[[^\]]*\]", "", normalized).replace("’", "'")
    )


def distance(expected, actual):
    prior = list(range(len(actual) + 1))
    for i, a in enumerate(expected, 1):
        current = [i]
        for j, b in enumerate(actual, 1):
            current.append(min(prior[j] + 1, current[-1] + 1, prior[j - 1] + (a != b)))
        prior = current
    return prior[-1]


def score(record):
    language, parts = PHRASES[record["phrase"]]
    if language != record["language"]:
        raise ValueError("language differs from generated prompt")
    expected = words(" ".join(text for _, text in parts))
    actual = words(record.get("recognized", ""))
    errors = distance(expected, actual)
    return {
        "words": len(expected),
        "returned": len(actual),
        "errors": errors,
        "exact": not errors,
        "timed": bool(record["timed"]),
        "language": language,
        "intent": bool(record["intentMatch"]),
    }


def aggregate(rows):
    total = sum(r["words"] for r in rows)
    errors = sum(r["errors"] for r in rows)
    if not total:
        raise ValueError("no reference words")
    return {
        "attempts": len(rows),
        "timed": sum(r["timed"] for r in rows),
        "wordErrors": errors,
        "referenceWords": total,
        "wordErrorRate": round(errors / total, 5),
        "exact": sum(r["exact"] for r in rows),
        "correctIntent": sum(r["intent"] for r in rows),
        "intentWithTextErrors": sum(r["intent"] and not r["exact"] for r in rows),
    }


def summarize(source, mode=None):
    rows = []
    seen = set()
    for line in source.read_text().splitlines():
        raw = json.loads(line)
        entries = raw if isinstance(raw, list) else [raw]
        selected = [r for r in entries if mode is None or r["mode"] == mode]
        if len(selected) != 1:
            raise ValueError("choose exactly one arm per attempt")
        record = selected[0]
        signature = tuple(record[key] for key in ("seed", "phrase", "noise", "snr"))
        if signature in seen:
            raise ValueError("duplicate utterance")
        seen.add(signature)
        if not record["timed"] and record.get("recognized"):
            raise ValueError("nonempty transcript on an untimed response")
        rows.append(score(record))
    report = {"all": aggregate(rows)}
    for lang in sorted({r["language"] for r in rows}):
        report[lang] = aggregate([r for r in rows if r["language"] == lang])
    if any(r["timed"] for r in rows):
        report["timed"] = aggregate([r for r in rows if r["timed"]])
    return report


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("source", type=Path)
    p.add_argument("--mode", choices=["batch", "stream"])
    print(json.dumps(summarize(**vars(p.parse_args())), indent=2))
