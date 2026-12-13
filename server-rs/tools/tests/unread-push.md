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
- `--provider-backoff` adds a real fifteen-minute wait for a simulated provider 503 across restart. It includes the desk cases. After withdrawal the test waits for the relay to write both dismissal responses before tearing down the Host. The `answered_clears` field counts these two responses separately from the alert acceptances. `--soak-until UNIX_SECONDS` repeats on fresh homes with incrementing seeds until a round finishes on or after that timestamp. It uses the longer timer unless only `--reminders` was selected.
- Place `--desktop /absolute/path/to/chat_cursor-HASH` directly after the image name to drive the production desktop engine with its integration-test binary. The driver reads its disposable pairing over a private pipe. Its stage handshake distinguishes selection, a loaded transcript, an incoming unread reply and the visible end. The separate Slint check named `unread` drives actual wheel and keyboard events, reads the accessibility tree in six languages, saves screenshots at 22px text and 130% interface scale, and simulates a transient read refusal.
- After the Desktop argument, add `--mobile /absolute/path/to/unread-ios` to pair the portable iOS peer from the companion app repository. This standalone case requires the Swift runtime and Python in the isolated image. A tablet causes replies on a new chat while the desktop and mobile clients use their normal HTTP APIs and decode the simulated provider’s real payloads. It checks the closing revision, scroll state, stale automatic read, failure notice, explicit Mark Read and replacement of the session by another agent. The mobile peer uses the portable core, so this case does not exercise UIKit or Apple's notification delivery.
- Add `--worker /path/to/worker` after the mobile argument to deliver the same alerts through the companion relay's local Worker, D1 and an in-memory HTTP/2 peer. Provide a clean source snapshot with dependencies from its lockfile and Node in the image. The runner gives the mobile peer only one disposable pairing and actual signed delivery payloads. Check for `signed-mobile` with five distinct accepted alerts, four read clears and no duplicates.
- `--multi-host` pairs one synthetic phone with two simultaneously running Hosts that each have a chat named Oak. It tests badge aggregation, delayed reads, distinct collapse IDs, and a deleted agent’s receipt arriving after its replacement.
- `--queue-restart` holds one recipient’s acknowledgement, creates a second urgent question and kills the Host. The three unattempted deliveries must recover while the ambiguous submission stays single. Add `--fcm` to hold the Android lane while the other phone receives both cards. Add `--baseline` to measure the earlier implementation.
- `--fcm` runs a separate three-client comparison using a disposable Android token service, a synthetic project and the same APNs peer. This option needs Python and either OpenSSL or Node inside the container to create an ephemeral signing key. It compares real Host payloads on both transports, drops an acknowledgement, rotates a throttled phone, passes a read during backoff, refreshes a refused sender credential and handles a dead registration. With `--fcm --baseline` it measures how many copies reached the peer before the retry fix.
- `--mixed-push --rounds 60` uses the same isolated image as `--fcm` for a three-client race on both transports. Each reply and its read must have exactly the same identity and counters on the two providers. Halfway through, the Android peer refuses a reply with a 12-second wait. The address rotates before the retry. Every alert and clear must arrive once at the right address, and only Apple may receive the final control after Android unregisters. This can run alongside the desktop client and the real provider waits.
- `--baseline` is a diagnostic for a Host without `chat_read_cursor`. It emits the observations even when that Host accepts a stale read, retains an obsolete grant or counts a muted reply. Its exit status describes the probe itself.

This test observes the Host wire protocol and the simulated relay's acceptance. The Worker integration lab separately exercises its HTTP/2 encoder, signing, grants and provider responses. A provider acceptance cannot prove a phone displayed the alert. A read restored from the next roster can repair a dropped silent push.

## Desktop rendering and shortcuts

Use the desktop's headless check runner with a debug build that has the
`e2e` feature. Both cases use private fixture Hosts.

- `unread` follows a streamed reply while scrolled up, changes the language
  in place, and checks the row and counter descriptions in all six languages.
  End triggers a guarded read. The fixture refuses the first attempt and
  checks the retry. The test also exercises local snooze, a replaced agent,
  Ctrl+J and Ctrl+K, a 180-pixel sidebar, and compact mode at 180% label size.
  With the agent list held back, it opens a replacement transcript and
  checks the visible reply for a question belonging to the previous agent.
  After the list catches up, the old menu must leave the new chat awake.
- `unread-peers` installs two Hosts with identical chat names. It uses real
  shortcut events to select each Host, ignores a decision naming the wrong
  owner, and checks that a new agent cannot inherit an earlier local snooze.
  It also loads an older result while a new reply is unread, uses End to
  read the reply on its own Host and opens an archived peer notification
  without opening the archive list first. The archived question must
  appear under its own reply on the peer.

The desktop engine's `chat_cursor` tests distinguish two kinds of reconnect.
When the Host repeats its capability check on the same connection, hold the
first HTTP read and revisit the visible end. Only one request may leave the
desktop. When the entire HTTP connection changes, the old receipt must be
ignored. If the new snapshot is still unread, only a fresh display check may
submit the guarded position again.

The empty-delta tests check single and repeated visits to active and archived
chats. The repeated visit holds one transcript response, selects the same cached chat again, and arms a second
hold before releasing the first. The old response cannot authorize a read
for the new visit. The final empty response must wake the visible chat even
when there is no active roster row to update.

The `notification_reconnect` tests also hold one Mark Read lookup while Mute
finishes on a second popup for the same agent. They run with a chat already
archived and with a remote archive after both clicks. Each case must keep the
unrelated selected chat in place and send one guarded request for each action.

## Focused concurrency checks

Use `--desktop /path/to/chat_cursor-... --race archive-click` to check archived notification actions against a real disposable Host. The desktop opens four archived chats, three with names that overlap fixed HTTP routes. The paired phone must receive one silent clear per visible reply. After deletion and recreation, a click for the previous owner must leave the new unread mark alone.

Pass one `--race` name per invocation. The `handoff`, `portrait`, `choices`, `grouping` and `connector-card` cases use the FCM fixture image described above. Every case uses new synthetic pairings and a fresh disposable database.

For signed relay delivery, supply `--worker /path/to/worker` directly after
the image, followed by `--race choices`, `--race grouping` or `--race connector-card`.
These cases use the local Worker dependencies described above, a test
installation and its signed frames. They do not require the mobile binary.
The first two check the decision labels, priority and identity against FCM.
The last verifies both providers deliver a link to the full card and then
clear just that decision on resolution.

To check the phone decoder as well, put `--mobile /path/to/unread-ios` before
`--worker` on those three cases. No desktop argument is needed in this mode.
The portable iOS peer reads the frames received by the simulated Apple endpoint.
It checks the option IDs, full labels and revision-specific categories. For an
open-only question it checks that no answer is available and that the clear
leaves a different question and another Host alone.

- `--race archive` aligns the due times of 16 committed reminders after stopping the Host. Eight archived chats each have two waiting recipients. A later marker orders the check after all claims. Only this focused case advances the due times. The longer `--reminders` case verifies the real interval.
- `--race card-clear` withdraws a delivered decision and reads its chat while Apple submissions are blocked. After restart the two original phones must each get both distinct dismissals. The third phone joined later.
- `--race card-before` and `--race card-after` use the FCM fixture image. They hold SQLite writes in the disposable databases to stop the Host just before or just after the agent commits a withdrawal. In both cases the HTTP request is still unanswered. Only a committed withdrawal may dismiss the question on restart. A further restart must leave both phones with one dismissal each.
- `--race card-expiry` archives an agent after a 15-second question reaches the phone. The Host restarts before the real deadline. Expiry must retire the lookup and dismiss the alert once, without restoring the agent.
- `--race card-lifetime` runs for 15 real minutes with the FCM image. Both phones rotate before the desk reminder. The archived agent stays closed across two Host restarts. Only the new routes may receive the three-minute reminder and the fifteen-minute dismissal.
- `--race card-list` inserts one synthetic approval row in the stopped fixture’s local broker database. A paired phone asks for pending approvals immediately on restart. The full question must be available, then disappear after withdrawal. This uses no connector account or external action.
- `--race card-recover` repeats the committed withdrawal and refuses the first local dismissal transaction during recovery. The prepared recipients must survive. Both phones must receive their dismissal after storage recovers without a further restart.
- `--race card-disconnect` closes the request connection after the Host prepares both phones, with the agent write still held. The accepted withdrawal must finish without a restart. A repeated withdrawal may not cause another dismissal.
- `--race card-undo` interrupts the acknowledgement of a completed Undo. It waits past the old hold, restarts the Host twice and opens the pending question directly from the original alert. Neither restart may deliver a second dismissal for the reopened question.
- `--race deleted-clear` uses the FCM fixture image. Refuse both phones’ silent clears, remove the chat, assign its name to a new agent and advance the two retry deadlines while the Host is stopped. Each phone must get one clear for the original owner, and the two new replies must remain unread.
- `--race replaced-read` holds the original clear during deletion and a read on the replacement in the same Host process. Apple refuses that first clear and a separate control. Both providers must accept one clear per owner and leave the replacement’s next reply unread.
- `--race android-clear` uses the FCM image. It holds a submission, advances the same chat’s read boundary with Mark Read, rotates one registration and adds an unrelated phone before restart. Only the two original recipients should receive the new clear.
- `--race clear-restart` refuses one silent clear and holds another phone’s response. Desktop reads a second chat and the Host restarts. Both queued deliveries and the known refusal should recover. The submission with no acknowledgement must remain single.
- `--race atomic-read` refuses a read during its cursor write, then a full selection during the final focus write. Both transactions must leave the stored cursor and reminder intact without telling other devices the chat was read. A retry after restart must produce one clear.
- `--race claims` injects a transient SQLite delete failure on the reminder table. The read and withdrawn controls must remain silent after recovery. The outstanding question must reach its recipient once without a restart.
- `--race epochs` refuses a silent clear through a reply from the previous process. A newer clear after restart cannot suppress its retry. The corresponding same-process control must suppress it.
- `--race helpers` enables helper reports, queues one behind a delayed response, and snoozes its parent before a third report. Only the first report can reach the phone.
- `--race handoff` holds the Apple path across the entire five-second lifetime of an urgent question. It then holds Android, rotates the address of a queued silent clear and reply, and adds an unrelated pairing.
- `--race portrait` compares a short image route to an oversized optional image URL. The Apple and Android payloads must retain the same decision revision and full button labels.
- `--race choices` sends a short question and an oversized Unicode question through both provider fixtures. Each must keep the exact three choices, revision and destination within the byte budget.
- `--race grouping` uses 750-byte and 2,100-byte session names. Both providers must accept each question once, keeping its route and all actions while omitting redundant grouping metadata.
- `--race covered` restarts across an earlier question and a later automatic read. It holds one known refusal, then tests the opposite issue order in another chat. Only a question that the read did not cover may retry.
- `--race generations` puts a Host restart between a question and a reply. The opposite order runs in another chat. A third process acknowledges both replies and a fourth delivers the timers. Only the question asked after its reply should reach the phone.
- `--race cold-card` archives three questions and restarts. A phone resolves one delivered card, matches a typed approval before resolving another, and its desk withdraws a third before the first reminder. Each operation must find the archived agent without restoring the chat.
- `--race connector-card` uses the FCM fixture image and a synthetic approval with no external action. It archives the agent and restarts before delivering the reminder. Both providers must receive the original question and a route to the card without direct answer buttons or the argument context. After another restart the phone opens that exact card before fetching the roster. A third restart checks that declining the request takes effect immediately, without opening the archive or entering an Undo window.
- `--race connector-reply` leaves the agent unmuted. Both phones must clear only the card. The new unread position must identify the separate scripted assistant reply and its revision. The `connector-card` case mutes this reply before the last restart to check the dismissal in isolation.
- `--race exchange` uses the FCM image. It changes registration and eligibility while the stand-in holds both the initial access token exchange and a refresh after a 401. The fixture also snoozes a helper’s parent during a credential refresh. No withdrawn, read, snoozed or revoked notification may be submitted after the wait.
- `--race pairing` verifies that the first pairing of an unowned token cannot inherit the previous push grant. The control phone remains reachable. A fresh grant from the new owner survives a renewal that omits it.
- `--race actions` replaces a chat under a still visible notification and checks that the old Reply, Mute and Retry buttons cannot operate on the new agent.

## Android app on a disposable tablet

The emulator runner uses KVM, a local Docker image with Python 3.12, OpenSSL and the emulator's shared libraries, the Android SDK emulator and platform tools, a default x86_64 API 34 system image and the companion app's debug APK with its shell push receiver. Run on a build VM with those inputs. The output directory must be new. The launcher creates a fresh virtual device in memory. It contacts only the Host it starts in the same loopback namespace. It never connects a USB device, host adb server or existing phone.

```sh
bash server-rs/tools/tests/run-unread-android "$host" "$image" "$apk" "$sdk" "$sdk/platform-tools" "$new_output" all
```

- `all` inspects the accessibility tree in six languages, sets the system text scale to 1.8, toggles dark mode and uses Ctrl+Tab and real swipes. It checks an injected 503, scrolling, muted rows, replayed alerts, foreground suppression and a remote read.
- `badge` needs a debug build whose delivery probe returns each child notification's `number`. It withholds one of two chat alerts, redraws the other and applies a silent read while the launcher is in front. It then checks how two delivered children share the total, including their phone and watch actions. The test observes the numbers available to Android launchers. The launcher decides how to display them.
- `priority` delivers a normal reply, an urgent decision and an explicit note from a coordination turn. It compares Apple and Android delivery settings and verifies all three choices on the Android notification and its watch actions. Withdrawing the decision must leave the normal reply unread. Repeating the decision push after dismissal must leave it dismissed. The explicit note appears once even when both the note request and push repeat.
- `open-card` uses a synthetic connector approval on the integrated Host. Only Open may be offered on the delivered Android notification and its watch metadata. The context stays inside the card. An ordinary reply in the same chat must keep its own actions and unread count through withdrawal and replay. For a second question the fixture stops the debug app process, taps Open in the system shade, checks the full card and declines it. Replaying the question after its dismissal must leave it dismissed.
- `send-owner` refuses one synthetic send from the debug app. Replacing its chat must leave the failed message and its Retry action out of the new owner's transcript, without making another send attempt.
- `cold` opens the actual notification shade, stops the background process, presses Mark Read and requires exactly one guarded request. The Wear action is inspected on the phone.
- `roster` reuses chat names with the agent list, a portrait lookup and a hidden transcript arriving out of order. The bridge holds real HTTP responses and controls SSE ordering while preserving viewport negotiation. It withholds lifecycle events, replays a counted Host notification and sends preview patches as barriers. The app must keep the replacement after a late 404, recover an unread badge after a stale snapshot and keep the replacement’s own transcript preview.
  - The Host renames and archives an open chat while its first page waits. Only the complete archived row can supply the new profile name. The app must show that name before the test releases the held reply. An already read reply generates zero reads.
  - A second open chat moves into the archive with one unread reply. It must stay unread until the reply reaches the display. Exactly one conditional read, naming that agent and position, can follow. An older archive page must leave the verified chat in place.
  - Replacing that archived chat while preserving the archive count must retire the previous visit. The replacement keeps its unread reply. The test records screen captures, accessibility labels and the requests observed by the loopback bridge.
- `archive` runs the archive portion on its own fresh pairing. It uses the same checks for the visible reply, earlier page, owner and unread position.
- `page-first` replaces an archived chat before the app receives the repeated archive page. The old conversation must become unavailable as soon as that page arrives, even with all lifecycle events held. After those events and a transcript refresh, the replacement must still have one unread reply. The test opens it from the archive and holds its first log response. The new profile must show no previous owner's reply. Releasing the log must produce exactly one read for the new agent.
- `page-early` repeats the same replacement, but withholds the lifecycle and transcript events until after the user opens the new profile. The previous reply must be absent even when the new log cannot have been prefetched.
- `card-owner` holds the new agent's decision list until its reply appears. The earlier decision must be absent throughout, and only the current question may appear after release.
- `visit-tap` verifies that a new owner's actual notification can open its chat over an unavailable visit to a previous owner. `visit-cover` first opens and cancels an Android share chooser. That temporary cover must leave the original screen unavailable and the new chat unread until the notification tap.
- `joined` accepts five more positional arguments. Supply the desktop test binary, portable mobile peer, its Linux runtime library directory, the Worker test snapshot with dependencies, and the Node executable. All inputs are mounted read-only. The desktop engine, phone core and Android app see the same Host. A scripted sender holds the synthetic Android transport registration. The runner compares each signed HTTP/2 frame against the Host's FCM data and injects the FCM data through the APK's debug receiver. It takes Android offline during a desktop read, restarts it before providing a silent push, delays a reply until after a read, then reuses the session with a new agent. Require `signed-mobile`, `joined-complete` and exit zero.

The Android checks retain the accessibility labels and screenshots in the new output directory. All names and messages are synthetic. The FCM delivery service and Apple notification center stay outside this test.
