#!/usr/bin/env python3
"""Summarize compare.py evidence after reviewing the first lines for correctness."""

import argparse
import json
import math
import os
from pathlib import Path
from statistics import median

ROOT = Path("/var/tmp")
ARMS = ("control", "notes", "direct", "opus")
CATEGORIES = ("conversation", "lookup", "pivot", "short")


def stats(values):
    samples = sorted(values)
    if not samples:
        return {"n": 0, "median": None, "p95": None}
    return {
        "n": len(samples),
        "median": round(median(samples), 4),
        "p95": samples[math.ceil(len(samples) * 0.95) - 1],
    }


def grouped(group):
    result = {}
    for arm in ARMS:
        times = [c["arms"][arm] for c in group if c["arms"][arm]["useful"]]
        delta = [
            c["arms"][arm]["text_s"] - c["arms"]["control"]["text_s"]
            for c in group
            if c["arms"][arm]["useful"] and c["arms"]["control"]["useful"]
        ]
        result[arm] = {
            "text": stats(r["text_s"] for r in times),
            "sound_est": stats(r["sound_est_s"] for r in times),
            "paired_text_delta": stats(delta),
            "paired_wins": sum(x < 0 for x in delta),
        }
    return result


def lead(case):
    events = case["speech"]
    return {
        k: [-e["offset_s"] for e in events if e["event"] == v and e.get("tool") != "delegate"]
        for k, v in (
            ("read_starts", "tool_start"),
            ("read_finishes", "tool_finish"),
            ("children", "child_spawn"),
        )
    }


def report(run, misses):
    lines = [
        "# Four ways to answer a Fluid turn",
        "",
        (
            "Eight paired synthetic turns, one observation per arm and turn. All times are seconds from the final word. "
            "Each includes the 1.6 s phone gate. First useful text means the full first useful line. "
            "No audio was generated. Estimated sound adds 1.3 s below 200 characters, 6 s at 800 or more, "
            "and linear interpolation in between."
        ),
        "",
        (
            "Control and notes use separate warm long-context Neon High sessions. Direct uses the warm Neon High "
            "researcher, initially seeded with the latest 60,000 characters. Opus uses the identical full synthetic history via its long-context option. "
            "Reported tokens differ between models. All arms retain earlier benchmark turns within their own history."
        ),
        "",
        (
            "The notes and direct arms share each timed research pass. Notes gets the snapshot as of speech end. "
            "Direct checks the final words in the research session, then copies the exchange to a separate long-context "
            "Neon session after the timer. The other arms replay from the same end point serially. "
            "The benchmark uses real subscription processes and a read-only tool broker. It does not measure Host admission, live ASR, playback, or a production approval system."
        ),
        "",
    ]
    cases = run["cases"]
    for name, c in cases.items():
        c["lead_s"] = lead(c)
        for arm, t in c["arms"].items():
            t["useful"] = f"{name}/{arm}" not in misses
    contexts = {}
    for name, entries in run["seeds"].items():
        last = entries[-1]
        contexts[name] = last.get("totalTokens") or sum(
            last.get(k, 0)
            for k in (
                "input_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
                "output_tokens",
            )
        )
    run["warm_tokens"] = contexts
    lines.append(
        "Reported token totals at the end of warm-up were "
        + ", ".join(f"{a} {n:,}" for a, n in contexts.items())
        + "."
    )
    lines.extend(["", "## Work during speech", ""])
    for name, c in cases.items():
        events = c["speech"]
        c["pre_end"] = {key: sum(v > 0 for v in values) for key, values in c["lead_s"].items()}
        c["pre_end"]["model_passes"] = sum(
            e["event"] == "model_start" and e["offset_s"] < 0 for e in events
        )
        c["direct_gate_overrun_s"] = round(
            next(e["offset_s"] for e in c["arms"]["direct"]["timeline"] if e["event"] == "dispatch")
            - 1.6,
            4,
        )
        q = c["pre_end"]
        c["draft_delivered"] = c["brief"]["draft"].strip() not in ("", "WAIT")
        c["copy_acknowledged"] = c["main_copy"]["ack"].strip() == "STORED"

        lines.append(
            f"- {name} — {q['model_passes']} model requests, {q['read_starts']} reads started, "
            f"{q['read_finishes']} finished, {q['children']} child sessions opened. "
            f"Direct dispatch lag past gate {c['direct_gate_overrun_s']} s."
        )
    lines.extend(
        [
            "",
            (
                "A pass can run past the gate and delay the direct reply. A tool batch that finishes after "
                "speech end exits the research loop before sending its results back to the helper, so a second lookup "
                "can occur. The notes arm receives completed receipts and the final draft only if ready at cutoff. "
                "The JSON records every pass, including earlier candidate lines."
            ),
            "",
        ]
    )
    lines.append(
        f"Usable text drafts reached notes on {sum(c['draft_delivered'] for c in cases.values())} turns. "
        f"Receipts reached it on {sum(bool(c['brief']['receipts']) for c in cases.values())} turns. "
        f"The separate main session acknowledged {sum(c['copy_acknowledged'] for c in cases.values())} copies. "
        "This measures the cutoff policy. It cannot establish the benefit of retaining an earlier draft."
    )
    lines.append("")
    run["groups"] = {}
    lines.append("## Paired results")
    lines.append("")
    for category in (*CATEGORIES, "all"):
        group = [c for c in cases.values() if category == "all" or c["category"] == category]
        s = grouped(group)
        run["groups"][category] = s
        lines.extend([f"### {category.capitalize()} ({len(group)} turns)", ""])
        for a, r in s.items():
            v = r["text"]
            lines.append(
                f"- {a} — median {v['median']} s, p95 {v['p95']} s, estimated sound median "
                f"{r['sound_est']['median']} s, median paired text delta {r['paired_text_delta']['median']} s, "
                f"{v['n']}/{len(group)} useful."
            )
        lines.append("")
    eligible = [a for a in ARMS if run["groups"]["all"][a]["text"]["n"] == len(cases)]
    if eligible:
        best = min(eligible, key=lambda a: run["groups"]["all"][a]["text"]["median"])
        overall = run["groups"]["all"][best]
        lines[2:2] = [
            (
                f"**{best}** had the lowest median among arms with eight useful replies, "
                f"{overall['text']['median']} s to text and {overall['sound_est']['median']} s to estimated sound. "
                f"It beat control on {overall['paired_wins']}/8 paired turns."
            ),
            "",
        ]
    lines.extend(
        [
            (
                "Negative paired deltas are faster than control. Nearest-rank p95 is the observed maximum here. "
                "A single turn cannot establish a typical latency or a reliable tail."
            ),
            "",
            "## Evidence by turn",
            "",
        ]
    )
    for name, c in cases.items():
        lines.extend([f"### {name} ({c['duration_s']} s speech)", "", c["final"], ""])
        for a in ARMS:
            t = c["arms"][a]
            flag = "" if t["useful"] else " (miss, excluded from useful timings)"
            lines.append(
                f"- {a} — {t['text_s']} s text, {t['sound_est_s']} s estimated sound{flag}. {t['answer']}"
            )
        lines.append("")
        for e in c["speech"]:
            if e["event"] in ("tool_start", "tool_finish", "child_spawn"):
                lines.append(
                    f"- {e['offset_s']:+.3f} s from last word, {e['role']} {e['event']} {e.get('tool', '')} {e['id']}."
                )
        lines.append("")
    lines.extend(
        [
            "## Measurement limits",
            "",
            (
                "Scheduled partials every 2.5 s are synthetic. The helper takes the latest snapshot when available. "
                "Tool and model events are observed on the monotonic clock. Child sessions execute serially. "
                "The scenario-specific read allowance is fixed, and the model chooses tools and delegation. "
                "No speculative main call was scheduled. This is separate from a live Host busy-state test. "
                "The prewarmed helper still consumes subscription capacity. Review the raw timelines for timing and missed evidence."
            ),
        ]
    )
    return "\n".join(lines) + "\n"


def save(name, value):
    path = ROOT / ("fluid-call-sim-" + name)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(
        value if isinstance(value, str) else json.dumps(value, ensure_ascii=False, indent=2) + "\n"
    )
    tmp.replace(path)


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--miss", action="append", default=[], help="Exclude an incorrect first line as scenario/arm"
    )
    args = parser.parse_args()
    run = json.loads((ROOT / "fluid-call-sim-results.json").read_text())
    cases = run["cases"]
    if len(cases) != 8 or any("main_copy" not in c for c in cases.values()):
        raise SystemExit("incomplete replay")
    for c in cases.values():
        assert set(c["arms"]) == set(ARMS)
        assert c["main_copy"]["lines"] == [
            {"Heard": c["final"]},
            {"Given": c["arms"]["direct"]["answer"]},
        ]
        for t in c["arms"].values():
            (dispatch,) = [e for e in t["timeline"] if e["event"] == "dispatch"]
            assert dispatch["offset_s"] >= 1.6 and t["text_s"] >= dispatch["offset_s"]
            assert t["answer"].strip()
        starts = [e["id"] for e in c["speech"] if e["event"] == "tool_start"]
        ends = [e["id"] for e in c["speech"] if e["event"] == "tool_finish"]
        assert sorted(starts) == sorted(ends)
    text = report(run, args.miss)
    save("results.json", run)
    save("summary.md", text)
    save(
        "flagship-trace.json",
        dict(
            scenario="sources",
            clock="offset_s relative to last word. Separate serial replays, shared pre-EOS research, estimated sound only.",
            **cases["sources"],
        ),
    )


if __name__ == "__main__":
    main()
