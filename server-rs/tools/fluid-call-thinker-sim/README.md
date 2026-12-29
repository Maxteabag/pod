# Standalone call comparison

Run `compare.py` with the subscription logins and CLI locations specified at its top. It creates isolated profiles, uses only generated dialogue, and submits one model request at a time at nice 19. It writes the raw results to `/var/tmp/fluid-call-sim-results.json`. Review the first lines and lookup receipts, then run `report.py` with `--miss scenario/arm` for each incorrect answer. This writes the summary and the preselected sources trace beside the raw data.

Both helper variants use one shared replay of the spoken partials. A busy helper takes the latest available snapshot at its next pass. Direct uses the same model session to check the final words and copies the exchange to a separate main session outside the measured interval. Notes receives only the last pass's draft if complete at speech end, plus completed receipts. Earlier drafts stay in the trace. A busy child can run past the endpoint and cause the direct speaker to look up the same facts again. Measure that delay as part of the result.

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
