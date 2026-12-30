# A kept Antigravity process for the agents that are named

`agy_acp_chat_lane_agents` in the Host's `config.toml` against no lane (`server-rs/docs/lanes.md`). One real Host, two
agents, the real `agy` on the machine's own sign-in in a home of its own. Every text is invented.

`run.py BIN_DIR [CYCLES] [TURNS]` runs blocks cold, warm, warm, cold on one chat of the named agent, with a turn of the
other agent after each block, and then switches the named agent to a new chat. `run.py report` reads `rows.jsonl`.
It borrows the shut-in Host of `../agy_long_conversation`. Five minutes, one agy at a time.

## Measured on agy 1.6.6, 30 Dec 2026 (p50 / p95)

The named agent, 20 turns without a lane and 20 with one, two of those starting it:

- wall clock: 6.27 / 12.73 s without, 4.90 / 13.23 s with. Median paired difference -1.21 s (95% -2.76 to -0.10). The
  slowest turns are the model's own time, and p95 did not improve.
- CPU of the whole Host in a turn: 0.58 / 0.83 s without, 0.22 / 0.58 s with. Paired -0.40 s (-0.43 to -0.37).
- highest RSS during a turn: 320 / 446 MB without, 341 / 352 MB with.
- held between turns: nothing without; 333 / 343 MB RSS with (234 / 258 MB PSS, the lane and agy together).
- tasks passed (a sum, a shell command, a word from the first message): 20 of 20 in both.

The other agent, 8 turns, 4 of them while the first had its lane: 8 of 8 passed, no lane and no process between turns.

The switch to a new chat with a lane kept (one run in the rows): both old processes were gone when it answered, the next
turn had a new process and a new conversation that knew the code word, and the turn after that reused it.

A long conversation's lane was not measured here; what one holds in memory is in `../agy_long_conversation`. Nor was the
idle time's end.
