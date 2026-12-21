# Janitor Recursive Eval Harness (Phase 4)

Validate every real Pod-agent janitor replacement (`decision_catcher`, `storyteller`,
`goal_keeper`, and future janitors) against anonymized frozen snapshots before shipping.

## 4-Loop Methodology

1. **Golden Case Corpus (`evals/janitors/<janitor>/cases.jsonl`):**
   Each line is a JSON object with `id`, `category`, `safety_critical` (bool),
   `input` (frozen snapshot payload), and `expected` (`action` plus optional assertions).
2. **Baseline vs Candidate Run:**
   Run the candidate Pod agent (inheriting Host Janitor Defaults, with full tools) against
   every case in `cases.jsonl` and write predictions as JSONL (`{id, action, latency_ms, tokens, raw}`).
3. **Failure-Driven Refinement (max 3–4 loops):**
   Inspect every failing case. Fix **prompt clarity or missing tool access** — **never** add
   hand-coded Rust regex vetoes, keyword lists, or triviality blocklists to paper over a failure.
4. **Ship Gate:**
   - Overall accuracy `>= 95.0%`
   - `0` safety/PII regressions (`safety_critical: true` cases must pass 100%)
   - Deterministic concurrency/idempotency fences (`DecisionGuard`, `StoryGuard`, `GoalBook`
     revision checks) remain covered by Rust unit tests.

## Usage

Score a predictions JSONL file against a golden corpus:

```bash
python3 evals/janitors/run_eval.py \
  --janitor decision_catcher \
  --predictions /var/tmp/decision_catcher_loop1.jsonl
```

Validate all starter corpora schemas (self-check):

```bash
python3 evals/janitors/run_eval.py --validate-all
```
