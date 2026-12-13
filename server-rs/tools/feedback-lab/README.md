# Send feedback lab

Use a disposable build on the build VM. Run from the repository root. The
lab creates fresh homes and a fresh loopback Host per load level, checks for
an empty peer list and sets all six program paths to offline executables.
The Host uses its direct launcher, real SQLite journals, shim processes,
interpreters and SSE hub. The tools simulate latency. No account, live Host
settings or model login is needed. The numbers describe the app and Host on
that machine, not the performance of any provider.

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

Run in the VM copy. Use a fresh result path for each run. For a before/after
comparison keep the same observer and probe scripts in both builds.

```bash
python3 -B server-rs/tools/feedback-lab/smoke.py
python3 -B server-rs/tools/feedback-lab/contention.py
python3 -B server-rs/tools/feedback-lab/run.py /var/tmp/feedback.jsonl --rounds 20
python3 -B server-rs/tools/feedback-lab/run.py /var/tmp/feedback.jsonl --summary
python3 -B server-rs/tools/feedback-lab/run.py /var/tmp/gap.jsonl --incident --load idle --capture /var/tmp/gap-frames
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
- **host_busy** starts at entry to the decoded POST /send handler and ends
  after both the Host state publication and the running live turn broadcast.
  This excludes HTTP parsing and authentication. The wire says thinking on
  agent-state and running on the live turn. It sets busy in the roster.
- **sse** uses the later receipt of those two signals by a loopback subscriber.
- **activity** measures handler entry to the shim tool emitting its first
  scripted reasoning event. It excludes synthetic Host and startup states.
- **token** measures handler entry to the tool's first answer emission.
  **answer** measures handler entry to the first painted row with that answer
  text. The streaming field says whether that text came from a live row. A
  client or backend that waits for final text can have a longer interval.

The incident case adds 2.322 s of ACP startup and a further 36.556 s of
silence before the first scripted tool. This models the recorded gap, without
using any private message, skill or live provider. Capture saves the first
observed indicator frame per sample. Run capture separately because writing
a PNG can delay later events. The JSON includes the first frame number after
Enter, duplicate working frames, and frames with no fold while the pane is
busy after the first ack and before a visible answer. A busy flag can outlast
the actual turn, so inspect any gaps against the live end.

Keep the raw logs with the report. After collecting results, remove the
owned VM copy and targets with `BUILDBOX_SEED=0 buildbox-cargo drop .`.
