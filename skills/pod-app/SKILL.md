---
name: pod-app
description: Discover and run Pod iOS, Android and Desktop commands, inspect live UI, find and play audiobooks, audio and podcast artifacts, edit drafts and themes, control chats, calls, settings and saved Hosts.
---

# Pod app control

Use on a Host advertising `client_control` (contract 274+) with an iOS, Android or Desktop app that publishes device state (Android needs `client_control_android`, contract 297+). The CLI uses the current turn's Host and credentials. No approval step is needed. An agent that works for an organization (`multi_org`, contract 346) is refused all of it with exit 77: the app is the user's own.

**Inspect first.** Run `pod-app devices --json`, then `pod-app state --device ID --json` and `pod-app schema --device ID --json`. Use the actual device ID, setting paths, Host IDs and supported actions. Schema lists the Host vocabulary and the online clients' supported actions. State is the last report. Online means seen within 90 seconds. Ask for a new report with `pod-app do state.refresh --device ID`.

Use `--device ID` for one app. `ios`, `android`, `desktop` and `all` include offline devices. Without a selector, device commands use the most recently seen app. Devices, schema and history default to the fleet. All commands accept `--json`. Add `--wait-ms 5000` to wait for receipts (default 0, maximum 15000). Check each command ID and status. **Pending means queued**, including after a timeout. Check `pod-app history --device ID --limit 20` before repeating any action. Pending commands expire after 24 hours. On failure inspect the error and current state.

## Testing cards in a simulator

To test actions requiring the user’s own pairing, issue the simulator’s
pairing code with the disposable test Host’s own token and no turn header.
Tap the card after the app has sent its receipt for any open `pod-app` command.

## Whose words reach the Host

After delivery over events or a device fetch, the Host treats affected
messages and forms as app actions until that command’s receipt or expiry.
A wake narrows a targeted command to its own chat or decision. It does
not end another command. Do not click approval controls by pointer.
Old apps can send a queued draft after their receipt. Never treat an
agent’s draft as consent, even then.

On Hosts advertising `client_control_by_agent` (contract 394) the app is told
with each command who it is from. `history` and the answer to a command show
the same: `by_agent` is your name, and `turn` is `owner` where your user had
asked for it in the turn you sent it from, otherwise `person`. Both are null
for a command of the user’s own.
What was written for a chat you may not read stands there as
`private chat, not shown`; what you wrote yourself you see.

An agent answering a decision in chat must quote the user’s later message
in that chat or its own readable chat. Use `pod-app do decision.resolve
--params '{"id":"DECISION_ID","option_id":"accepted","reason":"exact words"}'`
only after the user has explicitly answered this question. The Host checks
the answer before any device runs a command. Dismiss can withdraw your
own question only. See `pod-decisions` for the same rule from the CLI.

## Live commands and UI

Host contract 275 (`client_control_v2`) adds discovery for iOS and Desktop builds that publish a command catalog and UI. Check what each app actually advertises. Older apps can still use the contract 274 examples below.

```sh
pod-app commands --device ID --json
pod-app commands --category chat --search pin --device ID
pod-app ui --device ID --json
pod-app do open.artifact --params '{"id":"ARTIFACT_ID"}' --device ID --wait-ms 5000
```

Use `do` with **any** advertised ID and a JSON object matching its `params_schema`. New client commands work immediately. Read `available` and `disabled_reason` for context. The client decides at execution time and returns the receipt. To queue an unlisted ID for a v2 client, add `--force` to `do`. A group dispatch requires every target to support the ID. Select one device for platform-specific commands.

`commands` and `ui` return the last report even offline. Check `devices` for freshness. Schema includes `device_commands` and `ui` for the most recently seen online device matching the selector. UI can include the active sheet, chat and item, draft, search, tabs, Theme Studio and focus. Treat drafts as private. Check the active chat before sending. `composer get` reads the reported text. A missing UI or draft returns null.

### Use the page in front

On Hosts advertising `client_control_page_words` (contract 400), use any page of an app that lists `ui.row_open` in
`commands` by what stands there. Prefer a command of its own where there is one: it does not depend on what is open.

```text
ui show                       where the app is, and every button, switch, field and text there by name
ui press ROW                  also answers a question or picks from a menu
ui switch ROW [on|off]
ui adjust ROW up|down
ui type ROW TEXT              replaces what stands in the field
ui menu ROW [ITEM]            without ITEM it opens the row's menu
ui scroll down|up | ui back
```

Each waits for the app and prints the page as it is then, so look at that before the next step. Name a row as it is
printed, or by how that begins. The list in front is meant; `--surface ID` names another one. With `--json` the page is in
`.commands[0].result.ui`.

`failed: ambiguous` lists the rows that fit. `ask_user` means that your user's yes is missing: ask them first.
`use_decision_command` means that the button answers a decision card, which only your user's own words do: see "Whose
words reach the Host". `use_composer_command` means a field whose text goes to an agent as your user's own: write a
chat's message with `pod-app composer set`, or send it with `agent.prompt`. `expired` means that the app did not
answer in time and will not do it later. Exit status 3 means that the app has not answered yet. A password or a code
reads `hidden`, and what another person wrote is not shown. A chat that you may not read is `private chat, not shown`.
Nobody else can read later what the page said or what you typed.

### Desktop Host workspaces

On Desktop builds listing these tabs, use `nav.open` with a `route` of
`goals`, `janitors`, `explorer`, `terminal` or `processes` on the selected Host.
Goals and Janitors follow the enabled modules. Use `open.goal` with the durable
plan ID to select a goal. Goal actions use the displayed revision (contract 21+).
Janitor runs and triggers come from the Host. Only the enabled Intentions
hygiene worker supports **Run Now** (`intentions_hygiene`, contract 279, owner access).
An accepted sweep can still be pending. Check its run log before reporting success.

Explorer needs an agent session to list `@home`. Remote previews and downloads
use the Host text reader. Local image previews require a shared home filesystem.
Referencing a file edits the selected chat draft without sending it.
Server Terminal opens an authenticated home shell (contract 48, full-device
access). Leaving it disconnects the stream. Processes opens Host jobs and
their existing output and stop controls.

### Shortcuts

Use `--device ID` on each call. For commands that return data, such as `chat list` and `call status`, use `--wait-ms 5000` and read the receipt result.

```text
open artifact|decision|story|dashboard|media|goal ID
open settings SECTION
composer get
composer set|append TEXT
composer clear
composer send [TEXT]
chat list
chat open SESSION [--host-id ID]
chat new [NAME] [--backend B] [--model M] [--cwd PATH] [--persona P]
chat pin|unpin|snooze|unsnooze|mute|unmute|archive|unarchive SESSION
chat search QUERY
theme-studio open|preview [ID]
theme-studio close|reset
theme-studio set-token KEY VALUE
theme-studio save [NAME]
theme-studio delete ID
call status|end|mute|unmute|speaker
call start|add|hold|resume|switch|remove SESSION
app check-update|apply-update|reload|dismiss-sheet|focus-search|copy-diagnostics
```

For example, `pod-app composer append " next step" --device ID` preserves text literally. To pass text starting with an option, put options first and use `pod-app --device ID composer set -- "--help"`. Theme token values accept JSON or plain strings.

### Desktop fonts

On Desktop builds that list Paper Mono in the `setting.set` description, use
`pod-app set appearance.font "Paper Mono" --device ID` for the active theme
or `pod-app set desktop.preferences.codefont "Paper Mono" --device ID` for
code across themes. A saved Code font takes precedence over a monospace
reading choice. In an open Theme Studio draft, use
`pod-app theme-studio set-token fontFamilies '["Paper Mono"]' --device ID`
for body text or set `grammar.displayFace` to `paper-mono` for headings
when the key exists. Preview and check the receipt before saving.

### Spoken replies while recording

There is no setting of its own: unmuted, the user hears agents while they record
with Live Agent; muted (`pod-app audio mute --device ID`), nothing is spoken.
It takes an iOS build with client contract 154 or later; older builds
drop what is spoken during such a recording and show the written reply.
What an agent says waits for a pause in the user's speech and stops when they
talk again. An agent that Live Agent messages is asked to answer aloud from Host
contract 332 (`stream_of_thought_spoken_replies`).

If you are told that the user is recording, say one short sentence that names
its subject first and write the rest. In a recording without Live Agent, or where
the phone cannot keep its own sound out of the microphone, speech waits until the
recording ends.

### Audio and podcast playback

**Voice turns.** When starting an audiobook, podcast, or audio artifact for the user during a voice turn, do NOT speak after starting playback. Emit any brief acknowledgment before running `pod-app audio play-artifact` (or finish silently without `<speak>`), so post-action speech never interrupts playback.

On Hosts listing `audio find` in `pod-app --help`, search all readable sessions before choosing a device. Use `--session` to narrow the search. Title, summary, session, artifact ID and chapter titles match case-insensitively. Read `.artifacts[]` and use the exact zero-based `chapters[].chapter_index` (chapter 13 is normally index 12; with parts and sub-chapters, contract 316, match the title instead, since each of them that plays has an index, and `level` says its layer). The default limit is 20 matches.

On contract 275, check `pod-app commands --category audio --device ID` for the selected client's playback controls. Use the published audio artifact ID. Positions and deltas are in seconds. The optional `--speed` sets playback speed for the artifact. Without `--position` or `--chapter`, Desktop goes on from where the user left off on a Host advertising `audio_playback_progress` (contract 300); pass `--position 0` to start over. The older `audio speed` command changes the voice setting.

For "what did I play on Sunday?" or "how much of this book have I listened to?", use `audio history` on Hosts advertising `audio_playback_history` (contract 300). Turn a weekday into a date yourself: `audio history --day 2026-12-20`. For how much of a book, give part of its title and no time: `audio history "Set Your Voice Free"`; with a time, the percentages cover only that time. `heard_percent` counts a part played twice once, `listened_ms` is the time spent, and a chapter that is not listed was never played. Only listening reported by an app that supports it is there (Desktop does; other apps once they report it), and nothing from before the Host had the feature: say so rather than "you did not listen" when the answer is empty.

```text
audio find [QUERY] [--session SESSION] [--limit N] [--json]
audio history [TITLE] [--artifact ID] [--day DATE|today|yesterday] [--since TIME] [--until TIME] [--limit N] [--json]
audio play-artifact ID [--position SEC] [--chapter N] [--speed X] [--background]
audio pause
audio resume
audio stop
audio seek 90
audio seek --delta -15
audio chapter 2
audio chapter --next
audio chapter --prev
audio status
```

`pod-app ui --device ID --json` shows the last reported `audio_playback` object, including state and any reported artifact ID, title, position, duration, speed and chapter index. For a fresh client result run `pod-app audio status --device ID --wait-ms 5000 --json`.

Updated iOS and Desktop clients open the full-screen player by default. Use `--background` only when the user asks to keep playback docked or in the background and the device schema supports `open_player`. Older clients receive no new parameter by default.

**Play an audiobook chapter.** Run each step in sequence. Select the matching ID, chapter index and exact phone ID from the results.

```sh
pod-app audio find "Set Your Voice Free" --json
pod-app devices --json
pod-app call status --device "$PHONE" --wait-ms 5000 --json
```

If a call is active, end it for the handoff and continue only after an applied receipt.

```sh
pod-app call end --device "$PHONE" --wait-ms 5000 --json |
  jq -e '.commands[0].status == "applied"'
```

Once clear, play and verify the receipt. If either command stays pending, check history before retrying. If playback is preparing, check `audio status` silently until it reports playing or failed.

```sh
pod-app audio play-artifact "$ID" --chapter "$N" --device "$PHONE" --wait-ms 5000 --json |
  jq -e '.commands[0].status == "applied"'
```

“Stop the podcast and call my agent.”

```sh
pod-app audio stop --device "$PHONE" --wait-ms 5000 --json |
  jq -e '.commands[0].status == "applied"' &&
  pod-app call start "$SESSION" --device "$PHONE" --wait-ms 5000
```

## Contract 274 examples

Replace IDs, routes and values with those supported by the selected app.

```sh
pod-app get appearance.theme --device ID
pod-app set voice.hands_free true --device ID
pod-app patch '{"appearance":{"reduce_motion":true},"voice":{"speed":1.25}}' --device ID
pod-app theme list
pod-app theme get --device ID
pod-app theme set cobalt-pool --device ID
pod-app host list --device ID
pod-app host add https://studio.example --name Studio --pairing-code "$CODE" --device ID
pod-app host switch HOST_ID --device ID
pod-app host edit HOST_ID --name Studio --url https://studio.example --device ID
pod-app host remove HOST_ID --device ID
pod-app menubar get --device ID
pod-app menubar set chats,updates,oracle,settings --pinned-dashboards fleet --device ID
pod-app menubar add meetings --index 2 --device ID
pod-app menubar remove meetings --device ID
pod-app menubar reorder settings,chats,updates,oracle --device ID
pod-app menubar pin-dashboard fleet --device ID
pod-app menubar unpin-dashboard fleet --device ID
pod-app nav settings/appearance --device ID
pod-app chat open neon-fixer --host-id HOST_ID --device ID
pod-app audio mute --device ID
pod-app audio unmute --device ID
pod-app audio speed 1.25 --device ID
pod-app oracle start --fresh --contact CONTACT --device ID
pod-app oracle stop --device ID
pod-app do call.start --params '{"session":"neon-fixer"}' --device ID --wait-ms 5000
pod-app do call.end --device ID
pod-app do sheet.dismiss --device ID
```

On Desktop and iOS builds with textured glass, `pod-app theme set` also accepts
`tidal-reed`, `honey-veil`, `iris-cut`, `jade-reed`, `rose-veil` and `polar-cut`.
Builds with the grained paper theme accept `dune-grain`.
iOS follows the system appearance. Desktop uses the base ID for dark and adds
`-light` for light. Use the device ID and check the command receipt and
`pod-app theme get --device ID`. The Host's `theme list` is a static list and
can omit presets supported by the app. Theme selection is per device.

`set` parses JSON or a plain string. Quote a JSON string such as `'"true"'` to preserve text. Host add also accepts `--token` instead of a pairing code and activates unless given `--no-activate`. Keep credentials out of chat and history. Host switch and remove also accept `--name`.

## Reversible workflows

```sh
pod-app snapshot --device ID
pod-app preset save focus '{"settings":{"voice":{"muted":true}},"route":"chats"}'
pod-app preset list
pod-app preset apply focus --device ID --wait-ms 5000
pod-app rollback --device ID --wait-ms 5000
pod-app preset delete focus
```

Saving without JSON captures one device's current settings. A preset can include `route` and `host_id` and applies in one `preset.apply` command. Each snapshot replaces the device's previous settings backup. Rollback sends those settings back to the app. It does not undo Host membership or navigation.

### Desktop uploads

On Desktop builds advertising `uploads.open` and a Host with `uploads_library`
(contract 281), use `pod-app do uploads.open --device ID` or `open.uploads`.
The directory searches and filters files on the primary Host. Open downloads
a private copy. Send to Agent attaches the existing file to the selected
same-Host chat without sending the draft. Use `uploads.refresh` to reload.
With the directory open, `uploads.delete` with `{"id":"UPLOAD_ID"}` shows a
confirmation on the file row. A command receipt alone does not confirm deletion.

### Desktop organizations

On Desktop builds advertising `org.switch`, device state lists the member's
organizations under `organizations`: `org_id`, `origin`, `name`, `role`,
`active`, `signed_in` and `unseen` (rooms and artifacts there with something
new). While the Organization page is open, `organization_page` has its `tab`,
the open `artifact` with its `revision`, and the `status` or `error` it shows.

- Show another one: `pod-app do org.switch --params '{"org_id":"ID"}' --device ID`.
  Add `"origin"` from the state when two organizations have the same ID.
- Start joining: `pod-app do org.join --params '{"link":"INVITATION"}' --device ID`
  opens the form with the invitation filled in. It does not join. The user reads
  where it leads and presses the button. Never repeat an invitation in chat.
- Share a document: run `pod-app nav organization --device ID`, then `org.switch`
  to the organization, then `org.share_artifact` with `org_id`, `title` and
  `content`. Optional: `summary`, `content_type` (default `text/markdown`) and
  `scope` (`org` by default, `private` or `group:SLUG`). It is refused when that
  organization is not on screen. Read `organization_page` for the outcome.

Sharing publishes to other people. Do it when the user asked for that document to
go to that organization and audience.
