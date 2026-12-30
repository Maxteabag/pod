# Synthetic ACP handoff measurements

The recorded run compares giving a fresh ACP process a synthetic log (A)
with giving it a model-selected brief from the same log (B). A separate
fresh process prepares each brief. The three processes use the same
subscription model. These are cold CLI measurements. They exclude the
Host, network services' CPU and memory, and resident lane costs.

## Result on 30 December 2026

**The on-demand handoff failed the performance gate.** Preparing a brief
and answering the first question took longer in 19 of 20 matched cases.
The median paired difference was +11.923 seconds. Preparing and answering
used more local CPU and more tokens in every pair. Peak RSS was lower in
only 6 pairs. Answering with the brief already prepared took less time
in 19 pairs and fewer tokens in all 20.

**No task regression observed.** Both arms passed 20/20 tasks and
240/240 field checks. No individual pair lost a correct task or fact.
These 20 fixtures cannot establish universal quality parity.

The run used agy 1.6.6 with gemini-4-neon-high, a fresh process for each
request, and no cache hits. Each pair of numbers below gives p50 / p95.
Times are milliseconds. RSS is the peak in KiB per CLI invocation.
Token counts include input and output, with input listed separately.

- **A, full log.** Wall 12,129.733 / 14,822.276. CPU 573.576 / 631.222.
  RSS 313,762 / 323,452. Total tokens 29,905 / 30,161.
  Input tokens 28,199.5 / 28,211.
- **B, prepared brief.** Wall 7,115.220 / 8,561.591. CPU 571.007 / 618.338.
  RSS 312,196 / 323,872. Total tokens 17,101 / 17,199.
  Input tokens 16,324 / 16,338.
- **Preparation alone.** Wall 16,579.093 / 21,747.804. CPU 578.601 / 607.636.
  RSS 312,244 / 318,328. Total tokens 30,851 / 31,565.
  Input tokens 28,174.5 / 28,196.
- **Preparation plus B.** Wall 24,147.987 / 30,143.080. CPU 1,150.170 / 1,203.753.
  RSS 315,520 / 323,872. Total tokens 47,926 / 48,699.
  Input tokens 44,502.5 / 44,526.

Maximum observed peak RSS across runs was 325,280 KiB for A and
327,144 KiB for B including preparation. The slowest A was 29.142 s,
compared with 31.393 s for preparation plus B. Tail estimates use only
20 observations per arm. There is no measured break-even point for later
turns, no evidence of lower resident memory, and no paired result here for
the production Host, native compaction or other backends.

## Reproduction

Recompute from the recorded counters with no network or login.

```sh
python3 evals/session_rotation/report.py evals/session_rotation/pairs.jsonl
```

To repeat the model calls on Linux, use an included agy subscription
with the file-backed login and default model used by the run. The harness
checks the model from session/new before sending a prompt. This command
uses 60 subscription turns and requires a new output directory.

```sh
python3 evals/session_rotation/measure.py target/session-rotation-run
python3 evals/session_rotation/report.py target/session-rotation-run/pairs.jsonl
```

## Protocol

- Seeds 100 through 119 each generate 1,000 serialized pairs. One branch
  starts with a superseded value. Twelve updates in shuffled order give
  five active branches with next actions, three constraints, two unresolved
  choices and two prior trade-offs. The other rows are synthetic checks.
  The same seed and input hash identify both arms. The harness runs A
  first on even seeds and B including preparation first on odd seeds.
- Each process starts in an empty working folder with a new profile,
  a link to the subscription login, sandboxing on, customizations off,
  no MCP servers and no inherited API keys. Only exact substrings of the
  generated source may pass from preparation to B. A failed check stops
  the run. The harness verifies the complete prompt against the native
  transcript and refuses tool calls. Only counters and fixture hashes
  survive. No transcripts or generated text belong in the result file.
- Both arms answer the same question. The automated grader compares
  each field exactly with the seeded answer. A task passes only with the
  entire expected object, including current branch, action and rationale
  strings. The grader never supplies a correct answer to either arm.
  This measures exact ledger continuity on a constrained extraction task.
  It does not measure a free-form Host summary, arbitrary reasoning or
  repeated rotations.
- The monotonic wall clock runs from process launch through exit. Linux
  wait4 reports local user plus system CPU time and peak RSS for the CLI.
  The ACP counters supply input including cached reads, output including
  thinking, and total. Preparation and B are sequential. Their reported
  combined cost sums wall time, CPU and tokens per pair and takes the
  greater RSS. It excludes harness time between calls. The report takes
  the median of individual measurements and nearest-rank p95 (19th of
  20). It also computes within-pair changes before taking their median.
- A smaller B prompt alone cannot establish an end-to-end saving.
  Check preparation cost and the number of paired regressions. An
  incomplete run, mixed models or mismatched fixtures cannot pass.
