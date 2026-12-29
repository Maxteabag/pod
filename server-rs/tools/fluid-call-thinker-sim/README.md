# Standalone call comparison

Run `compare.py` with the subscription logins and CLI locations specified at its top. It creates isolated profiles, uses only generated dialogue, and submits one model request at a time at nice 19. It writes the raw results to `/var/tmp/fluid-call-sim-results.json`. Review the first lines and lookup receipts, then run `report.py` with `--miss scenario/arm` for each incorrect answer. This writes the summary and the preselected sources trace beside the raw data.

Both helper variants use one shared replay of the spoken partials. A busy helper takes the latest available snapshot at its next pass. The handoff retains the last complete non-WAIT draft, its revision and all tool receipts completed by speech end. An isolated speculative process can be interrupted at that boundary. Direct validates the brief against the full utterance on a separate warm connection to the same model. Only release waits for the 1.6 second endpoint gate. Notes starts at the gate with the same brief. Direct copies the exchange to a separate main session outside the measured interval.

## Three repeated Opus arms

Run these in order from the repo root. Keep each invocation serial. These scripts use the subscription CLIs and write only the `/var/tmp/fluid-call-sim-v2-*` family. Keep previous experiments separate. The raw checkpoint resumes completed pairs, marking a fresh speaker seed on restart. Move previous v2 checkpoints aside before starting a separate experiment.

```sh
env -i HOME="$HOME" PATH=/usr/bin:/bin nice -n 19 python3 -Bu server-rs/tools/fluid-call-thinker-sim/replay_v2.py
env -i HOME="$HOME" PATH=/usr/bin:/bin nice -n 19 python3 -Bu server-rs/tools/fluid-call-thinker-sim/grade_v2.py
env -i HOME="$HOME" PATH=/usr/bin:/bin nice -n 19 python3 -Bu server-rs/tools/fluid-call-thinker-sim/report_v2.py
```

Each round shuffles the same 12 scenarios, rotating whether Alone precedes or follows the helper pair. Each pivot replaces the final three seconds of the initial request with a correction. Recall reads only generated meeting records. The Oriole question requires both notes and the public release page. Each judge sees an independently shuffled packet of full utterances, answers and verified facts. Pivot drafts appear as additional anonymous answers. Both judges must pass a spoken answer. Tool evidence is counted separately. Text time includes the complete response and actual gate wait. All times except estimated sound use the monotonic clock. The flagship trace is the first Oriole replay.

The allowed operations in this benchmark are specific to its sources. The local and Git tools extract numeric and duration constants. The Host tool reads the installed version. The web tools query the public Python site and fetch its release page. A delegated researcher gets its own subscription session and the same brokered lookups. No request can supply a shell command, an arbitrary URL, a filesystem path outside the fixture list or a message destination. No production safety claim follows from these fixture boundaries.

The earlier `run.py` is an unfinished two-arm disposable Host experiment. It writes the same output filenames. Keep it paused while comparing architectures.

## Seven-arm add-on

Keep the original four-arm output. Before extension, save its three files as `/var/tmp/fluid-call-four-results.json`, `/var/tmp/fluid-call-four-summary.md` and `/var/tmp/fluid-call-four-flagship-trace.json`. The scripts below use those copies to validate the first 32 observations and preserve the original trace.

Run the following from the repo root, one at a time. Each CLI receives an allowlisted environment and an isolated profile containing a link to its subscription login. The harness keeps one AGY ACP process per round with independent sessions, and rotates the additional responders in case order. All delegated checks use the same Neon High researcher as the first round.

```sh
env -i HOME="$HOME" PATH=/usr/bin:/bin nice -n 19 python3 -Bu server-rs/tools/fluid-call-thinker-sim/extend.py
env -i HOME="$HOME" PATH=/usr/bin:/bin nice -n 19 python3 -Bu server-rs/tools/fluid-call-thinker-sim/grade.py
env -i HOME="$HOME" PATH=/usr/bin:/bin nice -n 19 python3 -Bu server-rs/tools/fluid-call-thinker-sim/seven.py
```

`extend.py` checkpoints the additional responses without overwriting the original measurements. `grade.py` checks exact source values and tool receipts for lookups. Two fresh subscription sessions separately judge shuffled, de-identified responses to the other five turns. Both judges must pass an answer. `seven.py` writes the combined JSON, Markdown and source-lookup timeline, including estimates for the supplied cold-start range. Keep measured warm values separate from the estimated ranges when comparing architectures.
