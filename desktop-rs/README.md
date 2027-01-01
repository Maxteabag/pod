# Pod desktop (Rust, Slint)

See [Desktop theme engine](docs/theme-engine.md) for the compiled catalog, Studio, component contract and visual verification.

The native Pod desktop client: a Rust app with a Slint UI, no Qt.

| Crate | What it is |
|---|---|
| `core` | protocol types, reducers, conversation sync, settings, launch options |
| `net` | HTTP/SSE client for the Host and keyring credentials |
| `engine` | UI-neutral app state and commands on top of `core`/`net` |
| `calls` | sound and pictures of calls with teammates: what the app asks for, the process that carries them, a stand-in for tests |
| `slint-app` | the window (`clarp-slint`): Slint views over `engine` plus the desktop platform (audio, tray, MPRIS, notifications) |

## Settings

Every preference (typography, layout, colours per reading theme,
behaviour) is one entry in `core/src/prefs.rs`: a short name, its key in the
settings file, a label, a one-line description, aliases, a section, a kind
and a default. Ctrl+K (`+`/`-` step the selected one), the Settings view
(Left/Right or `-`/`+` step, Enter edits, Backspace resets, Shift+Backspace
resets the section), export/import and the settings
file's JSON schema and reference are all made from that list, so a new
setting is added there once; `core/tests/prefs.rs` refuses one without a
description or two aliases. The window reloads the settings file
(`~/.config/MaxTeaBag/ClarpSlint/settings.json`) when it changes and reports
invalid values instead of applying them. `slint-app/src/look.rs` applies the
values; `--check customize` exercises them.

Chat zoom (`chatzoom`, 60–250% in 10% steps, kept in the settings file) draws
the chats' text, code, cards and spacing larger or smaller apart from the
window: Ctrl+= (or Ctrl++), Ctrl+- and Ctrl+0, or Ctrl+wheel over a chat; the
rows are measured again and the reader keeps their place. The whole window's
scale (the chats with it) is Ctrl+Alt+PageUp / Ctrl+Alt+PageDown / Ctrl+Alt+0.

Slint's rich text has no line height: "Paragraph spacing" (alias line
spacing) sets the space between a message's paragraphs, lists, code and
headings, while lines inside one paragraph keep the font's own spacing.
"Text weight" reaches interface text without a weight of its own; message
text keeps the face's regular weight.

## Reading mode

Press **Ctrl+Shift+F11** (**Cmd+Shift+F11** on macOS), or run **Reading mode**
from the command palette, to fill the window with the active transcript.
Use the same shortcut or **Esc** to restore the layout. If Find or a dialog
is open, Esc closes it first. **Ctrl+F** still opens Find while reading.
The shortcut can be changed in
Settings under Keyboard shortcuts. Zen applies to the current window and
keeps the selected layout and appearance preferences.

## Conversation view

On a Host with the `chat_view` feature (contract 145, issue 702) a chat is
drawn in Conversation or Session view, as in the iOS app
(`clarp_core::chat_view`, `engine/src/chat_view.rs`). Conversation keeps the
user's messages, the agent's posts, each turn's final reply and cards; the
rows the Host tags `session` (commentary, tools, turns between agents) leave.
A working agent is one Running box (the live step and its clock; opened, its
steps), with the agent's own turn as a quiet second line while a conversation
fork answers (`main_turn`, contract 153). A turn another agent started reads
"Working with <Name>" with only the kind of step under it, and does not open. A
stalled turn (#249) reads "Seems stuck · no progress for N min" in the box,
with Stop inside it, in place of the pane's own stalled line. A finished turn's
reply offers Show work (its hover button, a right-click, W for the message the
keyboard is on or the latest turn), which opens the
turn's left-out rows in place; W on the Running box opens its steps. The chat's
⋯ menu and its profile pick its view (kept on this device and written to the
Host's agent setting; C in the chat shows the other one); Settings › Clean chat
puts every chat without its own choice in Conversation. `--check
conversation-view` exercises it.

## Native artifacts and dashboards

Open a `native_ui` chat card or select it in Artifacts to see the full
canvas. The Host binds the `pod_ui_v1` layout. Desktop prefers
`desktop_layout`, falls back to `spec`, and uses the same Slint controls
for native dashboards. Narrow panes stack columns. The chat preview is
read-only.

With the canvas focused, F5 refreshes it. Alt+1 through Alt+9 switch
the first visible tab group. Type in a table filter and press Enter to select its first matching row.
Use Up, Down, Home, End and Page Up or Page Down to navigate. Left and
Right select a column. Enter or Space sorts that column and a second
press reverses it. Clicking a sortable heading does the same thing.
A `filter_bar` applies to subsequent lists and tables in its group.
Give interactive blocks and tabs stable IDs so updates can preserve their
state when blocks move.

**Save as Type** saves the displayed revision under a name suggested by the
title. **Name…** lets you set the ID and name first. **Share with Org**
appears for a local type when the publishing Host has Org publishing
access. Sharing checks the digest of the exact template that was displayed.
An Org template can never select a same-named private template for sharing.
Only an explicit interaction dispatches an action. Stream events reload the
current bound artifact with a GET. A refresh interval uses POST to run a
local generator when present. Other refreshes read the current snapshot.

The `native-ui` headless check uses the fake Host, drives the Slint
controls, inspects outgoing requests and captures the chat, canvas, table,
saved type and dashboard.

## Organizations

The Organization page holds every organization the member joined on this
computer, one of them on screen. The settings file lists them under
`org/connections`, one entry for each organization ID and server address; the
single connection an earlier version kept becomes the first entry
(`clarp_core::org_client::connections`). Tokens are never in that file. The
credential store has one entry for each, named
`org.<org_id>.accessToken@<origin>` and likewise `refreshToken` and
`scimToken`.

The name in the page's header opens the list of organizations. Each has its own
letters and colour, there and beside every room, shared artifact and approval.
As long as it runs, the app listens to the `GET /v1/events` stream of every
organization it is signed in to, one stream for each. A changed artifact is
drawn again in place, on the page and in the side panel; what happens in another
organization is counted in the list until the member goes there. Access that a
server refuses is renewed once with the refresh token, and the request is sent
again.

An artifact's file comes from `/v1/media/{id}`. So do the pictures its Markdown
names, as `![Plan](/v1/media/{id})`: they are drawn where they stand in the text.
A picture at any other address stays text, because asking for it would tell its
server who reads the artifact.

## Teammates

A chat with a teammate is an ordinary pane. What belongs to a chat is kept under
a `ChatKey` (`core/src/chat_key.rs`): an agent's `Session`, or a teammate of one
organization. Whatever talks to a Host takes a `Session`, so the compiler keeps
a teammate's ID and words away from it. `engine/src/people` stands beside the
engine and knows the chats, what waits to be sent and the calls;
`slint-app/src/people_view` draws them.

Each organization has a folder of its own for them (`core/src/people/store.rs`).
It is deleted when the member signs out or leaves, and what the server no longer
lets them read is deleted at once.

What an agent may do for the member here is the member's to say, on the Account
page, and at first it is nothing. `slint-app/src/control/mod.rs` asks before a
command goes through; [the commands](docs/desktop-commands.md) say which ones
need it.

## Shared artifacts

One's own artifact is shared through the Host that keeps it, and what only an
organization has directly. `HistorySource` (`net/src/history.rs`) hides the
difference from the version history. A page that somebody else wrote runs in a
sandbox without any network (`slint-app/src/form_server/sealed.rs`).

## Calls with teammates

An app that is to carry calls is built with the feature `calls`. Without it, it
says that calls are not available in this app.

```sh
cargo build --release -p clarp-slint --features calls
```

On Linux that takes clang 21 or newer and the library's own archive, unpacked
where `LK_CUSTOM_WEBRTC` says. The library runs in a process of its own: the app
starts itself once more with `--call-media`. The organization's server decides
who is called, whether a call is over and whether it is transcribed.

## Build and run

```sh
cargo build --release -p clarp-slint
./target/release/clarp-slint            # connects to the Host in your settings
./target/release/clarp-slint --help
```

## Check

Never point checks at the real Host: they connect, select and send. The
checks below run against `tests/fake_host.py` (fixtures in `tests/fixtures/`)
with no display, a private bus (`tests/private-bus.conf`) and scratch config.

```sh
cargo build --workspace && cargo test --workspace
slint-app/tests/check.sh NAME [OUT]      # e.g. startup, artifacts, scroll, transcript, composer,
                                         # panes, sidebar, updates, launch, profile, extras, voice
slint-app/tests/shot.sh OUT.png SESSION  # one screenshot
slint-app/tests/perf.sh [RUNS]           # launch-to-first-chat time and memory (release build)
net/tests/run-keyring-tests.sh           # keyring against a throwaway gnome-keyring
python3 slint-app/tests/org_multi.py OUT # two made-up organizations at once (needs `--features clarp-slint/e2e`)
python3 slint-app/tests/people.py OUT    # teammates, sharing and calls, beside agents (the same feature)
cargo test -p clarp-calls --features fake # the process that carries a call, with a stand-in for the library
```

`people.py` takes several minutes. `PEOPLE_ONLY=sharing,calls` plays some of its
scenes; `shared_drawn` needs `xvfb-run`, `xdotool` and a web view.
`slint-app/tests/real_calls.py` calls over the real servers of
`org-rs/scribe/sim`; its first lines say what it needs.

`check.sh` prints `ok`/`FAIL` lines; read those, not the exit code alone.
Screenshots land in `slint-app/docs/checks/` by default.

## Windows (x86_64-pc-windows-msvc)

Dispatch **Desktop build** on the branch with **windows_only** selected.
The Windows job runs workspace Clippy and tests, checks the configuration
without WebView2 and builds the release with embedded previews enabled.
It installs the extracted package twice and exercises a second launch.
Download the `pod-desktop-x86_64-windows` artifact and extract its inner ZIP.
[Windows installation and sign-in](windows/README.txt) covers portable
use, Start menu installation and the per-user protocol handler.

Windows uses DPAPI for the default credential backend and a local named
pipe to pass launches to the running app. The window controls replace the
Linux tray. The audio journal uses a file lock. Windows toasts support
replacement and dismissal by chat. MPRIS, D-Bus notification buttons and
Unix signal stack traces are unavailable on Windows.

## macOS (Apple Silicon)

`desktop.yml` publishes `Clarp.app`, ad-hoc signed and zipped, to the
[`desktop-builds`](https://github.com/Maxteabag/pod/releases/tag/desktop-builds)
release as `clarp-slint-<sha>-aarch64-macos.zip` (with a `.sha256`) for every
desktop change on `main`. Install it, then pair it with a Host over SSH, no
screen needed (`--pair` exchanges the Host's one-time code and exits):

```sh
ditto -x -k clarp-slint-<sha>-aarch64-macos.zip /Applications
xattr -dr com.apple.quarantine /Applications/Clarp.app
/Applications/Clarp.app/Contents/MacOS/clarp-slint --pair https://host.tailnet.ts.net CODE
open /Applications/Clarp.app
```

The device token goes to the login Keychain (service `com.maxteabag.Clarp`,
account the Host URL), stored through `/usr/bin/security` so an updated app
reads it without a prompt. Over SSH the login Keychain is usually locked to
that session: `--pair` checks it can write there before it spends the code,
and if not it fails saying the code was not used. Then either run
`security unlock-keychain ~/Library/Keychains/login.keychain-db` in the SSH
session (it asks for the Mac's login password) and pair again, or run the
pairing in the Mac's own login session: write the command to a `.command`
file and `open` it, which runs it in Terminal there.

Settings and pane layouts live in
`~/Library/Application Support/com.maxteabag.Clarp.desktop/`, caches in
`~/Library/Caches/com.maxteabag.Clarp.desktop/`. Not `Application
Support/Clarp`: that is the Clarp server's install, and macOS paths ignore
case. Early builds wrote `settings.json` there; the app moves it out on
start. The XDG variables still win when set.

What differs from Linux: no tray (the Dock shows and quits the app), no
MPRIS media keys, notifications through Notification Center (via
`osascript`), presence from the window's focus and input alone (no logind),
the font picker lists the system's font folders instead of asking
`fc-list`, and one voice player per Host by a
file lock instead of the session bus. `--pair` works the same on Linux,
against the Secret Service. The macOS CI job runs the unit tests and
`check.sh pair`; the window checks run on Linux only (on a macOS runner
`send` and `composer` time out opening a chat, not yet looked into).
