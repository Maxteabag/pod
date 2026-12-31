# A lane started while the user still writes

`POST /agents/{session}/warm` (`server-rs/docs/lanes.md`) before Send, against Send alone. A Host of the run's own from
`server-rs/tools/turn-timings`, one agent per tool, the real tools on the machine's own sign-in. Every text is invented.

`run.py BIN_DIR [ROUNDS] [TOOLS]` makes one turn of each arm in each round, in an order drawn anew, on the same agent,
whose lane is first asked to leave. `cold` is Send alone, with the lanes switched on, so the turn starts its lane as it
does today. `lead1` and `lead3` ask 1 s and 3 s before Send. `run.py report` reads `rows.jsonl`. About eight minutes.

## Measured on 31 Dec 2026, release build, 12 rounds, a one-word reply

Send to the first sign of the answer, median, and the median paired difference (95 % of it, resampled):

- Claude Code (Sonnet, low): 0.99 s cold; 0.82 s with 1 s (-0.22 s, -0.42 to -0.14); 0.78 s with 3 s (-0.23 s, -0.53 to
  -0.14).
- Codex (gpt-6-luna, low): 2.75 s cold; 1.71 s with 1 s (-1.09 s, -1.38 to -0.76); 1.38 s with 3 s (-1.41 s, -1.89 to
  -1.20).
- Antigravity over ACP: 4.08 s cold; 3.26 s with 1 s (-1.21 s, -1.62 to -0.50); 2.97 s with 3 s (-1.16 s, -2.30 to -0.35).

The end of the turn moved by as much. The ask itself was answered in 1.1 ms (most 1.9 ms).

These are short conversations. What a long one takes to load, and the Muse and OpenCode lanes, were not measured here.
