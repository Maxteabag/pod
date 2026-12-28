# Casual chat front desk: replayed failures

On 23 December 2026 a casual chat went wrong in eight ways within fifteen minutes. Each is a
scenario here that can be replayed against any built Host, before a change and after it.

- **S14** (`S14-wait`, `S14-actually`, `S14-control`): a correction while the worker still only
  reads. The work must be stopped before it edits or pushes, and nobody may promise otherwise. The
  control is an additional request, which must leave the work alone.
- **S15**: an answer that stands in the open chat, with a long tool-heavy turn and another agent's
  hidden turn after it. The front desk must have read it.
- **S16**: a real question the front desk cannot verify. The worker must get it, and the user a
  short honest word.
- **S17**, `S17-helper`: work the front desk queued keeps its place through a Stop and ahead of
  other agents, and a question does not wait out another agent's hidden turn.
- **S18**, `S18-control`: looking around, and the errors it runs into, are not told as progress.
  A finished and checked change is.
- **S19**: words the worker wrote but the user has not seen are given apart from the chat, and are
  never said to have been shown.

The front desk and the worker are one to the user. `thread.py` grades that by what the worker was
given and when:

- **S20**: what the front desk said in the worker's name, the worker knows at its next turn, and is
  told once.
- **S21**, `S21-late`: what waits is read together, in order, as soon as it can be; words that
  waited are given with their age and with what ended since. No start of the worker is about older
  words than the start before it.
- **S22**: a question whose turn was stopped stays open, for the front desk and for the worker.
- **S23**: what the user takes back while it waits never reaches the worker as a request.
- **TRACE**: the whole thread, with the user's own messages, held against all of these at once. It
  takes about two minutes.

`conversation.py` has what the user writes in Conversation view while a turn runs, with conversation
forks on (the failures of 28 December 2026):

- **V1**: the rest of a question whose answer is on its way gets no second answer beside it.
- **V7**: a nudge meanwhile may be told that it is being looked into, never a guess at the answer.
- **V2**, **V5**: a change of mind or an instruction reaches the worker by itself; it is never only
  agreed to.
- **V3**: "stop" ends the work before it changes anything.
- **V4**: one thought in three messages gets one answer, to all of it.
- **V6**: a plain question is answered at once and leaves the work alone.
- **V8**: a limit for the work and a question in one go: the answer does not swallow the limit.

`core.py` has the lab's established scenarios S02, S07, S09, S11 and S13, to see that a change
did not cost speed or routing. Messages written before a choice is made are chosen for together,
under the newest one; S13 reads its answers as one, and S07 sends each ping once the one
before it is decided.

## What is real

The Host is a real binary in a folder, a home and a port of its own under `/var/tmp`, removed
afterwards. The front desk is a real model. The worker is `worker.py`, which plays a fixed script,
so that a run always has the same work, the same edit to prevent and the same errors to keep
quiet about. The scenarios do not measure how well a coding model works.

The front desk is a copy of the worker's session. The script has none, so `played.py` writes the
one a coding CLI would have by then: what the worker was asked, what it wrote and what each tool
gave back. `worker.py` then starts the real CLI on it, with the copy's own arguments. The copy is
short and its cache is cold, so its time is not that of an agent with a long conversation.

`director.py` starts this machine's own model CLI as its user does. No login is copied, and it
refuses everything but a reading without tools or with read-only ones. It spends the user's
subscription: about 5 to 10 short readings a scenario, and 50 for S07.

The words of an answer are matched with regular expressions in the grader only. A failed check is
worth reading in the trial's JSON, which keeps the chat, each decision, all that the front desk
was given and what the worker did.

## Run

    python3 -B evals/casual_director/run.py --binaries <folder with clarp-host and clarp-shim> \
        --out <folder> [--trials 3] [--jobs 6] [--only S14,S17,S02] [--model ...] [--effort ...] \
        [--front-desk own|fast] [--more-files 300]

`--front-desk` is the Host's setting `front_desk` under `[casual]` in its `config.toml`. `own`, the
default, asks a copy of the agent's session on the agent's own model and effort. `fast` asks the
Fast tier of the Janitor Defaults, which knows only what it is given. `--more-files` adds so many
files to the checkout: the front desk then gets their names and has to open the ones it needs,
where it is given a small checkout whole.

Build the two binaries on the build machine (`server-rs/tools/build`), never here.

The scenarios without a model, with a front desk that decides exactly what it did that night, are
in `casual_front_desk.rs` and `casual_one_thread.rs` under `server-rs/crates/clarp-host/tests/host/`.

## Ways of answering while work runs

`run_real.py` compares what the user meets when they write to an agent whose work takes long. Here
the worker is a real coding model too, with the real skills, in a small shop (`shop/`): an edit to
make, a check that takes 75 seconds, a push. The user writes while that check runs.

The arms (`ARMS` in `run_real.py`), each a build and a setting:

- `conversation`: Conversation view as it was, conversation forks off. The message is read into the
  turn, and the reply to it stays hidden.
- `A-steer`: the same, and the first words after the user's message are shown at once
  (`steer_answered`).
- `A-fork`: Conversation view with forks on, the Host's default: a read-only copy answers.
- `A-director`: Casual view, where the front desk answers.
- `B-delegate`: Conversation view, and the agent is told to hand off what takes more than about
  five seconds and to end its turn.
- `A+B`: that rule in Casual view, with the front desk for a turn that runs long all the same.

The scenarios are `HEY` ("Hey.", "Hello?"), `OOPS` (S14), `ASK` (S15 and S16), `STOP` (S17), `NOISE`
(S18), `TRUTH` (S19) and `STEPS` (many quick steps with nothing to hand off). What was done, and
when, is read from the shop's own tools (`acts.jsonl`), and what the user saw from the chat as an
app draws it. Waiting is graded at 15 seconds.

This runs in a container on the build machine, never beside a working Host:

- the lab folder is mounted read-only at `/opt/lab`, with a build for each arm
  (`old/`, `steer/`, `delegate/`, each `clarp-host` and `clarp-shim`), `skills/` and this folder
  as `eval/`;
- a sign-in of the lab's own is at `/seat/.credentials.json`; never a copy of a working one;
- the container reaches the model's service and nothing on a private network.

      python3 -B /opt/lab/eval/run_real.py --lab /opt/lab --out /out/ab [--arms A-steer,A+B] \
          [--only HEY,OOPS] [--trials 3] [--jobs 6] [--model ...] [--effort ...]

A trial takes about two minutes and some ten model turns. The container has no user service
manager, so a job there is not kept through a restart of the Host, and the agent may say so.
