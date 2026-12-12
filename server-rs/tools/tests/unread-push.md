# Unread and push regression lab

This fixture starts the actual Host executable with a private home, fresh database, loopback listener, three new full-scope pairings and no accounts or peers. A scripted backend answers prompts. A held local stand-in supplies the active turn for a single explicit note. The only push destination is an in-memory loopback relay. Docker must have a read-only root, an unprivileged user and only a loopback network interface. The runner mounts the named binaries and test scripts read-only. It accepts neither a running Host nor an external endpoint.

## Run from an isolated checkout

Compile on the build VM. From the checkout root the command is

```sh
BUILDBOX_SEED=0 buildbox-cargo . build --locked --manifest-path server-rs/Cargo.toml \
  -p clarp-host -p clarp-shim --config profile.dev.debug=0
```

Run the following from the corresponding checkout copy on the VM. Supply a local image with Python 3.12 or later and libc compatible with the binary. The launcher resolves the local image to its digest and cannot pull an image.

```sh
bash server-rs/tools/tests/run-unread-push server-rs/target/debug/clarp-host \
  python:3.12-slim --rounds 40 --seed 246 --reminders
```

After testing, drop the checkout copy from its original worktree with `BUILDBOX_SEED=0 buildbox-cargo drop .`. Use the same `BUILDBOX_COPY_DIR` as for the build when overriding the default.

## What to look for

A successful process exits zero and prints one `finished` record. Each `complete` describes a new disposable database. An attempt includes refusals and simulated lost acknowledgements. The accepted alert count excludes silent events and counts each device separately. The relay rejects a duplicate accepted alert across two grants bound to one device. Synthetic credentials stay out of the summary.

- The default run covers same-token renewal, changed APNs environment, visible and stale reads, dismissed decision cards, quiet chats, hard restart, a replaying event-stream client, rotated and dead tokens, backoff, ambiguous delivery and an explicit note in a coordination turn. The production roster stream is Server-Sent Events at `/events`. One client resumes by event ID and another recovers from a truncated history. A separate reference fold reorders a snapshot, SSE and phone messages in all 720 possible orders.
- `--rounds N --seed S` chooses a repeatable sequence of sessions and read races. Two clients acknowledge the same observed end while a third submits an old counter. The order of replies, duplicate echoes and snapshots differs on each client.
- `--reminders` exercises the actual three-minute hold, including a desk appearing during backoff, a later question surviving an earlier reply's read, a read or withdrawn question, a token rotation and an archived pending chat. The fixture waits for the durable timer rows before killing the Host.
- `--provider-backoff` adds a real fifteen-minute wait for a simulated provider 503 across restart. It includes the desk cases. `--soak-until UNIX_SECONDS` repeats on fresh homes with incrementing seeds until a round finishes on or after that timestamp. It uses the longer timer unless only `--reminders` was selected.
- Place `--desktop /absolute/path/to/chat_cursor-HASH` directly after the image name to drive the production desktop engine with its integration-test binary. The driver reads its disposable pairing over a private pipe. Its stage handshake distinguishes selection, a loaded transcript, an incoming unread reply and the visible end. The separate Slint check named `unread` drives actual wheel and keyboard events, reads the accessibility tree in six languages, saves screenshots at 22px text and 130% interface scale, and simulates a transient read refusal.
- After the Desktop argument, add `--mobile /absolute/path/to/unread-ios` to pair the portable iOS peer from the companion app repository. This standalone case requires the Swift runtime and Python in the isolated image. A tablet causes replies on a new chat while the desktop and mobile clients use their normal HTTP APIs and decode the simulated provider’s real payloads. It checks the closing revision, scroll state, stale automatic read, failure notice, explicit Mark Read and replacement of the session by another agent. The mobile peer uses the portable core, so this case does not exercise UIKit or Apple's notification delivery.
- Add `--worker /path/to/worker` after the mobile argument to deliver the same alerts through the companion relay's local Worker, D1 and an in-memory HTTP/2 peer. Provide a clean source snapshot with dependencies from its lockfile and Node in the image. The runner gives the mobile peer only one disposable pairing and actual signed delivery payloads. Check for `signed-mobile` with five distinct accepted alerts, four read clears and no duplicates.
- `--multi-host` pairs one synthetic phone with two simultaneously running Hosts that each have a chat named Oak. It tests badge aggregation, delayed reads, distinct collapse IDs, and a deleted agent’s receipt arriving after its replacement.
- `--queue-restart` holds one recipient’s acknowledgement, creates a second urgent question and kills the Host. The three unattempted deliveries must recover while the ambiguous submission stays single. Add `--fcm` to hold the Android lane while the other phone receives both cards. Add `--baseline` to measure the earlier implementation.
- `--fcm` runs a separate three-client comparison using a disposable Android token service, a synthetic project and the same APNs peer. This option needs Python and either OpenSSL or Node inside the container to create an ephemeral signing key. It compares real Host payloads on both transports, drops an acknowledgement, rotates a throttled phone, passes a read during backoff, refreshes a refused sender credential and handles a dead registration. With `--fcm --baseline` it measures how many copies reached the peer before the retry fix.
- `--baseline` is a diagnostic for a Host without `chat_read_cursor`. It emits the observations even when that Host accepts a stale read, retains an obsolete grant or counts a muted reply. Its exit status describes the probe itself.

This test observes the Host wire protocol and the simulated relay's acceptance. The Worker integration lab separately exercises its HTTP/2 encoder, signing, grants and provider responses. A provider acceptance cannot prove a phone displayed the alert. A read restored from the next roster can repair a dropped silent push.

## Focused concurrency checks

Pass one `--race` name per invocation. The `handoff` and `portrait` cases use the FCM fixture image described above. Every case uses new synthetic pairings and a fresh disposable database.

- `--race archive` aligns the due times of 16 committed reminders after stopping the Host. Eight archived chats each have two waiting recipients. A later marker orders the check after all claims. Only this focused case advances the due times. The longer `--reminders` case verifies the real interval.
- `--race claims` injects a transient SQLite delete failure on the reminder table. The read and withdrawn controls must remain silent after recovery. The outstanding question must reach its recipient once without a restart.
- `--race epochs` refuses a silent clear through a reply from the previous process. A newer clear after restart cannot suppress its retry. The corresponding same-process control must suppress it.
- `--race helpers` enables helper reports, queues one behind a delayed response, and snoozes its parent before a third report. Only the first report can reach the phone.
- `--race handoff` holds the Apple path across the entire five-second lifetime of an urgent question. It then holds Android, rotates the address of a queued silent clear and reply, and adds an unrelated pairing.
- `--race portrait` compares a short image route to an oversized optional image URL. The Apple and Android payloads must retain the same decision revision and full button labels.
- `--race covered` restarts across an earlier question and a later automatic read. It holds one known refusal, then tests the opposite issue order in another chat. Only a question that the read did not cover may retry.
- `--race generations` puts a Host restart between a question and a reply. The opposite order runs in another chat. A third process acknowledges both replies and a fourth delivers the timers. Only the question asked after its reply should reach the phone.
- `--race cold-card` archives two questions and restarts. A phone resolves a delivered card and its desk withdraws another before the first reminder. Both operations must find the archived agent without restoring the chat.
- `--race exchange` uses the FCM image. It changes registration and eligibility while the stand-in holds both the initial access token exchange and a refresh after a 401. No withdrawn, read or revoked notification may be submitted after the wait.
- `--race actions` replaces a chat under a still visible notification and checks that the old Reply, Mute and Retry buttons cannot operate on the new agent.
