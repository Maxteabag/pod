# Polling a large agent log

Run `bench-log-poll.py` on the build VM with two release Hosts and the release
`clarp-actor` example `log_fixture`. The script uses the isolated chat-open
harness. It imports one empty scripted agent, stops the Host and installs a
synthetic journal written by the Rust recorder and SQLite engine. Every run
uses fresh copies of that fleet. The generator accepts only a new directory.
It has no inputs from a real chat.

Copy only the benchmark scripts and examples from `e297cc0f10` into both
source trees before building. Production sources stay at the revisions
under comparison. Set `--starts 100
--rounds 2 --cold tail` and supply `--tokenizer` with the release
`clarp-host` example `log_token_count` to run the scripted task after
each set of polls. Put the release `clarp-shim` next to each Host.
The Linux scratch filesystem must support executing the scripted shell.

The default comparison is strict. For that check make two **disposable**
builds with the same argument to `Hub::new` in the Host entrypoint, as
described in the script. For timings use normal binaries and `--real-epoch`.
In that mode only the boot-specific runtime instance value is replaced before
comparing the response bytes. Each pair reverses which binary goes first.
`--cold tail` selects the first request after Host startup. Warm samples come
after each query has been made once. Time is through the last HTTP response
byte on loopback, excluding parsing and comparison. System reads and bytes
are process-wide deltas from procfs and can include background activity.
RSS and high water marks include the entire Host.

## Read path

- `clarp-host/src/edge/conversation.rs` accepts `limit` (100 by default,
  clamped to 1–5,000), `after_revision` (positive takes precedence),
  `before` (exclusive row ID), otherwise newest. Plain `since` and `after`
  are ignored. `delivery_since` pages a separate in-memory feed. Owner reads
  without delivery parameters can hit the serialized response cache or get
  a 304. An active agent, a changed view or changed helper costs can miss it.
  A cold helper ledger reads fleet usage separately. Pair sessions use
  `pairs.rs` to merge and renumber up to 2,000 tail items per participant
  before applying cursors.
- `agent/handle/log` reads a startup glance, a dormant or awake committed
  snapshot, or asks the actor, including when live drafts matter. Snapshot
  reads serialize per agent and keep anchors across successful reads until
  invalidation. A read-only WAL transaction checks the last sequence,
  journal mode and schema. The open actor can also serve pages while it
  owns the writer. Delivery uses the dormant empty feed, a complete
  committed snapshot or the actor. Drafts, kept sends, forks and session
  bindings remain on their existing paths.
- `clarp-store-sqlite/src/lib.rs` uses a strict item table clustered by
  integer sequence. V2 uses partial sequence indexes for rows (100–105)
  and changes (100–199), a kind/sequence index for one kind, and a partial
  key/sequence index for latest-value and position lookups. The latter
  covers the `before` lookup. Bodies still require table access. V1 uses
  sequence ranges until upgrade on writable open at 2,000 items or on
  append. A body-covering index would duplicate the widest column.
- `clarp-actor/src/conversation/paging.rs` walks backward for pages and
  forward from revision / 2^20 for deltas. Both can widen through skipped
  rows. Deltas refresh changed parents, discard versions newer than their
  cursor and may advance through a whole multipart reply. Conversation
  and casual views select messages and anchored answers. Session view
  retains work. Coordination hiding also counts gaps around stored rows
  and drafts. Complete runs can be counted during filtering. Incomplete
  runs, delta pages, duplicated IDs outside the walk and capped counts
  retain the adjacent-row path.
- `reader.rs` resolves marks, splits, restamps, joined messages, tools,
  commentary, edits, ends, helper cells and resends by key or turn-local
  walks. Split marks walk notes and messages. Imported anchors still have
  a first-read cost over the immutable imported prefix. `anchors.rs`
  walks back from an end or head to the prompt and replays forward.
  Native goals reserve a turn with kind 906 and **no message**. Searching
  for that message reached the beginning of the log, decoded unrelated
  rows, retained their bodies and checked older messages for joins.
  The reservation gives a lower bound. Before it only earlier joined
  messages can affect that walk. The journal remembers their receipt
  positions at replay and commit, so the reader can preserve earlier
  steering effects. Old boot views without that metadata still walk.
- The Host renders rows, applies tool detail policy, delivery, roster
  names, previews, helper costs and optional byte budgeting before
  serialization. Large pages and very long hidden suffixes can still
  cost more than small incremental requests.

## Storage

Each append commits a batch with monotonically increasing sequence numbers.
Bodies below 64 bytes or without a compression gain can stay raw. The fixture
uses Zstandard level 3. Tool uses have start and finish items with repeated
inputs. Common backends shorten outputs at 4,000 characters. Tool cells and
other JSON fields can add bytes independently. Hidden coordination still
writes real turns. Voice lines, pending afterthoughts, events and cursor
records also occupy space. No row histogram or content was taken from
the measured user's log.

Writers use WAL, NORMAL synchronous mode, a 512-page autocheckpoint and
a 2 MiB journal size limit. Overlapping readers can delay truncation.
Incremental vacuum frees unused pages. It cannot remove live rows.
Idle cursor pruning and dormant compaction are separate from polling.
The final patch leaves compaction rules intact. A first helper-chat
read may append a durable role marker.

## Paired resource and task checks

The [measurement file](bench-log-poll-results.json) records nearest-rank
p50, p95 and p99 for the paired runs. All HTTP and scripted scenarios test
the combined polling patch. They do not isolate the contribution of each
line of code. The timings cover the synthetic fixture on the shared build
VM. They do not establish a cause for an individual live request.

The checker gets the query name, expected IDs from the fixture recipe,
and parsed response, without the binary identity. It validates order,
page boundaries, completed answers and hidden gaps where applicable.
Every request must also return HTTP 200 and match the reference bytes.
A mismatch aborts the run. Each measured Host must still have the same
journal head before the scripted send. The Linux process CPU clock
measures CPU consumed by all Host threads during the request, including
concurrent background activity. The peak RSS samples are process lifetime
high water marks through each request. Warm samples include the cold read in their high water marks.

The separate scripted task passes when a synthetic send completes with
the expected echo. Four message lengths alternate. The harness intercepts
the isolated echo shell's stdin and stdout and requires byte-equivalent
text across both builds. It counts both directions using the offline
`cl100k_base` tokenizer. Scripted wall time includes observing completion
by polling every 25 ms. CPU time covers the Host process only.
A GET alone runs no model turn. Live model usage, billed tokens and
model-answer quality are unverified.

### Final code on disk, 30 December 2026

The two release builds were `8dcb7ec0f1` and `e297cc0f10`. There were
100 alternating pairs, 100 first polls and 200 warm samples per query
per build. The shared VM's one-minute load went from 14.43 to 8.80.
The disk-backed 200,000-item journal occupied 136,790,016 bytes on both.
The primary query had 100 rows, hidden coordination, automation and tool
details off, and delivery since zero. The measurements below give median / p95 / p99 in milliseconds.

- Cold wall 266.632 / 303.897 / 491.874 to 6.381 / 14.247 / 16.129.
- Cold CPU 265.367 / 296.964 / 392.995 to 6.135 / 8.687 / 9.278.
- Warm wall 4.420 / 9.863 / 17.965 to 4.180 / 7.285 / 12.805.
- Warm CPU 4.210 / 5.920 / 7.784 to 3.960 / 6.047 / 7.465.

Peak RSS through polling (KiB) went from 85,392 / 85,952 / 86,036 to
57,656 / 58,836 / 59,636. Cold p95 remained above 10 ms. The median
of the one-row conversation query went from 1.763 to 0.894 ms and
a one-row revision delta from 1.696 to 0.790 ms. Two warm medians
increased slightly. Polling at the head went from 0.809 to 0.834 ms
and a single unfiltered row went from 0.989 to 1.015 ms. Some p95
values also rose, including the conversation delta from 3.679 to
4.158 ms. No statistical significance is claimed.

Both builds passed 3,700/3,700 HTTP checks across twelve query shapes,
including identical bytes with only the Host startup epoch normalized,
and 100/100 scripted tasks. The journal head never changed on polling.
Each build sent 9,500 and received 9,500 offline-counted tokens across
the scripted turns, averaging 190 tokens per turn. Every paired prompt
and reply matched. For the scripted task, wall p50/p95 went from
194.180/500.078 to 191.393/423.984 ms, Host CPU from 167.759/259.702 to
165.150/228.068 ms, and Host peak RSS from 89,588/90,448 to 62,292/63,216
KiB. This establishes no observed task-success regression on these cases.

A second pair of disposable builds shared the same Hub epoch. These
passed 74/74 unmodified byte comparisons per build across the same twelve
shapes. Removing one expected row from each nonempty page and inserting
a row into the empty page caused all twelve negative controls to fail
the order check as intended.

### Longer warm run

A second stock run opened the default query first (`--cold default
--starts 20 --rounds 50`). All 12,260 HTTP checks and 20 scripted
turns per build passed, again at 190 offline tokens per scripted turn.
Default cold wall p50/p95 went from 263.333/286.648 to 5.275/9.756 ms.
Default cold CPU p50/p95 went from 263.161/282.533 to 5.112/6.567 ms.
Host peak RSS through polling went from 85,132/86,272 to 58,736/59,980 KiB.

With 1,000 warm reads per query, the two small median increases did
not repeat. At-head wall p50/p95 went from 0.653/0.851 to 0.649/0.815 ms
and the unfiltered one-row page from 0.748/1.011 to 0.733/0.998 ms.
Both p99s were higher, 1.194 to 1.393 and 1.312 to 1.499 ms respectively.
The uncached tail moved from 3.975/4.932 to 3.729/4.469 ms wall and
3.872/4.647 to 3.622/4.186 ms CPU. All twelve warm wall medians and
p95s were lower in this run. The separate scripted task's Host CPU p95
increased from 170.873 to 204.550 ms.

In the results file, `http` and `steady_http` are the two stock runs
above. Keys ending in `cpu_ms` are CPU measurements. The other per-query
times are milliseconds of elapsed time. `sweep` compares the original
and rejected policies, and `pre_withdrawal_http` reports the polling
run immediately before rejecting that expansion.

## Rejected snapshot pruning experiment

Use `bench-log-sweep.py BEFORE AFTER GENERATOR --pairs 20` with the
`clarp-actor` example `log_sweep` built on `8dcb7ec0f1` and the experimental
`b5261a00a9`, respectively, and the same `log_fixture` generator. The
harness redistributes 2,067 state records in a synthetic 200,000-item
journal across the three snapshot kinds, with deterministic 1,200-character
payloads. It compares all required records, including original sequences
and body bytes, against the seed. Both policies passed 20/20 checks.
The earlier policy retained everything. The experiment dropped 2,064
older snapshots while retaining the latest values, native reservations
and every conversation revision.

The database changed from 144,027,648 to 143,908,864 bytes, saving 116 KiB.
Compaction wall p50/p95 went from 0.662/0.682 to 381.657/480.765 ms.
Including the identical private copy step, wall p50/p95 went from
72.314/74.219 to 452.693/553.063 ms and child CPU p50/p95 went from
71.985/73.953 to 125.600/130.522 ms. The child peak RSS p50/p95 was
20,228/20,420 KiB for both. This offline operation has no model or
turn. The extra sweep work for that saving led to withdrawing the
expansion in `e297cc0f10`.

## Earlier polling runs on the experimental revision

These preceding measurements tested `b5261a00a9` before the new CPU
and scripted checks. CPU and tokens per turn for those runs are
unverified. The combined patch was subsequently measured again above.

Compared with `8dcb7ec0f1` on the shared ten-core VM, using the same 200,000
items across 12,294 completed turns. The latest was a native goal. The other
turns include a message and three calls with results, with every fourth
turn from a peer. The fixture is a controlled reproduction of one cause of
high latency. It cannot identify what the live agent was doing.

The 136,790,016-byte database (130.45 MiB) had zero freelist pages. Of
97,310,881 bytes in stored bodies, 72,194,819 were tool uses, 15,931,468
replies and 5,048,398 agent events. The four secondary indexes used
9,662,464 bytes. SQLite reported indexed searches on all four probes.
Size stayed constant because the poll comparison preserves all 200,000
items. The separate sweep experiment above covers obsolete state.

Two alternating pairs of fixed-epoch Hosts produced identical JSON bytes
across all ten query shapes, including the first and warm reads. The stock
binaries matched for every sample except for their own boot epochs.
The main case requests 100 rows with coordination hidden, automation
and tool details off, and delivery since zero. Median cold read calls fell
from 43,856 to 150 and bytes read from 179,593,498 to 573,722.

Each full timing run alternated 100 pairs, with two warm rounds per process.
Values below are p50 / p95 / p99 in ms, using nearest rank.

- During concurrent workspace builds (one-minute load 31 to 43), disk-backed
  cold reads went from 530.653 / 848.220 / 1024.501 to 17.846 / 32.522 / 50.410.
  Warm reads went from 12.373 / 21.598 / 28.198 to 12.175 / 23.746 / 33.859.
  Cold median RSS went from 83,024 to 55,760 KiB.
- A separate run with the scratch fleet on tmpfs and different load measured
  cold 290.467 / 446.711 / 825.040 to 7.857 / 22.265 / 37.960 and warm
  5.071 / 13.413 / 41.034 to 4.983 / 13.684 / 25.060. Cold median RSS went
  from 83,064 to 55,844 KiB. The two runs differ in both storage and
  competing work, so their difference cannot be attributed to disk alone.
- On disk again after workspace verification (load 14.76 to 8.52), cold
  277.534 / 479.193 / 878.687 fell to 7.436 / 20.023 / 23.015 and warm
  4.833 / 15.102 / 25.563 fell to 4.503 / 12.807 / 18.030. Median RSS
  in KiB went from 82,988 to 55,724 cold and 85,020 to 57,688 warm.
  Median high water marks went from 85,208 to 57,688 KiB.

Other warm reads in that final disk run, 200 per build per query, in the
same percentile order.

- Conversation, hidden coordination, 6.047 / 21.744 / 29.254 to 5.483 / 17.799 / 24.927.
- Older conversation page, 5.763 / 17.364 / 32.907 to 5.155 / 15.565 / 20.705.
- Conversation delta from just before the reservation, 1.340 / 8.084 / 15.956
  to 1.288 / 5.566 / 8.538.
- At the head, 0.939 / 6.234 / 10.173 to 0.894 / 4.676 / 8.352.
- Casual view with a budget, 2.542 / 7.053 / 16.034 to 1.757 / 6.751 / 8.353.
- One row, 1.136 / 4.927 / 11.031 to 1.109 / 5.665 / 15.064.
- Cached tail, 0.298 / 2.839 / 4.342 to 0.278 / 2.544 / 5.520.
- Default query, 0.365 / 4.507 / 6.457 to 0.361 / 3.822 / 7.504.
- Plain since and after, 0.351 / 3.472 / 4.694 to 0.302 / 2.660 / 4.357.

The sub-10 ms target held for medians in that run. There were slower
high percentiles on small pages and cached reads. Neither tail latency
nor a sub-10 ms response under contention is guaranteed.

A separate ten-pair control opened the older page first. It contains
ordinary turns preceding the native reservation. The cold median fell
from 8.427 to 7.786 ms, with 471 to 405 read calls. The original reader
was already fast on this part of the same database.

Opening the unfiltered default query first on disk (100 more pairs)
measured 264.086 / 332.560 / 488.008 to 5.778 / 10.429 / 20.439.
The default query then hit the response cache, at 0.332 / 0.672 / 3.857
to 0.324 / 0.708 / 4.329. The uncached warm tail in the same run took
4.438 / 9.402 / 17.547 to 4.183 / 7.248 / 12.398.
