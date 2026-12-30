# Queued messages

Whether an agent repeats the reply it has just given when messages the user sent while it wrote reach
it in the next turn, and still answers what is new in them (`told.rs`: `TOGETHER_BEFORE_REPLY`,
`ONE_BEFORE_REPLY`; when they are used: `clarp-actor/src/together.rs`, `sent_before_reply`).

```bash
python3 -B evals/queued_messages/run.py --rounds 2 --out /var/tmp/queued-messages.jsonl
```

- Eight made-up chats, Norwegian and English, one message or two: in four the later messages only finish
  the first one's thought (`covered`), in four they ask or correct something (`new`).
- Both arms continue the same first reply, in alternating order. The judge is not told which is which.
- Claude Code with its own login, in `bwrap` with an empty home, no tools, one process at a time.

30 Dec 2026, `claude-opus-5-6`, two rounds, eight pairs of each kind:

- `covered`: repeated points 43 before, 21 after; words 1542 before, 711 after.
- `new`: answered right 8 of 8 before and after; repeated points 52 before, 9 after.
