# Send feedback lab

Use a disposable build on the build VM. Run from the repository root. The
lab creates fresh homes and a fresh loopback Host per load level, checks for
an empty peer list and sets all six program paths to offline executables.
The Host uses its direct launcher, real SQLite journals, shim processes,
interpreters and SSE hub. The tools simulate latency. No account, live Host
settings or model login is needed. The numbers describe the app and Host on
that machine. They cannot be used to rank providers.

The timing probes are for a temporary build only. Add them in a clean,
isolated checkout, build the binaries and remove them before committing.
The script checks its insertion points before writing. These commands sync
the sources to the VM. Use the copy path printed by your build environment
for the subsequent runs, keeping both binaries on the VM.

```bash
python3 server-rs/tools/feedback-lab/probes.py add
BUILDBOX_SEED=0 buildbox-cargo . build --locked --manifest-path server-rs/Cargo.toml \
  -p clarp-host -p clarp-shim --bins --config profile.dev.debug=0 --config profile.dev.incremental=false
BUILDBOX_SEED=0 buildbox-cargo . build --locked --manifest-path desktop-rs/Cargo.toml \
  -p clarp-slint --no-default-features --features e2e --release \
  --config profile.release.opt-level=2 --config profile.release.codegen-units=32 --config profile.release.lto=false
python3 server-rs/tools/feedback-lab/probes.py remove
```

Run in the VM copy. Use a fresh result path for each run. To compare builds,
apply only the lab directory, the Slint E2E observer and its build-script
debug metadata to the control revision. Use the same profiles, load, clock
probes and scripts. Preserve copies of the three binaries for each revision
in separate subdirectories of `target`. Select them with `--bin DIR` and
`--ui DIR/clarp-slint`. Set `TMPDIR` to the same disk on both runs. The
result includes Linux pressure stall times for the entire VM over each
measurement period. These include competing jobs.

```bash
python3 -B server-rs/tools/feedback-lab/smoke.py
python3 -B server-rs/tools/feedback-lab/contention.py
python3 -B server-rs/tools/feedback-lab/run.py /var/tmp/feedback.jsonl --rounds 20
python3 -B server-rs/tools/feedback-lab/run.py /var/tmp/when-ready.jsonl --rounds 20 --show-when-ready
python3 -B server-rs/tools/feedback-lab/run.py /var/tmp/feedback.jsonl --summary
python3 -B server-rs/tools/feedback-lab/run.py /var/tmp/gap.jsonl --incident --load idle --capture /var/tmp/gap-frames
python3 -B server-rs/tools/feedback-lab/repeat.py --pairs
python3 -B server-rs/tools/feedback-lab/repeat.py --pairs --heavy
python3 -B server-rs/tools/feedback-lab/switch.py --modes cold
```

Run the additional checks below only against the implementation under test.

```bash
python3 -B server-rs/tools/feedback-lab/repeat.py --warm --pairs
python3 -B server-rs/tools/feedback-lab/repeat.py --warm --pairs --heavy
python3 -B server-rs/tools/feedback-lab/repeat.py --warm
python3 -B server-rs/tools/feedback-lab/lane_checks.py
python3 -B server-rs/tools/feedback-lab/switch.py
```

The repeat check starts one new agent per pair, or one agent for a sequence
when `--pairs` is omitted. Each pair has an initial prompt and a follow-up.
It compares provider PIDs and the SSE startup steps, including a real resume
in the cold control. The private one-minute idle setting is applied only
to the lab's configuration. The lifecycle check exercises agent isolation,
cancellation, a failed prompt, provider exit, changes to profile and project
settings, idle retirement under inspection and switching back to cold.

The switch check uses the desktop's local Host fixture with an 800-row disk
cache. It times pointer-up to a painted cached row. A new client runs each
sample. The warm cases move the pointer to the sidebar row or press on it
and give the worker 350 ms, including the hover timer. Before release, the
runner removes the test snapshot. For a press it removes the file after
about 90 ms and fails if the hover timer could have fired first. A hit then
proves the local copy supplied the rows. The check also examines the
fixture's HTTP log during intent.
The engine's separate ignored `prefetch` tests isolate selection and decoding
cost, without painting. Run from the source root with the same release
profile and `--test-threads=1`.

```bash
BUILDBOX_SEED=0 buildbox-cargo . test --manifest-path desktop-rs/Cargo.toml \
  -p clarp-engine --test prefetch --locked --release \
  --config profile.release.opt-level=2 --config profile.release.codegen-units=32 \
  --config profile.release.lto=false -- --ignored --nocapture --test-threads=1
```

The smoke run checks real replies and the busy queue independently. The contention run
holds one new agent’s log writer, sends to that agent and another agent and
records both publication times relative to lock release. The timing run
creates a new agent for each sample, seeds a completed conversation,
selects its chat, types a prompt
and presses Return. Both the grouped Session view and Conversation choice
are exercised. The probe waits for tagged rows and checks the chosen view
before typing. It excludes seed events by message ID and checks both SSE identities. The heavy case adds 52 busy agents with synchronized tool bursts
every second, checks the roster before and after, and drains four SSE streams
in addition to the app's connection. The cold-start and activity delays in
`backend.py` are fixed inputs. OpenCode uses its CLI stream. The ACP tool
acknowledges a simulated `/compact` slash turn before the timed cold process
and handshake. It does not compress real model context.

The JSONL records each session, backend, mode, load and absolute clock marks.
Numbers are milliseconds. P50 and P95 use nearest rank, with the observed and
total sample counts. An absent ack means no working fold or running box was
observed before the answer. It must never be reported as zero latency.

- **ack** uses a monotonic clock from Enter to the end of a software-rendered
  Slint frame with a running fold in the window. The observer checks the
  actual row's accessibility ID and bounds after paint. There is no display
  scan-out, physical key latency or iOS rendering in this measurement.
  `ack_cpu_ns` records CPU time used by the UI thread over the same interval.
  Its difference from wall time includes off-CPU waits. It cannot by itself
  distinguish scheduling delays from waiting for another thread or disk.
- **host_busy** starts at entry to the decoded POST /send handler and ends
  after both the Host state publication and the running live turn broadcast.
  This excludes HTTP parsing and authentication. The wire says thinking on
  agent-state and running on the live turn. It sets busy in the roster.
- **sse** uses the later receipt of those two signals by a loopback subscriber.
- **activity** measures handler entry to the shim tool emitting its first
  scripted thinking or tool event. For Muse, the run lifecycle event maps to
  thinking. The clock excludes synthesized Host and transport startup states.
- **token** measures handler entry to the tool's first answer emission.
  **answer** measures handler entry to the first painted row with that answer
  text. The streaming field says whether that text came from a live row. A
  client or backend that waits for final text can have a longer interval.

The desktop defaults to streaming. Set `--show-when-ready` on both builds
to exercise the optional preference separately. A live row can contain
an entire answer. The `first_word_only` flag distinguishes seeing just the
first word of this fixture from seeing both words in the first frame.
The ACP stand-in sends the second word 120 ms later. The `indicators`
array holds every observed change of key, title or clock on the visible
indicator, with monotonic nanoseconds since Enter. Compare this with
`phases` on the SSE stream. Several startup events can fit in one frame.

The incident case adds 2.322 s of ACP startup and a further 36.556 s of
silence before the first scripted tool. This models the recorded gap, without
using any private message, skill or live provider. Capture saves the first
observed indicator frame per sample. For long turns it also saves the first
frame after five seconds as `*-pause.png` and records its time in `pause_ns`.
Run capture separately because writing
a PNG can delay later events. The JSON includes the first frame number after
Enter, duplicate working frames, and frames with no fold while the pane is
busy after the first ack and before a visible answer. The roster can remain
busy after a live end. Check `running_gaps` separately for frames with a
running turn on the desktop and no visible fold.

Keep the raw logs with the report. After collecting results, remove the
owned VM copy and targets with `BUILDBOX_SEED=0 buildbox-cargo drop .`.

For a separate repaint diagnosis run the existing Slint live check on the
VM with the release binary. The trace reports which animation clocks advanced
and the renderer's dirty rectangles. It turns on partial repainting for the
sample without applying a frame-rate cap. Keep the normal live check as the
acceptance test.

```bash
CLARP_CHECK_PROFILE=release CLARP_LIVE_PAINT_TRACE=1 \
  bash desktop-rs/slint-app/tests/check.sh live /var/tmp/feedback-live
```

For production-style comparisons build the Host and shim with `--release`
on both revisions and pass the resulting directory with `--bin`. Keep debug
Host timings separate. In the raw marks, `key_ns` covers the Enter handler,
`wakes_ns` measures logged UI wake work since it returned, and `paint_ns`
is the software rendering time of the observed frame. The switch check
uses the same breakdown in milliseconds. These are diagnostic subintervals.
Use the full input-to-frame value for latency.
