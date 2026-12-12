#!/usr/bin/env python3
"""Audit byte accounting and compare matched baseline and candidate captures."""

import argparse
import json
import math
import statistics
from collections import Counter, defaultdict
from pathlib import Path


def check(condition, reason):
    if not condition:
        raise ValueError(reason)


def label(row):
    if row["kind"] in ("http", "client-http"):
        return row["method"] + " " + row["name"]
    if row["kind"] == "ws":
        op = {1: "text", 2: "binary", 8: "close", 9: "ping", 10: "pong"}.get(
            row["name"], "continuation"
        )
        return "WS " + ("send " if row["up"] else "receive ") + op
    return "SSE" if row["kind"] == "sse" else row["kind"]


def bytes_of(rows):
    return {
        "count": len(rows),
        "down": sum(r["down"] for r in rows),
        "up": sum(r["up"] for r in rows),
        "total": sum(r["up"] + r["down"] for r in rows),
    }


def audit_handoff(rows, proof, n):
    check(
        6 <= n <= 80 and n == proof["sent"] == proof["stored"] and proof["ordered"],
        "unexpected handoff count or result",
    )
    check(
        proof["offline"] == {"packets": 0, "drops": 0, "bytes": 0}
        and proof["blocked"]["drops"] > 0
        and proof["blocked"]["packets"] == 0
        and proof["first_deferred"] == n - 1,
        "missing blackout",
    )
    stops = [1, n // 3, 2 * n // 3, n]
    check([r["accepted"] for r in proof["crashes"]] == stops, "incorrect restart boundaries")
    attempts = []
    order = [("http", "/log", "blackout")]
    transfers = []
    prior = 1
    drops = 0
    for route, (stage, stop) in enumerate(zip(proof["crashes"], stops), 2):
        expected = list(range(prior, stop + 1))
        check(
            stage["attempts"] == expected
            and stage["route"] == route
            and stage["saved"] == n - stop + 1,
            "pending queue or retry changed",
        )
        check(stage["loss"]["packets"] > 0 and stage["loss"]["drops"] >= 0, "bad counters")
        drops += stage["loss"]["drops"]
        attempts.extend(expected)
        for item in expected:
            transfers.append((route, item == stop))
            order.append(("client-http", "/send", f"hold-{stop}"))
        order.extend(
            [
                ("fault", "held-response-then-client-and-host-restart", f"hold-{stop}"),
                ("http", "/peers", "restarted"),
                ("http", "/log", f"post-restart-{stop}"),
            ]
        )
        prior = stop
    check(proof["attempts"] == attempts + [n], "missing or extra retry")
    last = proof["final_counters"]
    check(
        last["drops"] >= 0
        and last["packets"] > 0
        and last["drops"] + drops == proof["impaired_drops"] > 0,
        "missing replay loss",
    )
    posts = [r for r in rows if r["name"] == "/send"]
    check(
        all(
            r["kind"] == "client-http" and r["method"] == "POST" and r["status"] == 200
            for r in posts
        ),
        "invalid handoff send",
    )
    check(
        [(r["path_index"], r.get("withheld", False)) for r in posts] == transfers + [(6, False)],
        "wrong source or withheld response",
    )
    check(
        sum(r["up"] for r in posts) == proof["request_bytes"]
        and sum(r["down"] for r in posts) == proof["response_bytes"],
        "send byte mismatch",
    )
    order.extend(
        [
            ("client-http", "/send", "last-ack"),
            ("http", "/log", "final-check"),
            ("client-http", "/log", "final-check"),
        ]
    )
    actual = []
    for row in rows[1:]:
        if row["kind"] != "fault" and row["name"] not in ("/send", "/peers", "/log"):
            continue
        step = (row["kind"], row["name"], row["phase"])
        if row["name"] in ("/peers", "/log"):
            check(row["method"] == "GET" and row["status"] == 200, "bad post-restart read")
            # The verifier may read the same transcript until the turn is visible.
            if step[:2] == ("http", "/log") and actual and actual[-1] == step:
                continue
        actual.append(step)
    check(actual == order, "wrong restart, send or verification sequence")


def active_turns(capture):
    options = capture["options"]
    n = options["turns"]
    groups = defaultdict(list)
    for row in capture["records"]:
        if row["phase"] == "active":
            groups[row["turn"]].append(row)
    check(set(groups) == set(range(1, n + 1)), "incomplete turn coverage")
    page_ids = [None] * n
    if options.get("link_stats"):
        page_ids = capture["proof"]["page_ids"]
        used = [v for v in page_ids if v is not None]
        check(
            len(page_ids) == n
            and all(type(v) is int and v > 0 for v in used)
            and used == sorted(set(used))
            and page_ids[0] is None
            and bool(used) == (options["link_stats"] == "pages"),
            "bad carried page coverage",
        )
    for number, items in groups.items():
        http = Counter(label(r) for r in items if r["kind"] == "http")
        expected = [
            "POST /send",
            "GET /agents/snapshot",
            "POST /artifacts",
            "GET /artifacts",
            "POST /desktop-presence",
        ]
        page_id = page_ids[number - 1]
        if page_id is None:
            expected.append("GET /log")
        else:
            check(
                sum(
                    event.get("page") is True
                    and event["name"] == "transcript-updated"
                    and event.get("id") == page_id
                    for r in items
                    if r["kind"] == "sse"
                    for event in r["events"]
                )
                == 1,
                "missing or ambiguous transcript page",
            )
        check(http == Counter(expected), "unexpected turn requests")
    return [bytes_of(groups[i]) for i in range(1, n + 1)]


def link_totals(capture):
    from link_stats import FIELDS

    options = capture["options"]
    samples = capture["proof"]["counters"]
    check(options["link_stats"] in ("cursor", "pages") and len(samples) == 3, "bad counter series")
    for sample in samples:
        check(
            0 <= sample["begin"] <= sample["end"] < math.inf
            and all(type(sample[k]) is int and sample[k] >= 0 for k in FIELDS)
            and type(sample["stream_bytes"]) is int
            and sample["bytes"] == sample["rx_bytes"]
            and sample["packets"] == sample["rx_packets"],
            "invalid interface sample",
        )
    active_turns(capture)
    opens = [r for r in capture["records"] if r["phase"] == "open" and r["name"] == "/events"]
    initial = sum(
        r["down"] for r in capture["records"] if r["phase"] == "open" and r["kind"] == "sse"
    )
    check(
        len(opens) == 1
        and opens[0]["status"] == 200
        and opens[0]["down"] + initial == samples[0]["stream_bytes"],
        "unaccounted stream open",
    )
    result = {}
    for index, phase in enumerate(("idle", "active")):
        a, b = samples[index : index + 2]
        rows = [r for r in capture["records"] if r["phase"] == phase]
        check(
            a["end"] < b["begin"]
            and b["begin"] - a["end"] >= options["idle" if phase == "idle" else "seconds"] - 0.001
            and all(
                r["kind"] in ("http", "sse") and a["end"] <= r["t"] <= b["begin"] for r in rows
            ),
            "records outside the counter interval",
        )
        chunks = sum(r["down"] for r in rows if r["kind"] == "sse")
        check(b["stream_bytes"] - a["stream_bytes"] == chunks, "stream capture misses kernel bytes")
        values = {k: b[k] - a[k] for k in FIELDS}
        check(all(v >= 0 for v in values.values()), "interface counter reset")
        http = sum(row["kind"] == "http" for row in rows)
        if phase == "idle":
            check(
                not http
                and all(e["name"] in ("comment", "heartbeat") for r in rows for e in r["events"]),
                "non-idle traffic",
            )
        opens = 1 if http and options.get("reuse_http") else http
        check(opens == values["ActiveOpens"] == values["PassiveOpens"], "extra TCP connection")
        app = bytes_of(rows)["total"]
        check(
            values["bytes"] >= app and (not app or values["packets"] > 0),
            "interface traffic below application traffic",
        )
        result[phase] = {
            **values,
            "application": app,
            "requests": http,
            "seconds": (b["begin"] + b["end"] - a["begin"] - a["end"]) / 2,
        }
    return result


def audit(capture):
    rows = capture["records"]
    check(rows[0]["name"] == "/peers" and rows[0]["status"] == 200, "missing initial fixture check")
    tag_counts = Counter()
    for i, r in enumerate(rows):
        why = f"bad byte accounting in record {i}"
        check(all(type(r[x]) is int and r[x] >= 0 for x in ("up", "down")), why)
        if r["kind"] in ("http", "client-http"):
            check(r["down"] == r["headers"] + r["body"] and r["up"] > 0, why)
            if r["status"] == 304:
                check(r["body"] == 0, why)
            if r["status"] in (304, 226):
                tag_counts[r["status"]] += 1
        elif r["kind"] == "sse":
            check(r["down"] == len(f"{r['body']:x}") + 4 + r["body"] and not r["up"], why)
        elif r["kind"] == "ws":
            n = r["body"]
            extra = 0 if n < 126 else 2 if n < 65536 else 8
            check(bool(r["up"]) != bool(r["down"]), why)
            check(r["up"] + r["down"] == n + 2 + extra + (4 if r["up"] else 0), why)
        else:
            check(r["kind"] in ("attempt", "fault") and r["up"] == r["down"] == 0, why)
    proof = capture["proof"]
    if "sent" in proof:
        check(
            proof["sent"] == proof["stored"] and proof["lost"] == proof["duplicates"] == 0,
            "message conservation failed",
        )
    if capture.get("options", {}).get("handoff"):
        audit_handoff(rows, proof, capture["options"]["turns"])
    if capture.get("options", {}).get("stale_path"):
        timeout = proof["stale_path"]
        check(
            all(
                timeout["after_replay"][name] - timeout["before_replay"][name]
                == proof["counters"][name]
                >= 0
                for name in ("packets", "drops", "bytes")
            ),
            "replay counters include packets from another phase",
        )
        check(
            timeout["ordered"]
            and timeout["states"] == ["prepared", "inFlight", "unconfirmed"]
            and timeout["initial_drops"] > 0
            and proof["counters"]["drops"] > 0,
            "blackout or order proof missing",
        )
        check(
            proof["first"]["retryable_failures"] == 1
            and proof["first"]["deferred"] == proof["sent"] - 1
            and proof["replay"]["before"] == proof["replay"]["acknowledged"] == proof["sent"]
            and proof["replay"]["remaining"]
            == proof["verify"]["before"]
            == proof["verify"]["remaining"]
            == 0
            and proof["verify"]["received"] == proof["sent"],
            "bad replay counts after blackout",
        )
    if "exchanges" in proof:
        check(proof["unchanged_pcm"] and proof["metadata_preserved"], "audio mismatch")
        audio = [r for r in rows if r["phase"] == "voice" and r["name"] in (1, 2)]
        check(len(audio) == proof["exchanges"] * 2, "missing audio records")
    verified = {"revalidations": tag_counts[304], "deltas": tag_counts[226]}
    if capture.get("options", {}).get("link_stats"):
        verified["interface"] = link_totals(capture)
    return verified


def summarize(rows):
    groups = defaultdict(list)
    events = Counter()
    for r in rows:
        groups[label(r)].append(r)
        events.update(e["name"] for e in r.get("events", []))
    check(
        sum(e["decoded"] for r in rows for e in r.get("events", []))
        == sum(r["decoded"] for r in rows if r["kind"] == "sse"),
        "partial SSE frame",
    )
    series = {}
    for name, items in groups.items():
        data = bytes_of(items)
        data["body"] = sum(r.get("body", 0) for r in items)
        data["statuses"] = dict(Counter(str(r["status"]) for r in items if "status" in r))
        latencies = sorted(r["ms"] for r in items if "ms" in r)
        if latencies:
            data["median_ms"] = statistics.median(latencies)
            data["p95_ms"] = latencies[math.ceil(0.95 * len(latencies)) - 1]
        series[name] = data
    return dict(**bytes_of(rows), groups=series, events=dict(events))


def mixed_totals(capture):
    """Read the shared sender once on each side of a simultaneous comparison."""
    options, proof = capture["options"], capture["proof"]
    turns, elapsed = options["turns"], proof["seconds"]
    check(options["mixed"] and turns > 0 and elapsed > 0, "invalid paired workload")
    check(proof["matched_lists"] == 2 * turns and proof["stored"] == turns, "missing matched read")
    check([x["turn"] for x in proof["reads"]] == list(range(1, turns + 1)), "missing page decision")
    if options.get("client"):
        check(proof["swift"] == sum(x["carried"] for x in proof["reads"]), "unchecked Swift page")
    shared = {"POST /send", "POST /artifacts", "POST /desktop-presence"}
    output = {}
    for phase, name in (("cursor", "before"), ("pages", "after")):
        rows = [r for r in capture["records"] if r["phase"] in (phase, "shared")]
        groups = defaultdict(list)
        for r in rows:
            check((r["phase"] == "shared") == (label(r) in shared), "misclassified shared write")
            groups[r["turn"]].append(r)
        check(set(groups) == set(range(1, turns + 1)), "unexpected turn")
        for entry in proof["reads"]:
            expected = shared | {"GET /agents/snapshot", "GET /artifacts"}
            if phase == "cursor" or not entry["carried"]:
                expected.add("GET /log")
            actual = Counter(label(r) for r in groups[entry["turn"]] if r["kind"] != "sse")
            check(actual == Counter(expected), "unexpected reader traffic")
        result = summarize(rows)
        result["application_events"] = dict(
            Counter(
                event["name"]
                for row in rows
                for event in row.get("events", [])
                if event.get("id") is not None or event["name"] not in ("heartbeat", "comment")
            )
        )
        result["turns"] = [bytes_of(groups[n]) for n in range(1, turns + 1)]
        result["bytes_per_turn"] = result["total"] / turns
        result["bytes_per_minute"] = result["total"] * 60 / elapsed
        output[name] = result
    check(
        output["before"]["application_events"] == output["after"]["application_events"],
        "different event sets",
    )
    return output


def read(path):
    capture = json.loads(Path(path).read_text())
    verified = audit(capture)
    phases = defaultdict(list)
    for r in capture["records"]:
        phase = r["phase"]
        if r["kind"] == "attempt":
            phase = "incomplete"
        elif phase in ("lists", "repair") and r["kind"] == "http":
            phase = "fixture-write"
        phases[phase].append(r)
    options = capture["options"]
    proof = capture["proof"]
    data = dict(contract=capture["contract"], mobile=options["mobile"], **verified)
    data["phases"] = {phase: summarize(rows) for phase, rows in phases.items()}
    if options.get("mixed"):
        data["mixed"] = mixed_totals(capture)
    if "active" in phases:
        data["turns"] = active_turns(capture)
        data["bytes_per_turn"] = data["phases"]["active"]["total"] / options["turns"]
    for phase, elapsed in (
        ("idle", options.get("idle")),
        ("active", proof.get("seconds")),
        ("voice", proof.get("seconds")),
    ):
        if phase in phases and elapsed:
            measure = data["phases"][phase]
            measure["elapsed_seconds"] = elapsed
            measure["bytes_per_minute"] = measure["total"] * 60 / elapsed
    data["workload"] = {
        k: options.get(k, False)
        for k in (
            "agents",
            "turns",
            "seconds",
            "idle",
            "loss",
            "stale_path",
            "handoff",
            "reuse_http",
            "client",
            "frames",
            "paced",
            "lists",
            "observe_client",
            "resume",
            "paired",
            "pages",
            "mixed",
            "race",
            "interrupt",
        )
    }
    if options.get("link_stats"):
        data["stream"] = options["link_stats"]
        data["workload"]["link_stats"] = True
    return data


def compare(left, right):
    before, after = read(left), read(right)
    check(before["workload"] == after["workload"], "unmatched workloads")
    result = {}
    for phase, old in before["phases"].items():
        if phase in ("repair", "fixture-write", "incomplete") or phase not in after["phases"]:
            continue
        new = after["phases"][phase]
        if old["total"]:
            result[phase] = {
                "bytes_saved": old["total"] - new["total"],
                "percent_saved": round(100 * (1 - new["total"] / old["total"]), 3),
                "same_event_counts": old["events"] == new["events"],
            }
    return {"before": before, "after": after, "comparison": result}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path, nargs="?")
    args = parser.parse_args()
    value = compare(args.before, args.after) if args.after else read(args.before)
    print(json.dumps(value, indent=2, sort_keys=True))
