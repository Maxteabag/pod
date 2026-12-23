# Casual chat front desk: replayed failures

On 23 December 2026 a casual chat went wrong in six ways within ten minutes. Each is a scenario
here that can be replayed against any built Host, before a change and after it.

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

`core.py` has the lab's established scenarios S02, S07, S09, S11 and S13, to see that a change
did not cost speed or routing.

## What is real

The Host is a real binary in a folder, a home and a port of its own under `/var/tmp`, removed
afterwards. The front desk is a real model. The worker is `worker.py`, which plays a fixed script,
so that a run always has the same work, the same edit to prevent and the same errors to keep
quiet about. The scenarios do not measure how well a coding model works.

`director.py` starts this machine's own model CLI as its user does. No login is copied, and it
refuses everything but a reading without tools or with read-only ones. It spends the user's
subscription: about 5 to 10 short readings a scenario, and 50 for S07.

The words of an answer are matched with regular expressions in the grader only. A failed check is
worth reading in the trial's JSON, which keeps the chat, each decision, all that the front desk
was given and what the worker did.

## Run

    python3 -B evals/casual_director/run.py --binaries <folder with clarp-host and clarp-shim> \
        --out <folder> [--trials 3] [--jobs 6] [--only S14,S17,S02] [--model ...] [--effort ...]

Build the two binaries on the build machine (`server-rs/tools/build`), never here.

The scenarios without a model, with a front desk that decides exactly what it did that night, are
in `server-rs/crates/clarp-host/tests/host/casual_front_desk.rs`.
