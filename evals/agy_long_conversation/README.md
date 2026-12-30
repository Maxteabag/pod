# A long Antigravity conversation

What a month-old `agy-acp` conversation costs, and what an agent still knows after each way of shrinking it.
Everything is made here from a seed: no real conversation is read. The runs use the machine's own agy sign-in in
a profile of their own (`AGY_EVAL_DIR`, by default `/var/tmp/agy-long-conversation`), one agy at a time.

- `ram.py [turns]`: memory, CPU and time of a one-word answer on a small and on a long conversation.
- `paired.py prepare`, `run SEED`, `report`: staying in the long conversation against handing it over to a new one,
  the same six tasks in each, in alternating order. Rows in `paired.jsonl`.
- `host_chat.py move|rotate SEED BEFORE_BIN AFTER_BIN`: two builds of the real Host on the same long chat, shut in
  with bwrap. Rows in `host_chat.jsonl`.
- `recall.py build SEED`, then `recall.py none|compact|rotate|handoff SEED`: 16 facts, 12 said by the user and 4
  only in a file the agent read.

## Measured on agy 1.6.6, 30 Dec 2026

### Staying against handing over (42 pairs of turns, 7 seeds; 62,000 steps, about 140,000 tokens of context)

p50 / p95, staying then handed over, and the median of the paired differences with its 95% interval:

- wall clock: 14.0 / 31.4 s, then 10.3 / 29.5 s; -2.0 s (-3.6 to -1.6)
- peak anonymous memory: 1,288 / 1,544 MB, then 182 / 204 MB; -1,115 MB (-1,170 to -1,073)
- CPU: 2.2 / 3.1 s, then 0.4 / 0.6 s; -1.8 s (-1.8 to -1.7)
- tokens in, a turn: 143,985 / 580,586, then 17,347 / 70,699; -126,718 (-128,021 to -125,227)
- tasks passed: 42 of 42 in both, recall of 16 facts among them. One handoff: 137,481 tokens and 19 s.

The agent writes the handoff itself. The Host does the same in a copy of the conversation (`server-rs/docs/session-rotation.md`). What it forgets of a real month is not measured.

### A long chat moved to agy-acp (the real Host, main 8dcb7ec0f1 against this change)

agy passes on the first 192,000 bytes of one message and replaces the rest with `<truncated N bytes>`. The Host opens
the first turn with its record of the chat and ends it with the user's new message. Now the record gives up its
oldest messages where the two do not fit; one that fits is sent as before.

- 383 KB: new message answered 0 of 9 before, 10 of 10 after. Facts known afterwards: 11 of 12 in both (the newest
  was lost before, the oldest is now). First turn p50 52 s before, 7.7 s after; tokens 849,780 and 200,509.
- 335 KB in twice as many messages: 0 of 9 before, 10 of 10 after. Facts: 6 before, 7 or 8 after. First turn p50
  34 s and 6.5 s; tokens 693,604 and 206,353.
- 168 KB, which fits: 5 of 5 in both, 12 of 12 facts in both, the same memory, CPU and tokens.

Time, memory, CPU and tokens come from 5 seeds a size. One run before the change at each of the two larger sizes ran
into the limit of 110 s for a pair and is not counted. The chat came from the scripted tool; a move from another
tool is not measured.

### `chats new --compacted` on a long agy-acp chat

Before the agent wrote the handoff itself: at 383 KB the Host answered 502 and left the chat as it was (3 of 3 seeds); at 96 KB it worked. Reading only the newest
part instead was tried and given up: the agent then knew 5 of 12 facts.
With the handoff, at 383 KB (seeds 1 to 3): 3 of 3 switched, in 13 to 15 s, and the summary and the new conversation
each had 12 of 12 facts, the newest among them.

### Where the memory comes from

The same long conversation with and without `inbound_edges` in each call's metadata, 8 pairs: 1,242 and 777 MB (p50).
`agy conversations compact` (1,204 and 1,249 MB) and `GOMEMLIMIT=400MiB` (1,029 and 1,023 MB, 11 to 13 s CPU) were run twice each.

### Ways of shrinking, facts kept (said by the user, of 12; from a file, of 4), three seeds

- `/compact` in agy: 12 and 4, 55,000 tokens of context
- a summary of the chat's words alone: 12 and 0, 13,000 to 14,000 tokens
- the agent's own handoff: 12 and 4, 14,000 tokens
