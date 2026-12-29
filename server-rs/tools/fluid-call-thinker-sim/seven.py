#!/usr/bin/env python3
"""Publish the merged, scored seven-arm report and the preselected timeline."""

import json
import os

from compare import ARMS, GATE, NEON, OPUS, OUT
from extend import EXTRA
from grade import GRADES
from report import CATEGORIES, save, stats

ALL = (*ARMS, *EXTRA)
NAMES = {
    "control": "High, long",
    "notes": "High, notes",
    "direct": "High, direct helper",
    "opus": "Opus 5.6, long",
    "medium": "Medium, long",
    "low": "Low, long",
    "short_high": "High, short",
}
COLD = (1.2, 1.7)
ARCHITECTURE = [
    "Support the speaker’s actual workspace, including a home directory with no Git repository. Require a Git repository only for Git operations.",
    "Select the thinker’s provider, model and effort independently of the speaker. Support AGY and other configured subscription providers without a Claude-only gate. Respect provider binding, cloud policy and account limits.",
    "Give the helper and its children real local, Git, Host and web research tools. Enforce a read-only profile in the Host. Hold spending, deletion, messages and external changes for separate explicit approval of the exact action, recipients and text.",
    "Keep research off the main lane. Validate drafts against final words, reject obsolete tasks and preserve usable evidence at handoff. A cold start during speech can overlap capture. Test the actual Host and audible onset before release.",
]


def cold(arm, seconds):
    if arm == "opus" or seconds is None:
        return None
    return [round(seconds + x, 4) for x in COLD]


def aggregate(group, arm):
    trials = [c["arms"][arm] for c in group]
    useful = [t for t in trials if t["correct"]]
    delta = [
        round(t["text_s"] - c["arms"]["control"]["text_s"], 4)
        for c, t in zip(group, trials, strict=True)
        if t["correct"] and c["arms"]["control"]["correct"]
    ]
    text = stats(t["text_s"] for t in useful)
    sound = stats(t["sound_est_s"] for t in useful)
    return {
        "correct": len(useful),
        "total": len(group),
        "score": f"{len(useful)}/{len(group)}",
        "text": text,
        "sound_est": sound,
        "all_response_text": stats(t["text_s"] for t in trials),
        "cold_text_median_s": cold(arm, text["median"]),
        "cold_sound_median_s": cold(arm, sound["median"]),
        "paired_text_delta": stats(delta),
        "paired_wins": sum(x < 0 for x in delta),
        "verified_lookups": sum(t.get("evidence_verified", False) for t in useful),
    }


def summarize(run):
    cases = run["cases"]
    run["grading"]["context_limit"] = (
        "Judges saw the standalone confirmation. Responders retained the prior morning-walk exchange. "
        "A reference to that exchange can be valid in conversation even when the standalone grade is a miss."
    )
    run["groups"] = {}
    run["architecture_notes"] = ARCHITECTURE
    run["cold_estimate"] = {
        "agy_acp_chat_lane": False,
        "source": "supplied production setting and startup range",
        "added_s": COLD,
        "gate_already_included_s": GATE,
        "method": "One post-speech cold AGY bind per Neon responder. Direct is a what-if if started cold at the endpoint. A warm helper may hide it. No Claude estimate.",
        "processes": "One persistent AGY ACP process per round, separate sessions for each arm. One persistent Claude CLI for Opus. Children used fresh Neon High sessions. Model calls were serial at nice 19.",
    }
    for c in cases.values():
        assert set(c["arms"]) == set(ALL)
        for a, t in c["arms"].items():
            assert t["gate_s"] == GATE and t["text_s"] >= GATE and type(t["correct"]) is bool
            t["cold_text_est_s"] = cold(a, t["text_s"])
            t["cold_sound_est_s"] = cold(a, t["sound_est_s"])
    for category in (*CATEGORIES, "all"):
        group = [c for c in cases.values() if category == "all" or c["category"] == category]
        run["groups"][category] = {arm: aggregate(group, arm) for arm in ALL}
    short = [
        e["usage"]["totalTokens"]
        for c in cases.values()
        for e in c["arms"]["short_high"]["timeline"]
        if e["event"] == "model_done" and e["role"] == "short_high"
    ]
    run["extension"]["peak_short_total_tokens"] = max(short)
    assert max(short) <= 60000


def fmt(x):
    return f"{x:.3f}" if x is not None else "n/a"


def span(pair):
    return "n/a" if pair is None else "–".join(map(fmt, pair))


def render(run):
    cases = run["cases"]
    groups = run["groups"]
    ext = run["extension"]
    labels = {
        "conversation": "Ordinary conversation",
        "lookup": "Lookups",
        "pivot": "Mid-sentence correction",
        "short": "One-second confirmation",
        "all": "All eight paired turns",
    }
    lines = ["# Seven ways to answer a Fluid turn", ""]
    for name in ("conversation", "lookup", "all"):
        full = [a for a, r in groups[name].items() if r["correct"] == r["total"]]
        if full:
            fastest = min(full, key=lambda a: groups[name][a]["text"]["median"])
            s = groups[name][fastest]
            lines.append(
                f"- **{labels[name]}** — {NAMES[fastest]} was fastest among fully correct arms, "
                f"{s['score']} correct at {fmt(s['text']['median'])} s median warm text."
            )
    lines.extend(
        [
            "",
            (
                "Each scenario ran once per arm. The original four arms and the three new arms ran in successive rounds. "
                "This is a small paired sample, with no repeats to distinguish model effects from changing service load."
            ),
            "",
            "## How to read the timings",
            "",
            run["cold_estimate"]["processes"],
            "",
            (
                "Seconds start at the last word and include the 1.6 s phone gate. The measured point is the complete first line. "
                "Medians and nearest-rank p95 use correct answers. The JSON also retains every raw response, including misses. "
                "The paired delta is the median of individual differences against High long on mutually correct trials. "
                "Estimated sound adds 1.3 s below 200 characters, 6 s at 800 or more and interpolates in between. No audio was played."
            ),
            "",
            (
                "The supplied production setting is `agy_acp_chat_lane = false`. Cold ranges add the supplied 1.2–1.7 s "
                "once to the measured warm Neon responder. A direct helper already running during speech could hide that cost. "
                "No cold estimate was supplied for Opus. Startup, prompt caching and prior chat shape may differ in production."
            ),
            "",
            f"First AGY process creation through model binding in the add-on took {ext['observed_first_bind_s']:.4f} s (one observation). "
            f"All long arms received the same {run['history_chars']:,} synthetic characters. CLI warm-up totals were "
            + ", ".join(f"{a} {run['warm_tokens'][a]:,}" for a in ALL)
            + ". "
            f"Short High started with the last 60,000 characters and peaked at {ext['peak_short_total_tokens']:,} reported tokens.",
            "",
        ]
    )
    for category, g in groups.items():
        lines.extend(["## " + labels[category], ""])
        for arm, r in g.items():
            verified = (
                f", {r['verified_lookups']}/{r['total']} with verified tool evidence"
                if category == "lookup"
                else ""
            )
            lines.append(
                f"- **{NAMES[arm]}** — {r['score']} correct{verified}, {fmt(r['text']['median'])} s warm text "
                f"(p95 {fmt(r['text']['p95'])}), {span(r['cold_text_median_s'])} cold text, "
                f"{fmt(r['sound_est']['median'])} warm sound, {span(r['cold_sound_median_s'])} cold sound. "
                f"Paired text delta {fmt(r['paired_text_delta']['median'])} s."
            )
        lines.append("")
    lines.extend(
        [
            "## Correctness and evidence",
            "",
            run["grading"]["context_limit"],
            "",
            (
                f"Two fresh subscription sessions ({OPUS} and {NEON}) each reviewed 35 randomly ordered responses. "
                "Judges saw only opaque IDs, final utterances and answers, with the verified pivot fact supplied. Both had to pass the response. "
                "No arm labels, timing, drafts, reasoning or tool traces went to either judge. Identical responses can recur. "
                "These are model judgments and include each model family evaluating some of its own outputs."
            ),
            "",
            (
                "Lookup answers were checked against the actual constants, the installed Host receipt and the [official release page](https://www.python.org/downloads/release/python-3130/). "
                "The required answers were 20, 45 and 600 seconds, installed contract 335 and checkout contract 336, and 2024-10-07. "
                "The independent proof count checks use of the requested tools, including child Git work. The pivot asks only for 64."
            ),
            "",
            (
                "The two helper variants shared timed partials. The notes cutoff yielded four receipt-bearing snapshots and no usable text drafts. "
                "This cannot settle the benefit of preserving earlier drafts. Direct paid for any pass that ran beyond the gate. "
                "Eight copies were acknowledged by the separate main session after timing. The short confirmation had no speculative calls. "
                "The harness exercised a restricted tool broker and did not measure live Host busy state, microphone input or playback."
            ),
            "",
            "## Architecture before implementation",
            "",
            *["- " + s for s in ARCHITECTURE],
            "",
            "## Individual answers",
            "",
        ]
    )
    for name, c in cases.items():
        lines.extend(["### " + name, "", c["final"], ""])
        for arm in ALL:
            t = c["arms"][arm]
            mark = "correct" if t["correct"] else "miss"
            lines.append(
                f"- {NAMES[arm]} — {mark}, {t['text_s']:.4f} s warm, {span(t['cold_text_est_s'])} cold. {t['answer']}"
            )
            if not t["correct"]:
                for vote in t.get("blind", []):
                    lines.append("  - Blind review — " + vote["reason"])
        lines.append("")
    return "\n".join(lines) + "\n"


def main():
    os.umask(0o077)
    run = json.loads(GRADES.read_text())
    summarize(run)
    text = render(run)
    trace = json.loads((OUT / "fluid-call-four-flagship-trace.json").read_text())
    trace.update(run["cases"]["sources"])
    save("results.json", run)
    save("summary.md", text)
    save("flagship-trace.json", trace)


if __name__ == "__main__":
    main()
