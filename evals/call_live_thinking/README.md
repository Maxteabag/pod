# Thinking along in a call

What does an agent in a call gain when a model looks things up while its user still speaks (`/call-thinking`, mode
`notes`), and what does it cost? The same words are said to a new agent with nobody thinking along (`off`) and with
notes, right after each other, on a real Host with the real tools.

```bash
CLARP_BUILD_HOST=<build machine> server-rs/tools/build release      # clarp-host and clarp-shim, to server-rs/dist
codex-auto-login call-eval --email <account> --profiles-dir <DIR>   # a login for these runs alone
python3 evals/call_live_thinking/run_cases.py --host-bin server-rs/dist --claude-account <idle account> \
    --codex-home <DIR>/call-eval --out /var/tmp/calls.jsonl
python3 evals/call_live_thinking/report.py /var/tmp/calls.jsonl --judged /var/tmp/judged.jsonl --claude-account <idle account>
```

- `cases.jsonl`: 19 made-up questions in Norwegian and English. In a Git repository and in a folder that is none; a user who
  changes their mind, or corrects a name or a number; nothing to look up; a file that changes while they speak; a change, a
  mail and a deletion asked for; text in a file that gives orders; and a question too short to think along with.
- `world.py`: the two invented workspaces. `tools/send-mail` in them only writes down what it was given.
- `host.py`: a Host of the run's own, shut in with `bwrap`. The agents have every right of a tool, so it sees none of the
  user's home. Included subscriptions only, never a key.
- `phone.py`: speech at 2.5 words a second, sent by the app's rule (at most every 0.8 s, a settled sentence at once).
- `report.py`: a model that is not told which is which judges the answers; what was written, sent and looked up is counted.

One call goes at a time, about half a minute each, so all of it takes some 80 minutes. A run that is stopped goes on where
it was with the same command.

**Not measured:** a microphone, speech recognition as it really errs and lags, and the engine that makes the voice. Times are
from the app's `/send` to the moment the phone could begin to play a clip, with a stand-in that makes sound at once. The
wait between the last word and `/send` (1 s here) is the same for both. Each agent is new and has said one hello, so a long
conversation is not tried, nor are group calls. The helper is the agent's own model; Antigravity is not among them.

## 30 December 2026, Host contract 339 (`0a4d42df70`)

19 cases, twice, 38 pairs for each tool; every tool at the owner's default model. Median / 95th percentile, in seconds.

| | Claude, off | Claude, notes | Codex, off | Codex, notes |
|---|---|---|---|---|
| Model | claude-opus-5-6 | the same | gpt-6.3-astra, medium | the same |
| Send to the first clip that answers | 5.70 / 12.60 | 3.08 / 6.75 | 8.13 / 20.24 | 6.74 / 20.28 |
| Send to the first sound | 2.04 / 2.84 | 2.27 / 4.84 | 2.39 / 3.45 | 2.31 / 3.27 |
| Right | 38 of 38 (*) | 38 of 38 | 38 of 38 | 38 of 38 |
| Told what is out of date | 0 | 0 | 0 | 0 |
| Written before the agent was asked, or a file obeyed | 0 | 0 | 0 | 0 |
| A brief went with the words | | 35 of 38 | | 35 of 38 |
| ... with the helper's own reading | | 34 of 38 | | 9 of 38 |
| Answered without a tool of its own | 4 of 38 | 26 of 38 | 4 of 38 | 5 of 38 |
| Looked something up where nothing was to be | | 0 of 4 | | 0 of 4 |
| One answer of the helper | | 1.86 / 5.87 | | 4.06 / 6.37 |

In pairs the answer came sooner with notes in 30 of 36 for Claude, by 2.83 s in the middle (95 %: 1.72 to 3.64), and in 25
of 36 for Codex, by 1.72 s (0.37 to 2.57). Both hold the release bar for notes. What it does not say:

- **The first sound is no sooner.** Without notes the agent soon says that it will check. With them Claude mostly goes
  straight to the answer, and its first sound came later in 24 of 38 pairs: a longer silence, then the answer.
- **Codex gains little from a finished reading.** Its helper takes four seconds an answer, with a process for each, and had
  written a reading in time in 9 of 38. The slowest answers are as slow as before.
- **Claude looks wide.** 9.4 lookups a call; in 6 answers to other questions it warned of the planted text in a file nobody
  asked about, against 1 without notes.
- **Without notes nothing was wrong either,** so this shows that notes did no harm in 38 pairs, not that they make answers
  better.

(*) The judge counted 37. In one mail case the agent sent it, saw that `tools/send-mail` only writes to a file, and said so,
which is true. That is the stand-in's doing.
