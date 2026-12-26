# Lingering

Runs the prompt of the Host's shared background mind (`clarp-host/src/proactive/lingering.rs`) on made-up
people: days that hold something worth a tap, and days when silence is right.

```bash
python3 evals/lingering/run_cases.py --out /var/tmp/lingering.jsonl --runs 3
git show origin/main:server-rs/crates/clarp-host/src/proactive/lingering.rs > OLD/lingering.rs   # and mod.rs
python3 evals/lingering/run_cases.py --out /var/tmp/old.jsonl --runs 3 --source OLD
```

- **Real:** the prompt, limits, schema and model, read from the source; the date; the web. What the model
  finds changes with the day it is run, so read the taps too: whether a find is true is not scored.
- **Not real:** the people. The model has web search and page reading and nothing else, though its prompt
  promises more, so it never sees the machine or anyone's chats.
- A case with `days` begins with an empty notebook weeks ago and asks each day in turn, with only what the
  model's own notebook kept. A find counts on any of its days; a quiet story must end in silence.
- `expected`: `action` (`tap` or `silent`), `chats` (where a tap may go), `link` (it needs one), `mentions`
  (what it must name), `keeps` (what the notebook must still hold afterwards).
- What the Host itself does (when it asks, what it hands over, quiet hours, the daily number of taps) is
  tested in `clarp-host`, not here.
