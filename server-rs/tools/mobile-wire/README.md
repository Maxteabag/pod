# Mobile wire measurements

This is an opt-in, synthetic lab. It starts its own Host with a fresh credential,
private temporary storage, direct launcher, no peers, no relay and scripted
agents. It checks the build VM and Docker daemon fingerprint and uses a pinned
Python image, read-only binary mounts and a new network namespace with loopback
only. It has no endpoint option. Its output contains counters and fixture
metadata. It does not record messages, wire payloads, tokens or user names.

Build the Host and shim through the buildbox wrapper from the repository root.
Copy the two binaries to a private fixture directory on that VM before changing
the source. Record the source commit and SHA-256 of both binaries. The same
harness works with the original and changed Hosts. Compile before measuring,
and drop the buildbox copy after the experiment.

```sh
BUILDBOX_SEED=0 buildbox-cargo . build --manifest-path server-rs/Cargo.toml \
  --release --locked -p clarp-host -p clarp-shim
```

On the pinned VM with the lab scripts and two frozen binary directories,
run these commands in the lab directory. The fixture user needs read access
to the scripts. Keep all generated evidence outside that directory.

```sh
bash fixture.sh "$BASE" > "$EVIDENCE/before.json"
bash fixture.sh "$HEAD" --mobile > "$EVIDENCE/after.json"
python3 analyze.py "$EVIDENCE/before.json" "$EVIDENCE/after.json"
bash fixture.sh "$HEAD" --mobile --loss --turns 48 > "$EVIDENCE/loss.json"
bash fixture.sh "$BASE" --frames 600 --paced > "$EVIDENCE/voice-before.json"
bash fixture.sh "$HEAD" --mobile --frames 600 --paced > "$EVIDENCE/voice-after.json"
```

## What a capture means

* The default workload seeds 32 scripted agents and 32 documents. The codec
  phase requests identical routes with identity, gzip, Brotli, zstd and
  revalidation, then opens a synthetic terminal WebSocket. The remote
  compression path is exercised via a proxy header on private loopback.
* The event stream asks for mobile chat previews, gzip and compact resume.
  The first minute measures an open, idle connection. The next minute has
  six scripted turns. Each sends one message, publishes one document, posts
  a desktop presence lease and reads a roster, document list and transcript.
  Transcript reads use the prior `latest_revision`. A final independent
  read verifies every user row and its text. Presence and document creation
  are deliberate mixed-workload traffic, not ordinary chat-only polling.
* Every recorded HTTP/1.1 request and response includes the start line,
  serialized headers, CRLFs and encoded body. A 304 has zero body bytes.
  The stream has one HTTP handshake plus individual gzip chunks, counted
  with their actual size lines and delimiters. Every completed decoded
  SSE frame is listed under its physical chunk. A gzip stream shares state,
  so compressed bytes are never assigned arbitrarily to individual events.
  Per-turn totals use arrival time within each interval. The summary shows
  exact totals and normalizes the observed duration to 60 seconds.
* WebSocket records count the actual frame header, extended length, client
  mask and payload. Voice uses a local echo stand-in and 24 kHz signed PCM16
  in both directions. Each exchange is 100 ms of sound. The first exchange
  carries extra metadata and is checked separately. `--offer` against an
  older Host checks that an ignored header leaves JSON in use. The provider
  side of the stand-in is logged separately. No provider or microphone is used.
* None of these counts includes IP, TCP, TLS, radio, relay encapsulation,
  retransmissions or device energy. Cursor completeness and verifier reads
  are distinct from the measured minute. Do not extrapolate to all users.

## Disruptions

`--loss` gives only the fixture driver network administration in its private
namespace. Both the Host and optional Swift client run without those privileges.
The driver configures 20% random loss, records actual qdisc counters, rotates
between loopback source addresses, discards selected positive receipts, then
forces 100% loss. It clears the impairment before replay, repeats all IDs and
checks the authoritative transcript. A source address change models a route
handoff. It cannot establish how a physical modem behaves.

For actual portable app admission and retry, build the test client as described
in the iOS repository's mobile simulation guide and provide `MOBILE_CLIENT`.
Use `--client --loss --turns 32` to admit messages while offline, send them
after a process restart under loss and restart twice to replay and verify.
Each Swift phase includes elapsed time, user plus system CPU time, page
faults, block input and involuntary context switches for the full Linux
process. Keep these distinct from the client's in-process timers. Cold
startup on a loaded VM can dominate the first save.
`--observe-client` adds a counting proxy. This changes the packet-loss
experiment by adding a second loopback leg. Timeouts without a completed
response are not charged as a successful HTTP transfer.

`--client --lists` exercises the portable API client with concurrent list
mutations. With `--mobile` it corrupts a patch digest on each route and checks
the following unconditional read. The fixture must be recent enough to
support the corresponding features. A failed or partial capture is not a
measurement.

## Reading the comparisons

`python3 analyze.py before.json after.json` rejects mismatched workloads,
missing turns, inconsistent HTTP lengths, invalid frame sizes and missing
messages. Only compare complete runs. The `lists` phase excludes fixture
writes. The `repair` phase includes intentionally invalid responses on the
candidate and is reported separately. Timed-out attempts report whether
the local socket accepted the request. HTTP totals include only completed
transfers. The qdisc counters measure the impaired interval independently.

```sh
bash fixture.sh "$HEAD" --mobile --paired --agents 35 --turns 12
bash fixture.sh "$HEAD" --mobile --resume --turns 5
MOBILE_CLIENT="$CLIENT" bash fixture.sh "$HEAD" --client --lists --mobile --agents 18
MOBILE_CLIENT="$CLIENT" bash fixture.sh "$HEAD" --client --loss --turns 32
```

Paired mode alternates which request goes first, rotates through Brotli,
gzip and zstd, and verifies that both clients start with the same JSON and
validator. The paired totals use only changed responses that reconstruct
byte-identical JSON. See `proof.samples` for the order of each pair and
individual measurements. The first read after a mutation also fills the
normal response cache, so report cold-first and warm-second costs separately.

Resume mode uses three disconnected windows of the given number of turns.
The first Last-Event-ID predates the Host generation and must elicit a
truncation marker. The next two cursors are real IDs from that generation.
The driver verifies ordered nonduplicated event IDs and compares the restored
transcript with every posted message. Resume timings include reading the event
backlog and the transcript. They do not measure drawing the screen.

## Paired transcript mode

Run `bash fixture.sh "$HEAD" --mobile --pages --agents 1 --turns 6 --seconds 60`
with a Host offering `events_log_delta`. Two simultaneous streams follow
the same chat. One reader fetches each real `/log` cursor. The other asks for
`rows=log`, checks the agent, session, conversation, cursor and visibility,
and fetches only when no complete page is usable. Every resulting page,
including the preview, must equal the first reader's answer. The driver
also checks the contents and sequence of both numbered and live channels,
excluding the connections' own stream IDs.

Sum the `cursor` and `pages` phases separately. Each includes its own stream
handshake, every observed chunk through the end of the window and all its
actual reads. The one shared sender, setup and final verification are outside
those totals. The driver checks once per turn and does not model the timing
of a native app's background maintenance.

Add `--client` with `MOBILE_CLIENT` to pass the unmodified event data and the
two bounding read results to the app's portable decoder. The driver requires
the reconstructed turns and metadata to agree. Only the count leaves the
container.

## Abrupt termination at the send boundary

With the portable client mounted, run
`bash fixture.sh "$HEAD" --client --interrupt --turns 16`.
The loopback observer withholds the first complete HTTP 200. The fixture
terminates its own Swift child while it is waiting for the reply, confirms
that exact ID in the live test transcript, then launches a new process and
replays the entire saved queue. A third process checks IDs, text, uniqueness
and an empty queue. The interrupted response bytes were read at the observer.
They never reached the first client. This experiment runs separately from
packet loss, without network administration capabilities.

## Concurrent retries

`bash fixture.sh "$HEAD" --mobile --race --turns 32` synchronizes three
senders on different loopback addresses. Each submits the same ID, trace and
body as the others before moving to the next ID. Every response must be
positive, and every identity and its text must appear once in the final
transcript. `sender_span_ms` is the spread of request start times for each
group. This tests competing retries separately from network loss.

## Same-minute comparison

Use `bash fixture.sh "$HEAD" --mobile --client --mixed --agents 32 --seconds 60 --turns 6`
for a single mixed workload with two readers watching the same changes.
The ordinary reader uses compressed lists, revision cursors and gzip events.
The mobile reader also negotiates the incremental lists and complete cursor
pages. Both start with the same warm representations. Each changed list
must reconstruct identical JSON and retain the same tag on the two clients.
The Swift decoder checks every carried cursor page against the ordinary GET.
The list request order alternates each turn.

One sender makes the three shared writes per turn. In the JSON output of
`python3 analyze.py capture.json`, `mixed.before` and `mixed.after` each
include those same writes exactly once, along with that reader's GETs
and event chunks. The separate `warm`, `cursor-open`, `pages-open`,
`setup` and `verify` phases are outside the active window. Adding the two
workloads together would double count the shared sender. Unnumbered idle
heartbeats and comments stay in the byte counts. Compare `application_events`
when their cadence differs. Vary `--turns` at the same duration and roster
size to measure quieter and busier minutes.

## First send on a stale path

With the updated portable client, add `--stale-path` to `--client --loss`
and use at least two messages. It keeps 100% packet loss until the first
POST fails. An unprivileged supervisor checks the on-disk transition from `prepared` to
`inFlight` to `unconfirmed`. The other messages must remain prepared and
their original IDs must survive. After a process restart the entire drain
runs under 20% packet loss. The final read checks both the order of all
user IDs and their exact text. A failure or an unobserved state is reported
as an incomplete trial.

In this mode `counters` measures the replay interval. `initial_drops`
counts the preceding blackout. `deferred` is the number of later messages
left prepared behind the failed item. The client records one failed send
invocation, followed by the saved queue after restart. The kernel counters
cannot establish how many HTTP attempts reached the other side. In the default loss scenario, the first send phase
runs under random loss and the final replay uses a recovered path.

## Repeated failure during recovery

Run the following in the same disposable fixture with the ordered Swift client.

```sh
MOBILE_CLIENT="$CLIENT" bash fixture.sh "$HEAD" --mobile --client --loss --handoff --turns 24 > "$EVIDENCE/handoff.json"
python3 analyze.py "$EVIDENCE/handoff.json"
```

The driver saves the queue with 100% loss, checks for zero network use,
then attempts the first POST without restoring the route. On timeout, all
later messages must still be prepared. Replay uses 20% random loss. An
observer reads the complete Host response but withholds it from the Swift
process at messages 1, 8, 16 and 24. After each held reply the driver stops
both of its children, reconnects to the same data directory and verifies
the Host identity, agent, transcript and saved queue before retrying.
Every intercepted POST must use its original ID, trace and text. A retry
must keep the full request body unchanged after JSON decoding. Only the
last accepted item should still be in doubt. A final retry must
empty the outbox. For other queue lengths (6–80), the two interior stops
are at one and two thirds of the queue, rounded down.

The saved client endpoint stays fixed. The observer uses a different
loopback source address upstream on each restart. This models route changes
with a stable Host identity. The private namespace impairs both legs, and
unimpaired verification traffic runs between these windows. Only the
network controller holds network administration capability. Both the
server and Swift process run under the same unprivileged test supervisor.

The 24-message case requires 28 successful responses at the observer.
`proof.response_bytes` counts all 28, including the four withheld replies.
The initial failed connection has no HTTP response. Per-window kernel
counters and the interrupted attempt numbers are in `proof.crashes`.
This experiment is separate from the ordinary loss trial without an observer.

## Application bytes and Linux interface counters

Use one reader in each disposable network namespace so a second reader
cannot add bytes to the observation. These three runs separate the effect
of list deltas and compressed events from that of carrying complete log
pages. Keep the workload dimensions and connection policy the same.

```sh
bash fixture.sh "$HEAD" --link-stats cursor --reuse-http > "$EVIDENCE/ordinary.json"
bash fixture.sh "$HEAD" --mobile --link-stats cursor --reuse-http > "$EVIDENCE/lists.json"
bash fixture.sh "$HEAD" --mobile --link-stats pages --reuse-http > "$EVIDENCE/pages.json"
python3 analyze.py "$EVIDENCE/ordinary.json" "$EVIDENCE/pages.json"
```

Repeat without `--reuse-http` to give each active HTTP request a new
connection. With that switch, the driver opens one HTTP/1.1 connection
after the active window begins and closes it after the last response.
Requests are sequential. If the socket fails, the trial fails without
resending the request. In both policies the event stream stays on its
own socket across the idle and active windows.

The `interface` section in each analyzed result reports the transmit
counter on Linux loopback, including TCP/IP and acknowledgements. Both
directions traverse the same interface. Adding receive bytes again would
double the total. The snapshots also include TCP opens, segments and
retransmissions. The audit checks for extra connections, counter resets,
mismatched send and receive totals, traffic outside the sampling windows
and missing direct reads without corresponding page event IDs. It matches
the stream headers and every measured chunk to the open socket's Linux
TCP receive counter. Bytes arriving during a counter sample invalidate
the trial. The driver checks ordered IDs, revisions, roles, text, visibility,
the final cursor and conversation identity against the final transcript.
Use the paired comparison above to validate all page metadata separately.

These are independent fixtures with fresh identifiers, clock values and
compression state. Linux can group segments. Interface counts do not
measure modem wakeups or include TLS, relays or a physical link.
