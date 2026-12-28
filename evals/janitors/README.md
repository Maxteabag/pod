# Janitor Recursive Eval Harness (Phase 4)

Validate every real Pod-agent janitor replacement (`decision_catcher`, `storyteller`,
`goal_keeper`, `intentions`, and future janitors) against anonymized frozen snapshots before shipping.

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

## Decision Catcher

A case is a chat (`conversation`, the `artifacts` the agent made, and the `cards` the user has or had). `decision_catcher/run_cases.py`
sends it the way the Host does: the Host's own prompt and trigger files, with the replies after the
user's last words marked `new`. `expected` may also hold `accept_types` (either type of card is
right), `message_id` (the reply that asks), `mentions` (one of these is in the title or the
question), `form_id` (the form the card is for) and `options` (each is in a label, and there are no
others). It needs a signed-in `claude`, or `agy` with `--tool agy`, and takes about a minute.
`--instructions` runs another version of the prompt on the same cases.

```bash
python3 evals/janitors/decision_catcher/run_cases.py --model <the Janitor Default it follows> --out /var/tmp/loop1.jsonl
python3 evals/janitors/run_eval.py --janitor decision_catcher --predictions /var/tmp/loop1.jsonl
```

`dc-51` to `dc-70` are about what is worth a card: offers of routine work, courtesies and decisions
the user has put off stay in the chat; money, what cannot be undone, what goes out in the user's
name, shared rules and real trade-offs do not.

With `claude-opus-5-6` on 27 Dec 2026, two runs: 68 of 70 and 68 of 70, with no card too many. The
prompt before it, on the same model: 62 of 70, with eight cards too many. With `gemini-helium-medium`,
one run each: 68 of 70, and 61 of 70 before. The misses are `dc-10` and `dc-11` each time: the user has said how something should work, and the agent asks whether to build it now.
Those cases want a card, and the prompt leaves the question in the chat.

## Storyteller

A case is a finished turn; what a case leaves out (`said_since`, `recent_stories`, `posts_left_today`)
is empty. `brought_to_user` holds the cards and Stories the user was already shown from that chat.
`storyteller/run_cases.py` reads the prompt, the trigger and the limits of a Story card from
the Host's source. A Story that does not fit the card is wrong, however good it is.

```bash
python3 evals/janitors/storyteller/run_cases.py --model <the Janitor Defaults model> --out /var/tmp/loop1.jsonl
python3 evals/janitors/run_eval.py --janitor storyteller --predictions /var/tmp/loop1.jsonl
```

## Attention Arbiter

Not a janitor, but it is judged the same way: does this alert reach the phone (`push`) or not
(`silent`)? A case holds the facts that differ from an ordinary reply to a user who is away, with
what the user last wrote (`owner_request`) and what the phone was told lately (`recent_pushes`).
`--instructions` runs another version of the prompt on the same cases.

```bash
python3 evals/janitors/attention_arbiter/run_cases.py --model <the Janitor Defaults model> --out /var/tmp/loop1.jsonl
python3 evals/janitors/run_eval.py --janitor attention_arbiter --predictions /var/tmp/loop1.jsonl
```

With `gemini-helium-medium` on 26 Dec 2026, two runs each: 24 of 24 and 24 of 24. The prompt before it,
which had counts of recent pushes in place of their words and no `owner_request`: 22 and 21.

## Goal keeper

A case is a goal with its steps, its helpers and jobs, and what was said since the last update.
`goal_keeper/run_cases.py` puts the Host's own prompt text around it. As on the Host, an answer that
calls a step completed with nothing quoted, or holds a card no app can show, goes back to the model
once. `expected.steps` holds the states each step may end in, `expected.asks` whether the keeper puts
a question before the user (`"either"` where both are right), with the `buttons` it must have and a
word it `says`, and `expected.look_again` the hours between which it wants to look again. Cases of a
goal gone quiet, paused or blocked say so in `facts`. The model has no tools here, so it judges by the prompt alone. `--blind` leaves out what was
said, reported and titled, to compare with. It needs a signed-in `agy` and takes about half a minute.

```bash
python3 evals/janitors/goal_keeper/run_cases.py --model <the Janitor Defaults model> --out /var/tmp/loop1.jsonl
python3 evals/janitors/run_eval.py --janitor goal_keeper --predictions /var/tmp/loop1.jsonl
```

With `gemini-helium-medium` on 26 Dec 2026: 14 of 14, and 8 of 14 with `--blind`, which moved no
step in any case. Those are the first 14 cases. The 16 after them are of quiet and halted goals: with
the same model on 28 Dec 2026, two runs of all, 30 of 30 and 30 of 30.

## Intentions

The Intentions janitor answers with what it does to the list, not with a verdict, so it has its own
runner. `intentions/run_cases.py` sends each case the way the Host does (the Host's own prompt and
trigger files, the same payload fields) in a provider session of its own, with real tools: a git
workspace made for the case, a chat with a long past, and `intentions/sandbox_host.py` in place of
the Host. Nothing it does reaches the Host of the machine. It needs Linux, an installed Host and a
signed-in `agy`, and takes about a minute.

```bash
python3 evals/janitors/intentions/run_cases.py --model <the Janitor Defaults model> --out /var/tmp/loop1.jsonl
python3 evals/janitors/run_eval.py --janitor intentions --predictions /var/tmp/loop1.jsonl
```

`expected` holds more than `action`: `accept` (other actions that are as good), `created` (what is
new, and nothing else), `items` (how named intentions are left). An intention a case does not name
must not be finished. A case whose trigger is `idle` is the look at the list after the work has
stopped: it says who still works and how many minutes it has been quiet. A new session is the hardest case for this janitor: it knows only its trigger
and what it looks up. The Host begins one when the old one holds more than 100,000 tokens.

## One reader

The Decision Catcher, the Storyteller and the Goal keeper each read a finished turn.
`one_reader/run_cases.py` asks one model for the work of all three at once and writes its answer to
one of them as that janitor's prediction, so the same cases score it. No Host runs it.

```bash
python3 evals/janitors/one_reader/run_cases.py --janitor storyteller --model <the Janitor Defaults model> --out /var/tmp/one.jsonl
python3 evals/janitors/run_eval.py --janitor storyteller --predictions /var/tmp/one.jsonl
```

A case has an answer for one of the three jobs only. What the reader does for the other two on the
same turn is not scored.

With `gemini-helium-medium` on 28 Dec 2026, two runs each, the one reader and then today's janitor:
`decision_catcher` 68 and 68 of 70, both times with the same two misses, `storyteller` 14 and 14 of 14,
`goal_keeper` 30 and 30 of 30.

## Vocabulary Curator

The model that lists what a speech engine listens for (`clarp-vocabulary/src/curator.rs`). Nothing
is added to its list or taken off it, so the cases check its own judgment: which agents of a roster
belong, which glossary words, and the right form of what was misheard. `expected` holds `has`,
`lacks` and `most_agents` (the most names of the roster the chat gives reason for). It needs a
signed-in `claude` and takes under a minute.

```bash
python3 evals/janitors/vocabulary_curator/run_cases.py --model <the Deep Janitor Default> --out /var/tmp/loop1.jsonl
python3 evals/janitors/run_eval.py --janitor vocabulary_curator --predictions /var/tmp/loop1.jsonl
```

## Live Agent of a recording

Not a janitor, but it is judged the same way: at a moment in what somebody thinks aloud, is there
something they want done (`act`), or not (`silent`)? A case is the stream up to that moment, the words
that have not settled (`unsettled`), what was done before (`done`) and what plays (`now`), where they
matter. `live_agent/world.json` is the phone and the agents of all cases, invented.
`expected.wanted` names every action, and `waits` whether it has to wait for the user's tap, by the
Host's rule or the model's own wish; any other action is wrong.

Two models work together in the Host: a fast one listens to every word and says only whether to wake
the careful one, which decides what is done. `--listener-model` runs both as the Host does, and the score
is about what comes of it; the last line says how often the listener woke the other, and the requests it
slept through. Without it one model reads every case itself. `--tool agy` runs that one on `agy`.

```bash
python3 evals/janitors/live_agent/run_cases.py --model <the Deep Janitor Default> --listener-model <the Fast one> --out /var/tmp/loop1.jsonl
python3 evals/janitors/run_eval.py --janitor live_agent --predictions /var/tmp/loop1.jsonl
python3 evals/janitors/live_agent/replay.py --model <the Deep Janitor Default> --listener-model <the Fast one>
```

`replay.py` lets eight invented people talk at the pace of speech and reads along: is each request done once,
how long after it was said, and how often was each model asked?

`saved_seconds_ago` marks words that came after the recording was saved.

`la-50` and up are read while the person talks on: a clear request in `unsettled` (`live_clear`), one that
is cut off or garbled (`live_unfinished`), and one that was done from unsettled words and comes again,
longer or settled (`live_repeat`).

`la-80` and up ask without the usual words (`indirect`), or come after the careful model has read some of
it (`read_before`, which only the listener is shown).

`la-100` and up ask for a new agent (`new_agent`): it is made without asking, but waits where its task
spends money, deletes something or writes to other people.

On 28 Dec 2026, with those, two runs of the 91 cases with both models of the second line below: 91 and 91.
The listener woke the other for all 51 requests. In one replay nothing was missed or done twice.

`la-112` and `la-113` ask in the words of the phone's own `chat.new`, which the Host does itself and leaves out of
what it offers. On 28 Dec 2026, two runs of all 93 cases with the same models: 93 and 93, and all 53 requests heard.

On 28 Dec 2026, two runs each of the first 79 cases, and replays of the eight talks, which hold seven requests:

- `claude-opus-5-6` alone: 79 and 79. In two replays it was asked 61 and 74 times, and did a thing twice
  once. Done after a median of 6.1 and 4.3 seconds.
- `gemini-helium-medium` listens, `claude-opus-5-6` acts: 79 and 79. The listener woke it for all 42 requests, and
  for 5 of the 37 cases that ask for nothing. In three replays it listened 34 to 44 times and woke the
  other 7 times, once for each request; nothing was missed or done twice. Done after a median of 15.3,
  8.2 and 11.3 seconds: a question to `agy` takes 6 to 7 seconds, one to `claude` about 4.
- `gemini-helium-medium` alone: 78 and 77. It asked for a tap where none was needed (`la-84`, both times), and
  once acted on a request that was still being said (`la-68`, which must not happen). One replay: 45
  questions, nothing wrong, done after a median of 9.4 seconds.

The cases were written together with the prompts, and no real recording is among them. Two of the new
ones were rewritten after the first run: the request in them could still go on, and every model waited.
