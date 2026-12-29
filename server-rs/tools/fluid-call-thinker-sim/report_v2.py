"""Render the paired replay, all trials including misses. No model requests."""
from collections import defaultdict
from copy import deepcopy
import json
from math import ceil
import os
from pathlib import Path
from statistics import mean, median

from grade_v2 import GRADED, check
from replay_v2 import ARMS, PREFIX, write


PHONE_SIGNAL_S = 0.8
ROUND_ONE = (
    "In the original Neon experiment (round 1, before these three Opus repeats), "
    "only Notes lost drafts at handoff. Direct retained drafts in its own helper session. "
    "On ordinary conversation Direct spent 3.45–4.63 s validating, measured from dispatch "
    "to the first complete line. These historical timings are excluded from the Opus figures."
)


def same_start(trial):
    # Direct's raw text_s already includes the release hold. Preserve its
    # measured validation interval, including any cancellation overhead.
    duration = trial["validation_s"]
    if duration is None:
        duration = round(trial["text_s"] - trial["dispatch_s"], 4)
    gate = trial["gate_s"]
    fair = max(gate, round(PHONE_SIGNAL_S + duration, 4))
    return dict(model_time_s=duration, fair_08_s=fair, fair_00_s=max(gate, duration),
                fair_08_sound_est_s=round(fair + trial["tts_est_s"], 4))


def distribution(values):
    if not values:
        return None
    ordered = sorted(values)
    return dict(median=round(median(values), 4), p95=ordered[ceil(.95 * len(ordered)) - 1])


def summarize(rows):
    n = len(rows)
    hits = sum(t["draft_delivered"] for t in rows)
    kept = sum(t["draft_kept"] for t in rows)
    helper = rows[0]["arm"] != "opus_alone"
    verified = [t["evidence_verified"] for t in rows if t["evidence_verified"] is not None]
    metrics = {name: distribution([t[name] for t in rows if t[name] is not None])
               for name in ("fair_08_s", "fair_00_s", "model_time_s", "fair_08_sound_est_s",
                            "text_s", "dispatch_s", "validation_s", "quality_score", "sound_est_s")}
    return dict(**metrics, total=n, correct=sum(t["correct"] for t in rows),
                quality_mean=round(mean(t["quality_score"] for t in rows), 3),
                draft_hits=hits, draft_hit_rate=hits/n if helper else None,
                draft_kept=kept, draft_kept_rate=kept/hits if hits else None,
                stale_pivot_leaks=sum(t.get("stale_pivot_leak", False) for t in rows),
                stale_drafts_corrected=sum(t.get("stale_draft_corrected", False) for t in rows),
                wrong_pivots=sum("stale_pivot_leak" in t and not t["correct"] for t in rows),
                verified=sum(verified), evidence_total=len(verified),
                correct_with_evidence=sum(t["correct"] and t["evidence_verified"] is not False for t in rows))


def render(metrics):
    def pair(name):
        s = metrics[name]
        return f"{s['median']:.3f}/{s['p95']:.3f}" if s else "n/a"

    def rate(name):
        value = metrics[name]
        return f"{value:.0%}" if value is not None else "n/a"

    m = metrics
    details = (f"**{pair('fair_08_s')} s** at 0.8 s, {pair('fair_00_s')} s at 0.0 s, "
               f"raw {pair('text_s')} s, {m['correct']}/{m['total']} correct, "
               f"quality {pair('quality_score')} (mean {m['quality_mean']:.2f}), "
               f"estimated sound at 0.8 s start {pair('fair_08_sound_est_s')} s")
    if m["validation_s"]:
        details += f", validation {pair('validation_s')} s"
    if m["draft_hit_rate"] is not None:
        details += f", draft hits {rate('draft_hit_rate')}, kept {rate('draft_kept_rate')}"
    if m["evidence_total"]:
        details += f", evidence {m['verified']}/{m['evidence_total']}"
    return details


def main():
    os.umask(0o077)
    run = json.loads(GRADED.read_text())
    check(run)
    assert len(run["judges"]) == 2
    trace = dict(scenario="timeline", repeat=1, truth=run["config"]["truth"]["expected"]["timeline"],
                 case=deepcopy(run["rounds"][0]["cases"]["timeline"]))
    groups = defaultdict(lambda: defaultdict(list))
    scenarios = defaultdict(lambda: defaultdict(list))
    exceptions = []
    for number, block in enumerate(run["rounds"], 1):
        for key, case in block["cases"].items():
            for arm, t in case["arms"].items():
                assert len(t["blind"]) == 2
                t.update(same_start(t))
                groups[case["category"]][arm].append(t)
                groups["all"][arm].append(t)
                scenarios[key][arm].append(t)
                if not t["correct"] or t["evidence_verified"] is False:
                    reason = [v["reason"] for v in t["blind"] if not v["correct"] or v["stale"]]
                    if t["evidence_verified"] is False:
                        reason.append("Missing required tool evidence")
                    exceptions.append(f"- Round {number}, {key}, {arm} — {t['answer']} ({' / '.join(reason)})")
            if case["main_copy"]["ack"].strip() != "STORED":
                exceptions.append(f"- Round {number}, {key} — copy acknowledgment {case['main_copy']['ack']!r}")
    for name, source in (("summary", groups), ("by_scenario", scenarios)):
        run[name] = {cat: {arm: summarize(bucket[arm]) for arm in ARMS} for cat, bucket in source.items()}
    categories = run.pop("summary")
    summary = {"all": categories["all"], **categories}
    methodology = dict(
        primary="fair_08_s", start_s=PHONE_SIGNAL_S, gate_s=1.6,
        model_time_s="Alone and Notes use text_s - dispatch_s. Direct uses validation_s.",
        fair_08_s="max(1.6, 0.8 + model_time_s)",
        fair_00_s="max(1.6, model_time_s)",
        assumption="Per-reply estimates hold model and tool duration fixed. Raw text_s retains observed dispatch.",
        historical_round_one=ROUND_ONE,
        historical_source="fluid-call-seven-raw.json, direct text_s minus dispatch offset_s",
        historical_direct_validation_s=dict(picnic=4.2156, focus=4.6320, walking=3.4461),
    )
    direct = groups["all"]["opus_direct"]
    cases = [case for block in run["rounds"] for case in block["cases"].values()]
    interrupted = [case for case in cases if any(
        event["event"] == "pass_interrupted" for event in case["speech"])]
    run["handoffs"] = dict(
        interrupted=len(interrupted),
        preserved_after_interrupt=sum(bool(case["brief"]["draft"]) for case in interrupted),
        acknowledged=sum(case["main_copy"]["ack"].strip() == "STORED" for case in cases),
        validated_by_gate=sum(t["validation_s"] <= t["gate_s"] for t in direct),
        fair_08_validated_by_gate=sum(t["fair_08_s"] == t["gate_s"] for t in direct),
    )
    handoffs = run["handoffs"]
    run["host_by_round"] = [b["cases"]["host"]["expected"] for b in run["rounds"]]
    lines = [
        "# Opus 5.6 with the same 0.8 s phone signal for all arms",
        "",
        "Estimated text release after the last word, median / p95 across 36 replies per arm",
        "",
        *[f"- **{arm}** — {summary['all'][arm]['fair_08_s']['median']:.3f} / "
          f"{summary['all'][arm]['fair_08_s']['p95']:.3f} s" for arm in ARMS],
        "",
        "These are recalculations from stored timestamps. SileroListener signals after 0.8 s "
        "of silence and allows another 0.8 s for retraction. We hold each reply's duration fixed "
        "and apply the 1.6 s text release gate before computing medians and p95s. "
        "The reference assumes all arms start at the last word (0.0 s).",
        "",
        methodology["model_time_s"] + " The 0.8 s estimate is max(1.6, 0.8 + model_time_s). "
        "The 0.0 s reference is max(1.6, model_time_s). "
        f"With the 0.8 s start, {handoffs['fair_08_validated_by_gate']}/{len(direct)} "
        "Direct validations would finish by the gate.",
        "",
        "## Reading the results",
        "",
        "Three independent rounds, 12 synthetic scenarios, 108 text replies. "
        "Each category has nine replies per arm. Times and quality show median / nearest-rank p95 "
        "over all repeats, including misses. With nine observations p95 is the maximum.",
        "",
        "Raw text times include unequal starts and overstate Direct's advantage. In the replay, "
        "Direct started validation at speech end. Alone and Notes dispatched at the simulated gate. "
        "Sound is an estimate only. No audio was generated or measured. The estimate adds 1.3 s "
        "through 200 characters, rising linearly to 6 s at 800 characters.",
        "",
        f"In the raw run, Direct dispatch after the last word ranged from {min(t['dispatch_s'] for t in direct):.4f} "
        f"to {max(t['dispatch_s'] for t in direct):.4f} s including cancellation. "
        f"{sum(t['validation_s'] <= t['gate_s'] for t in direct)}/{len(direct)} validations finished by the gate.",
        "",
        f"Trailing passes were interrupted in {len(interrupted)} turns. "
        f"{handoffs['preserved_after_interrupt']} retained a completed draft. "
        f"The main session acknowledged {handoffs['acknowledged']}/{len(cases)} Direct copies.",
        "",
        "The two independent judges (Opus 5.6 and Neon High) received separately shuffled random IDs, "
        "utterances, fixture truth where available and answers only. Both must pass. Quality is their "
        "mean per answer on a 1–5 scale. Evidence counts are separate from spoken correctness. "
        "A stale leak counts if either judge flags the answer. A clean correction requires both to "
        "flag the hidden draft as stale, a changed answer and a correct final result. Wrong pivots include leaks.",
        "",
        "Installed Host receipts by round (the first number in each answer) — "
        + ", ".join(b["cases"]["host"]["installed"] for b in run["rounds"])
        + ". Each round uses its own verified version. The checkout contract was "
        + str(run["config"]["truth"]["definitions"]["HOST_CONTRACT"]["value"]) + ".",
        "",
        "Draft hits count available non-WAIT drafts per turn. Kept is exact reuse among hits. "
        "A rewrite may retain the same meaning. Neither metric controls validation.",
        "",
        ROUND_ONE,
    ]
    for cat in ("conversation", "lookup", "recall", "pivot", "all"):
        lines.extend(["", "## " + cat.capitalize(), ""])
        for arm in ARMS:
            m = summary[cat][arm]
            line = f"- **{arm}** — " + render(m)
            if cat == "pivot":
                line += f", {m['stale_pivot_leaks']} stale leaks, {m['wrong_pivots']} wrong"
                if arm != "opus_alone":
                    line += f", {m['stale_drafts_corrected']} clean corrections"
            lines.append(line + ".")
    lines.extend(["", "## Scenario checks at the 0.8 s start", ""])
    for key, bucket in sorted(run["by_scenario"].items()):
        lines.append(f"- {key} — " + ", ".join(
            f"{arm} {bucket[arm]['correct']}/3, {bucket[arm]['fair_08_s']['median']:.3f} s median"
            for arm in ARMS))
    lines.extend(["", "## Misses and missing evidence", "", *(exceptions or ["None."]), "",
                  "## Scope", "",
                  "One subscription request at a time at nice 19. Each round starts with fresh speakers. "
                  "Alone, Notes and the copy recipient each start with 1,165,144 synthetic characters. "
                  "The speculative helper and its separate warm validator start with 60,000. "
                  "The validator receives the same frozen brief as Notes. A separate connection avoids "
                  "waiting for unfinished speculation. The exchange goes to the main copy recipient "
                  "outside the timing window. Warm context, sequential order and cache reuse can affect "
                  "timings. No causal comparison with older single-run results is implied.",
                  "", "The preselected trace is the first Oriole timeline replay, combining notes and web."])
    write(Path(f"{PREFIX}-results.json"), {"summary": summary, "timing": methodology, **run})
    write(Path(f"{PREFIX}-flagship-trace.json"), trace)
    Path(f"{PREFIX}-summary.md").write_text("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
