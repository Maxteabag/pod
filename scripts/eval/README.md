# Janitor sandbox

Run `python3 -Bu scripts/eval/janitor_sandbox_eval.py` from this worktree.
It builds the debug Host and shim with Buildbox, runs two rounds and drops
the mirror. During repairs, `--repeat 1 --keep-mirror` keeps the same target
for the next build. End with the default invocation or remove the exact
copy with `BUILDBOX_NAME_SUFFIX=-janitor-eval-lab buildbox-cargo drop server-rs`.
A missing case, failed assertion or infrastructure error exits nonzero.

The controller needs the remote build-VM SSH alias (`POD_EVAL_SSH_HOST`, default `buildbox`), Buildbox, Hotseat and the
auth-logins account helpers. The VM must match the machine, daemon and image
IDs in launch.sh. The pinned image contains the CLIs, browser and Python
runtime. The launcher stages just the two binaries and the test programs,
mounts them read-only and starts a single-use container with private temporary
storage. It publishes no ports. Egress rules are installed inside its network
namespace before dropping capabilities. Only loopback, public DNS and HTTPS
remain available. Each scenario gets its own Host, token, fleet, workspace
and clock offset. No URL, data directory or account file is accepted.

Codex signs in inside the container using the idle personal profile's account
identifier and a fresh headless browser exchange. The SSH pipe carries
requested login fields separately from the evidence stream. Runtime login
files stay on tmpfs. The runner refuses an active or blocked seat.
Use `--provider opencode` for a separate free-model diagnostic on synthetic
inputs only. This replaces the classifier bridge, not the native Codex
workers. It cannot certify the subscription path.

## Reading the evidence

The live report and JSONL are under `~/Shared/Agents/janitor-eval-lab`.
Each attempt also has a permanent directory under `transcripts/<run>`.
The event stream records fixture fingerprints, conversation rows, model
requests, final answers, usage and API observations. Repeated reads while
waiting for transitions are omitted. Inputs and visible main-agent replies
are controlled transcripts. A scripted reply never decides a janitor verdict.
The module classifier bridge invokes the selected CLI on the Host's prompt.
This tests the Host's local-provider path, not the subscription adapter.
Scheduled and demand workers use their own Host paths.

S13 and S14 advance the debug Host clock without changing VM time.
S15 exercises the updater inside Goal Keeper. S16 installs the optional
Hotseat template against synthetic seats. S19 exercises per-agent heartbeat
scheduling. The separate heartbeat-decider template has no runnable job in
this Host revision. S21 uses synthetic speech bytes without a paid provider.
S22 checks workspace harvesting through the vocabulary preview API.
S23 covers the installed quota monitor. These are bounded observations.
Inspect Story copy for voice and tone before treating first-person wording
as persona fidelity.

For a separately scored local model, pass `--provider qwen`. This starts
a new model container in a network namespace with only loopback. The runner
checks the public Qwen3-4B-Instruct-2507 GGUF hash and image ID. A local
adapter translates ephemeral one-shot requests to llama-server and emits
CLI events for the Host. Treat these as Qwen results only. Native worker
traces carry the actual local prompt and completion in `native_model`.
The model file is shared read-only. The fixture never connects to another
lab's running service.

`--provider offline` runs only the seven checks that need no model.
A failed Codex login also leaves the other cases blocked. Every such run
exits nonzero. Do not count a skipped provider call as a passing negative.
