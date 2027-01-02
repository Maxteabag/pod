---
name: pod-server-admin
description: Diagnose, update, roll back, and repair a Pod installation. Use for server health, installation, upgrade, or managed-skill problems.
---

# Pod Server Administration

The Host is the Rust one: one `clarp-host` binary run as the `clarp-host.service`
systemd user unit on Linux or the com.maxteabag.clarp-host launchd job on macOS, installed by `server-rs/tools/install-host`. Everything it
keeps is under `~/.local/share/clarp-host` and `~/.config/clarp-host`.

Where an install of issue 935 or later runs it, `clarp-host.socket` holds the
Host's port and hands it to the service: while the Host restarts, a request waits
in the socket's queue for the next Host instead of being refused. The socket also
starts the service when a request comes and the Host is not running, so a Host
stopped by hand stays stopped only with its socket stopped too
(`systemctl --user stop clarp-host.socket clarp-host.service`). A rollback to a
release from before the socket takes the socket away.

When the owner requests or authorizes an update on their Host, use its verified
in-app update through `POST /server-update` or `pod-admin update`. Leave managed
deployments and machines belonging to someone else to their operators. Keep
the files under `~/.local/share/clarp-host/releases` under the installer's control.

Start with these; they only read:

```bash
pod-admin paths                                     # where this installation keeps what
cat ~/.local/share/clarp-host/data/DEPLOYED_VERSION   # the release installed now
systemctl --user status clarp-host.service            # running, since when, restarts
journalctl --user -u clarp-host.service --since -1h   # what it said
pod-admin experience --open                         # what users are running into
```

`pod-admin doctor` (`--json` for the same as JSON) checks the Host and whether
agents can work on it. It lists each agent CLI (Claude Code, Codex, OpenCode,
Antigravity, Grok) as ready, not installed, not signed in, or a version Pod
cannot run (OpenCode 2.x), each with the exact install or sign-in command. It
names agents whose CLI is not ready. On a Linux systemd Host it also checks
whether the Host keeps running after its user logs out (fix:
`loginctl enable-linger "$USER"`, or `pod-admin doctor --fix`, which turns it on
where the system lets the user; otherwise an administrator has to). Linger off is
a warning. It exits 1 and ends with "Not ready" while anything marked FAIL needs
fixing; it is not OK while no CLI can work. Its `Next:` line is the one command to
run next. `pod-admin status` is the same command, `pod-admin version` prints the
build, and `pod-admin agent list` is `pod-admin sessions`. Never hand-edit a
release under `~/.local/share/clarp-host/releases`.

When contact pictures are enabled, `pod-admin doctor` warns if the OpenAI key
is missing. Contract 376 includes `contact_pictures` in the JSON report.
The check does not generate an image or spend credits.

## Agent CLIs: found live, missing ones said at once (Rust Host contract 303)

On a Host with feature `tool_missing`, the Host looks for an agent's CLI just
before every turn. It looks on its own `PATH` and in the folders the official
installers use (`~/.local/bin`, `~/.opencode/bin`, `~/.bun/bin`,
`~/.npm-global/bin`, every nvm/fnm Node, `/usr/local/bin`, Homebrew). A CLI
installed after the Host started therefore works at the next message, with no
reinstall or restart. A turn whose CLI is missing, or is OpenCode 2.x (Pod runs
OpenCode 1.x, pinned at 1.18.33), fails at once with the turn error code
`tool_missing`. Its sentence names the install and sign-in commands
(`clarp_kernel::tool_setup`). It is never retried, so install the CLI and send
the message again. A tool that was never signed in fails as `auth` with the key
`error.auth_not_signed_in` ("not signed in yet"), not "expired".

A single-user Host (installed with no `--accounts` mode, the default) signs its
tools in from the apps. `/backend-auth` rows say `can_login: true` for Claude,
Codex and Grok, and the error card's Sign in button runs `claude auth login`,
`codex login --device-auth` or `grok login --device-auth` on the Host. Only a
Host installed with `--accounts follow`, beside another Host that keeps the
machine's tools, refuses.

Use `pod-admin actions` (contract 387) to see the last 200 personal agent
actions, newest first, with the executing session and time. The history
omits message bodies, arguments and entries for inaccessible agents.

## Accounts from the CLI

With `personal_agent_commands` (contract 387) use `pod-admin accounts status`
for sign-ins, `accounts usage` for limits and reset times, and `accounts desk`
for saved account availability. `pod-admin accounts summary` reads sign-ins and
usage together. `pod-admin accounts disable-switching` turns switching off without
removing saved profiles. Use the user's choice of service and alias
for `pod-admin accounts switch PROVIDER ALIAS`. To turn on automatic switching
when the user asks, run `pod-admin accounts enable-switching` then inspect
the desk again. A read-only Host cannot move a seat. Never print credentials.

## Where the installation lives

- `~/.local/share/clarp-host/bin`: `clarp-host` and `clarp-shim` of the release
  installed now.
- `~/.local/share/clarp-host/data`: the state. `fleet.db` and the other
  databases beside it, each agent's own log under `agents/`, the apps' client
  log, `crashes/`, and `DEPLOYED_VERSION`.
- `~/.local/share/clarp-host/releases/<version>`: each kept release's binaries,
  unit and skills, with `current` and `steady` beside them (see the rollback
  below).
- `~/.local/share/clarp-host/toolchains` and `environments`: the agents'
  Claude Code and Codex, and the Python that runs the Host's own speech engine,
  as this Host copied them for itself.
- `~/.local/share/clarp-host/tools`: the agents' Pod tools (`pod-admin`,
  `pod-goal`, ...). Each is a pipe to this Host, which answers the tools it
  has and says of the others that it does not have them yet.
- `~/.local/share/clarp-host/libexec/install-host`: a copy of the installer,
  for a machine with no checkout at hand.
- `~/.config/clarp-host`: `config.toml`, `env` (the owner's token, mode 0600),
  `tools.toml` (the agents' tools' token), `install.conf` (what the
  installation was told, so an update needs no options again), `relay.json`
  and `peers.json`.

`GET /server-info` says the release (`version`), the contract and the
features; `GET /host/start`, with the owner's token only, says how many agents
the Host has, how many are still opening and how many could not be opened, and
which run of the Host answers (`instance`) and how far its start has come
(`stage`: `starting`, `agents`, `started`; contract 210, feature
`host_start_readiness`). A Host answers `/server-info` and `/host/start` from the
first moment of its start, and `/events` too (a call's ring on it once the calls
are recovered).
Each agent is read from what its log committed before it is opened: its `/log`,
`/live` and row are answered from that reading until it is open, the roster
(`/agents/snapshot`) once every row is read or open, its queue (`/turn-queue`)
from that reading too, an owner's plain `/send` as soon as it is checked and kept
on disk (its agent takes it once open), any other send once its
agent is open (a send in a call once `started`), and everything else once
`started`: a
request is held, never refused. An install counts only once the run that
answered says `started`.

## OpenCode usage in Accounts

A Rust Host with feature `opencode_provider_usage` (contract 215) includes
recorded OpenCode and DeepSeek costs and tokens by provider in the administrator
or full device's `GET /backend-usage`. Use the local label for these amounts.
Unattributed older records have their own totals. On a Host configured with
`--ask-usage`, the remote OpenRouter row reports the saved inference key's
monthly spend and remaining key cap if present. This is the key's allowance.
If the remote result is unavailable, unsupported or disabled, show that status.

## Host health metrics

When the Host advertises `host_health_metrics`, authenticated `GET /diagnostics/health`
includes `host_health`. Its `instance_id` identifies this startup and `observed_at_ms`
is Unix epoch milliseconds. Optional `data_filesystem` gives `available_bytes` and
`total_bytes` for Host data. Optional `io_pressure` gives Linux system I/O PSI
`some_avg10_pct` and `full_avg10_pct` independently, on a 0–100 scale.
On SQLite, `slow_sqlite_commits` counts successful agent-log commits lasting at
least `threshold_ms` over the last complete monotonic seconds. Compare `covered_ms`
to `window_ms` for partial coverage. `max_ms` is null for an empty window.
Show unavailable fields as unknown.

## Install a Host on a new machine

On Linux with systemd and glibc 2.34+ or macOS with launchd (x86_64 or aarch64), as the user the Host is to run as,
in that user's login session:

```bash
curl -fsSL https://raw.githubusercontent.com/Maxteabag/pod/main/server-rs/tools/install-from-release | bash
```

It installs the newest `host-builds` pre-release (built from main), checks its
`SHA256SUMS`, and starts the Host as a user service on
`127.0.0.1:7690`. Options after `bash -s --` go to `server-rs/tools/install-host`;
running it again updates in place. It needs `curl`, `python3` and a login
session, never uses sudo, and refuses root. Never run it on a
machine whose Host someone else owns or deploys.

On macOS the published `clarp-host` and `clarp-shim` carry Pod's Developer ID
signature (team `2M8US99596`, identifiers `com.maxteabag.clarp-host` and
`com.maxteabag.clarp-shim`), so folder approvals last through updates.
The first update from an unsigned Host (before January 2027), a rollback to one, or a
Host built from source makes macOS ask again. To see which one is installed:
`codesign -d -r- ~/.local/share/clarp-host/bin/clarp-host`; a requirement that is only
a `cdhash` is an unsigned build.

## Update a Host

On native release installs, an owner on iOS can open Settings → Software Update.
Desktop owners can open Settings → Connected Host → Software Update, or search
Settings for “software update”. The Settings rail button and Connected Host tab
show a badge when the Host reports an available release. The card can refresh
the check, start **Update Pod Host** when the Host supports it, or copy the
installer command for the owner to run on the Host. The card requires a Host
that serves `GET /server-update`.
`GET /server-update` checks the published release for five minutes at a time.
`?force=1` checks again. From contract 298 (`server_release_date`) the answer also
has `latest_released_at_ms`, when that release was published, or `null`; name the
update to the user by that date, not by its commit. Read `checked` and `can_update_in_app` before suggesting
Update Pod. Older Hosts need one installer update first. Managed Hosts and Hosts
with `CLARP_DISABLE_IN_APP_UPDATE=1` keep their existing deployment process.

An administrator, full paired device, or authorized agent with a Host bearer
token can start `POST /server-update`. Limited-scope devices are refused.
`pod-admin update` uses the same verified updater. Acceptance means the update
has started. Check `/server-info` after reconnecting to confirm the new version.

On Hosts advertising `host_auto_update` (contract 259), Desktop's Software
Update card has an **Auto-update Host** toggle when `can_update_in_app` is true.
`GET /server-update` reports the persistent `auto_update` preference (off by
default) and whether an update is `updating`. The same bearers as for POST may
send `PATCH /server-update` with `{"auto_update": true}` or
`{"auto_update": false}`; the response echoes the saved value. Native Hosts
check two minutes after startup and every fifteen minutes when enabled, using
the same verified update path. iOS can use this API; the toggle is in Desktop.

The installation records the attempt in `run/self-update.json` and writes
`logs/self-update.log` under the Host share directory.

The release owner can also run `install-from-release` again or, from a checkout
whose binaries were built by `server-rs/tools/build release`,
`server-rs/tools/install-host --start`. What the installation was told before
is kept in `install.conf`, so no option needs repeating; what is named now
replaces it, and `default` forgets it (`--push-relay default`).
`install-host --files-only` writes the files and asks systemd nothing, to look
at what would be installed. The full list of options is in the comment at the
top of `server-rs/tools/install-host`.

`--start` restarts a running Host. Turns that are running go on, each in a
systemd scope of its own. An update keeps the agents' Claude Code and Codex versions; to move
them to another version, name it (`--claude PATH`, `--codex PATH`).

## A Rust Host that crash-loops right after an install: roll back

When `clarp-host.service` keeps restarting right after an install (the restart count
in `systemctl --user show clarp-host.service -p NRestarts` climbs, or `coredumpctl
list` shows new core dumps of `clarp-host`), put back the last release that ran
steady instead of waiting for a fixed build:

```bash
server-rs/tools/install-host --rollback                 # from a checkout that has it
~/.local/share/clarp-host/libexec/install-host --rollback   # or the copy every install leaves
```

It says which release it left and which it started, and refuses, changing nothing,
when no release is known to have run steady or that release is the one installed.
"Steady" means current for at least 30 minutes, with the unit's restart count
unchanged and no core dump of the unit's in all the time it was current. It is
judged when the next install replaces a release, or on demand with `install-host --judge`.
`~/.local/share/clarp-host/releases/steady` names that release and how it was judged,
and pruning never removes it. A Host installed before this existed gets its first
steady release one install after the first install that keeps binaries.

A rollback puts back that release's binaries and its unit as they were installed.
The config, the data and the agents' tools stay as they are. If the release left
raised a store's schema, the older Host refuses that store ("has schema N, this
build reads schema M") and does not answer. A rollback cannot help then: fix
forward. A crash loop that has nothing to do with an install is not a reason to
roll back. Read its journal and core dumps first.

## What the user is experiencing

On a Rust Host, `pod-admin experience --open` lists outstanding findings.
Use `--since 1h` to limit the time window and `--json` for stored rows. The
watcher reads late sends, stuck or paused queues, app crash reports and
crash events, failed sends, skill links, old decision cards, release-blocking
jobs, and backends whose turns go wrong (`backend_failures`, one per backend:
two or more turns of the last hour that failed, ended done with no reply or
note recorded in any audience (a hidden coordination reply counts as a reply),
or failed on sign-in, or every turn of the hour; usage limits, Stops and turns
ended from outside the Host do not count). Relaunch counts provide context for a
crash finding. A turn that failed with the kind `ended_from_outside` (Rust Host
contract 190, "The turn's process was ended from outside (SIGTERM)") was not the
tool's failure: another process sent its shim a signal, as a manual `kill` or a
service manager does. Look for who sent it; the Host never stops a turn by a
signal.

The watcher is off unless `[experience_watch] enabled = true` is set in
the Host configuration. Each finding's owner and the configured front
desk hear once on open and once on clear, from `experience-watch`. An owner
may be a list, and a recipient may be `session@host` for an agent of a paired
Host (delivered as `pod-admin prompt --server host` does). The
front desk also gets one daily summary. Findings are stored even without
a configured recipient. See [the watcher configuration](https://github.com/Maxteabag/pod/blob/main/server-rs/docs/experience-watch.md).

## Why a turn failed, as the user sees it (Rust Host contract 220)

A Rust Host with feature `turn_error_explained` explains every failed turn the
same way to every app: the `/log` row that tells it, the live turn's
`turn.error` and `agent-activity` carry `error` with a stable `code`
(`usage_limit`, `billing`, `auth`, `invalid_request`, `prompt_too_long`,
`connection`, `provider_busy`, `session_locked`, `refused`, ...), one sentence
in `text.en` and `text.nb`, the `actions` that fit and the tool's raw `detail`.
Read `code` and `detail`, never the sentence, when you diagnose; the full list
is in [turn errors](https://github.com/Maxteabag/pod/blob/main/docs/turn-errors.md). The iOS, Android and Rust
desktop apps draw it as one card with buttons once their builds that read it
are installed; older apps show the old text.

With feature `turn_retry`, `POST /turn-retry {"session","message_id"}` sends a
failed message of the user's again as a new message (`"at_ms"` for a time,
`"compact": true` to compact a Claude conversation first). An agent uses it
only when the user asked for the message to go again. After `invalid_request`
(the provider rejected the session's history) the agent's next turn opens a
fresh session with the Host's record of the conversation by itself, and a
`session_locked` turn is tried twice more within 15 seconds before it fails.

## Read why an app crashed

The Host keeps the apps' client log and crash reports whatever the diagnostics
setting says: errors, crashes, hangs and MetricKit reports for 7 days with the
30 minutes before them, everything else for 30 minutes (bounded, secrets cut).
Read it as JSON lines, oldest first:

```bash
pod-admin client-log --since 2h --level error
pod-admin client-log --device device_<id> --since 30m     # one phone, with context
pod-admin client-log --event metrickit_report --since 7d  # crash reports (file names under crashes/)
```

Chat-view scroll flashes (the apps' scroll dashcam, Rust Host from main
after e98202b6): the apps send `scroll_flash` (level `warning` or `fault`; kept by its name
whatever the level) when a chat
jumps and comes back without a gesture. Its detail names the chat, the pane,
the viewport height, the rule (`jump_back` or `top_flip`), up to 60 changed
frames (`t`, `y`, `h`, `top`, `g`, and `d`, the frame's duration in ms; iOS names
the pane `uikit` or `swiftui`) and up to 30 nearby events (`reload`,
`insert`, `remove`, `height`, `live`). The Host keeps it 7 days like an error,
with up to 16 KB of detail. The experience watcher opens one finding per device
(`scroll_flash_<platform>`) on its first flash and tells the app's owner and the
front desk, again at most hourly while new flashes come, and clears it after 24
hours without one (see the watcher configuration). An iOS or Android device's
flashes count only from a released build number (four digits or more): an iOS
debug or simulator build (`1`) or a test build opens nothing. From Android build
1154 (app commit 7d90af77) on, the Android app marks a build that is not a release
(`<code>-debug`, `<code>-emulator`), so only its release builds count; an older
Android build's debug and emulator builds still count. The log below still lists
every flash:

```bash
pod-admin client-log --event scroll_flash --since 1d
```

Hosts with `oauth_connectors` (contract 248) keep the issuer of a new
device pairing. A pairing made with an agent token, including a full pairing
or a subsequent pairing through that device, carries no connector authority.
For connector access use a device paired by the owner, or one that they said is theirs (below).

The owner's `pod-admin pair list` also works on the Rust Host. Use
`--all` to include revoked devices. The full MetricKit payloads are the files
the `metrickit_report` events name, beside the state database in `crashes/`.

When the user asks you to pair or remove a device, do it from your own turn (Host contract 319,
`agent_expanded_capabilities`; not on a Host an organization manages):

```bash
pod-admin pair create --name NAME --scope full   # prints the clarp:// link once
pod-admin pair list [--all]                      # `issued_by` names the agent whose code paired it
pod-admin pair confirm DEVICE_ID                 # has the user asked whether it is theirs
pod-admin pair revoke DEVICE_ID
```

A device paired with a full code has the user's own say on the Host, so pair only the device the user
named. The link is single-use and carries the code: hand it only to that device, and revoke a test
pairing afterwards. Your session is kept on the code and the device. On an older Host these commands
answer "owner token required" to an agent.

From Host contract 395 (feature `paired_device_confirm`) the user says once that a device you paired is
theirs. It works right away for chats, for files sent with a message and for your questions. Until their yes it
makes no links, changes nothing about what others read at an organization, what they decided for one or whom an
agent works for, changes no connectors, says yes to no card of the Host's own and does not list the files that
were sent (`device_unconfirmed`), and what they write there is not their word for any of that. When you have paired
their new phone, run `pod-admin pair confirm DEVICE_ID` and tell them that the question waits on a phone or
computer they use already. Where the new phone is their only device, they run `pod-admin pair confirm` in a
terminal on the computer that runs Pod, or answer in Desktop there. You cannot answer it for them. Do not ask
about a device of your own: nobody needs to say anything about that one, and a no disconnects it.

Setting `CLARP_HOST_TOKEN` by hand is the owner's mode: on a Rust Host with
`tools_owner_free` (contract 193) the tool says so (`X-Pod-Owner-Mode`) and the Host
writes a log line for each such caller (tool, verb, parent process, directory), at most
one every five minutes with a count of the calls since. Use it
only for what the owner asked. Everything else an agent's tools do presents the token of
the agents' tools: a turn's `CLARP_TOOL_TOKEN`, or outside a turn
`~/.config/clarp-host/tools.toml` (`[server] kind, bind_addr, port, tool_token`, mode
0600, written by install-host, never holding the owner's token). A script that reads
`auth_token` from `config.toml` and calls the Host from no app and no turn is named in the
Host's log (`clarp-host: admin token without a turn:`), so it can be moved to that file.

## The Host's databases and backups

The stores are SQLite in WAL mode. An agent's log and the key-value stores
carry their schema in `PRAGMA user_version`: a Host creates such a store it
does not find and refuses one whose
schema is newer than it reads, naming both ("has schema N, this build reads
schema M"). There is no downgrade: a rollback past a schema change is a fix
forward.

Only the installed Host opens its live stores. A turn's environment carries no
database path of the Host's, and the retired Python Host's variables
(`CLAUDE_PWA_DB` and its kin) are cleared from it. To try Host code from a
checkout, give it a scratch `--data` directory, never
`~/.local/share/clarp-host/data`.

Make a backup when the user asks for one (Host contract 319 for an agent's own turn; before, only with
the owner's token). Never copy a live store with `cp`: the file and its `-wal` move apart while the
Host writes.

```bash
pod-admin backup create [--db-only] [PATH]
pod-admin backup verify PATH
pod-admin backup restore --data DIR PATH      # offline only
```

A pre-upgrade backup that shares disk blocks keeps the old blocks as live files change, so later
writes can fill a nearly full drive.

A restore is refused for the data directory of a running Host, so from your turn it fills another `--data`
directory. It moves the stores it finds there into `pre-restore-<ms>` beside it.

A backup holds every agent's words: you cannot make one while a private agent exists that you may not
read. For a copy of a single store use SQLite's online backup into a private directory of your own:

```bash
sqlite3 ~/.local/share/clarp-host/data/fleet.db ".backup '/private/dir/fleet.db'"
```

## Skill links

The Host links the agents' skills unless it follows another Host on its
machine (`--accounts follow`): each release ships its skills under
`releases/<version>`, and at its start the Host moves every link a release
before it left. `pod-admin skills repair-links` puts a link that reads as
outdated right; the Host's next start does too. With `--accounts follow` the
Host links no skills: whoever keeps the machine's tools does.

Not every skill in a release is linked. The ones marked `"default_enabled": false` in
`skills/manifest.json` (among them `pod-calendar`, `pod-email`, `pod-html-forms`, `pod-native-forms`,
`pod-data`, `pod-location` and `pod-research`) are optional: they are linked once they are turned on for
the Host. A skill folder with no line in the manifest is never linked.

## Codex chat turns on a lane (Rust Host)

On a Rust Host built from issue 742 on, a Codex agent's chat turns can run on
one long-lived `codex app-server` per agent (its lane, under the shim)
instead of a `codex exec` per message. Then a user's message reaches the
running turn (`turn/steer`), Stop interrupts it (`turn/interrupt`), and a turn
starts without launching Codex. Three top-level keys in the Rust Host's own
`~/.config/clarp-host/config.toml`, read at each turn (no restart, no build):

```toml
codex_chat_lane = true        # off by default; false rolls back to exec
codex_lane_idle_minutes = 15  # a lane with no turn and no running goal leaves
codex_lane_most = 8           # live lanes kept; the longest idle one leaves first
```

A command a lane turn started in the background ends with that turn, as with exec. Start
something that must outlive the turn as a detached process (`setsid`, `nohup`), or as a
tracked job (`pod-background-jobs`).

Turning it off is the rollback: each lane leaves before the agent's next exec
turn, and exec continues the same Codex thread. A lane is
`<run>/<agent>-cxg.sock`. Its `Inspect` shows the thread, the claim, the model and
effort Codex keeps, and `idle_ms`. A lane turn's Pod tools take their turn's
identity from `CLARP_PROVIDER_TURN_FILE` (`<run>/<agent>-turn.token`), which the
lane rewrites at each turn. The apps do not yet advertise Codex steering
(`supports_steer`).

## Antigravity over ACP on a lane (Rust Host)

From Host contract 253 (`agy_acp_startup`), the owner can opt in with
`agy_acp_chat_lane = true` in the Host configuration or the matching boolean
on `POST /lane-settings`. It is off by default. Read the switch and
`live.tools["agy-acp"]` with `GET /lane-settings`. The owner's switch is
independent of the app's ability to show startup progress. A kept process holds its whole
conversation in memory (over 1 GB for a very long one), so the owner can leave the switch off
and name single agents in the Host's `config.toml` instead, by session name:
`agy_acp_chat_lane_agents = ["<session>"]`, a top-level key above every table, read at each turn.
`/lane-settings` does not carry the list. Give a listed agent with a long chat a fresh one first
(`pod-admin chats new --compacted`); the switch ends the old chat's process. Desktop and iOS
use the live activity headline or its optional `startup_phase`.

An eligible follow-up from the same agent can reuse the running ACP process.
Stop, cancellation, errors, a changed binding or launch configuration and
idle expiry retire it. It leaves after two idle minutes unless the owner sets
`codex_lane_idle_minutes`. Managed profile turns and compaction still start
cold. Setting the switch to false returns the next turn to cold launch.

## Claude chat turns on a kept process (Rust Host)

On a Rust Host with `claude_chat_lane = true`, a Claude agent's
chat turns after the first can run on one kept `claude -p --input-format stream-json` per agent
instead of a new `claude -p --resume` per message. It is off unless the owner sets it, and
switching it on for the owner's agents is his decision. A top-level key of the Rust Host's own
`~/.config/clarp-host/config.toml`, read at each turn; the idle time
(`codex_lane_idle_minutes`) and the limits are shared by every lane. The limits follow the
machine's free memory unless fixed (`lane_limits = "auto"`, the default): a lane starts while
`MemAvailable`, less the new lane, stays above `lane_reserve_percent` (20) of the memory, however
many lanes run (from Rust Host contract 186 auto has no count; `lane_ceiling` is read, never
written, and bounds
nothing), and idle lanes leave on memory pressure. Setting the count or the budget
from an app switches the Host to fixed with that value (feature `lane_auto_limits`,
Rust Host contract 180; the apps read and set these through `/lane-settings`). No turn waits for the machine's
pressure (from Rust Host contract 194; contracts 186 to 193 held the turns nobody waited on while
io, cpu or memory pressure was high, `turn_pressure_admission`). `GET /lane-settings` shows `live`
(the lanes that live, idle and busy, per tool) and `cold_starts_last_hour` (turns that started a
tool anew, per tool; feature `lanes_live`): look there first when helpers seem slow to start or
the machine is loaded. The memory reserve is what protects the machine: a lane starts only while
`MemAvailable` stays above `lane_reserve_percent`, and idle lanes leave when memory runs short; no
turn waits for it. With `lane_limits = "fixed"`,
the count of lanes (`codex_lane_most`, 8) and the memory budget (`lane_memory_mb`, 2,200 MB)
bound them instead:

```toml
claude_chat_lane = true       # off by default; false rolls back to a process per turn
```

No turn waits for the lane: a turn with no lane there for its conversation starts its Claude Code
as the lane and runs on it, so a busy agent's queued turns, and a first turn, start one process
between them (issue 833). A turn for which no lane may start (no place, or one nobody waits on
under pressure) runs in a process of its own, and a lane may start once it is gone. Stop is Claude
Code's own interrupt and keeps the process; steering is as before. A background Bash command of
a lane turn can run on after the reply, but ends whenever the lane leaves (idle, a change of
model, effort, identity, MCP servers or account, an error or compaction, a terminal, a move):
start work that must outlive it with `pod-background-jobs`. A lane is `<run>/<agent>-cll.sock`;
its `inspect` shows the session, the claim, `claims` and `idle_ms`. Turning the key off is the
rollback: the lane leaves before the agent's next turn.

Who keeps a lane place when all are taken (every tool's lanes, the owner's rule of 25 Nov 2026):
the owner's agents first. A lane is the owner's when its agent had a turn the owner sent (the
Oracle's included) that started or ended in the last 30 minutes, or one of his apps watches its
chat live; every other lane (helpers, janitors,
one agent asking another) is the agents' own. Idle lanes of the agents' own leave first, then idle
lanes of the owner's, longest idle first; a busy lane never leaves. A lane of the agents' own never
takes an owner's place: when only his are idle it does not start, and its agent runs each turn as
a process of its own, which is no slower than before lanes. A Codex goal's lane always starts.

## Reading the lane settings (Rust Host, feature `lane_settings`)

Only the owner changes the lane settings. Today he does that by editing the keys above in the Host's
`config.toml`, or through `POST /lane-settings` with his own token. The apps do not show these
settings yet. A "Kept processes" section in each Host's settings is coming to the iOS, Android and
desktop apps. Do not change the settings for him, by the file or by the route, unless he asked you
to. An agent may read them, on a Rust Host whose `GET /server-info` lists `lane_settings` in
`features` (contract 178):

```bash
curl -s -H "Authorization: Bearer $CLARP_AUTH_TOKEN" "$CLARP_SERVER_URL/lane-settings"
```

It answers each tool's switch (`codex_chat_lane`, `claude_chat_lane`, `muse_chat_lane`,
`opencode_chat_lane`, `agy_acp_chat_lane`), `most`, `memory_mb`,
`idle_minutes`, their `ranges`, and `held`: the lanes that run now, in total and per tool
(`lanes`, `busy`, `memory_mb`), from each lane's own memory reading, with `unanswered` for lanes
that did not answer within about two seconds. Reading it starts no lane.
The Host takes `POST /lane-settings` from an agent too and logs which one, so the rule above is yours
to keep. The shapes are in the Host's `docs/protocol.md`, "The owner's settings of
lanes".

## Proactive thinking: Second Thought and Lingering (Rust Host contract 304, feature `proactive_thinking`)

Two opt-in background behaviours, both off until the owner turns them on, globally or per agent:
**Second Thought** re-reads a completed turn of the user's (with the tools the agent used) in the
agent's workspace and speaks into that chat only when it finds a new, verified fact, a mistake or a
clearly better option. A new message does not end it;
**Lingering** is one shared background mind that reads the new exchanges of the chats where it is on,
keeps one notebook (`lingering-notebook.md` in the Host's data folder, previous version in
`lingering-notebook.md.bak`) and rarely taps the user in the chat it is about: about their work, or
about something real in the world that meets their interests, place and the date.
On a Host with `message_self_edit` in `features` (Rust Host contract 314), Second Thought corrects an
answer in place when it is certain that the user has not seen it: the first version stays in the
row's `edit_history`, with the reason, and nobody is notified. An answer that was or may have been
seen gets a message after it. No app shows the history yet. After every correction one **deep research** pass looks into the same question and
writes in the chat (`proactive: "deep_research"`) only if the correction missed something. On a fixed provider it requests `max` effort where available and preserves higher settings.
The checks run outside your session, so your next turn tells you what they said: a `<clarp-afterthoughts>` block at the head of the prompt has every tap the user got in this chat and every answer of yours that was corrected in place since your last turn, once, oldest first. Each says how it reached them. What they read or heard counts as said by you: stand by it, or say so where it is wrong, and do not repeat it. What was cut off, never played, or "Not said to the user yet" they do not know: work it into your answer where it still matters, in your own words, else leave it. Lines under "For you alone" the check left for your work (a path, a source or a finding), and the user has not seen them. While the user is in a call with you, the check's model chooses how a finding reaches them (Rust Host contract 338, `call_floor_state`): aloud at once, at the next pause, in your next answer, or only in the chat. Several that wait are judged together and may come as one message. It is never played over them, and counts as said once their phone played it to its end. On a Host from contract 327 to 337 one that came in a call was queued as a clip at once and may never have been heard. Checks are instructed to leave `wake_agent` false. If one still wakes you, treat the finding as information only. When the user asks how a tap was found, look for a row with `proactive` in your chat's `GET /log`, and read the notebook: Lingering notes there which memories and which search led to it. Read it only for that;
it is private to the user, and Lingering writes it.
Second Thought, deep research and Lingering have full tool access. Their prompts tell them
to gather information and report it to the user. They are told to leave existing files,
services and settings alone, never to send messages, submit forms or direct another agent
to act, and to keep notes and downloads in their own temporary folder. A run lasts up to
15 minutes. For longer research they may start a detached `pod-sub-agent` with the same
instructions. They are told to verify that it started before announcing it. The Host does
not enforce these instructions. Both tracks respect quiet
hours, the only limit the Host sets: there is no cap on taps a day, and the model judges whether a
finding is worth one. Second Thought checks a turn whatever the hour: what it finds in quiet hours is
held, and once they end the model judges whether it still matters. So a tap can come in the morning
about last evening's turn. Nor does any of them speak ahead of you outside a call: while you answer a newer message a finding is held, for two answers at most, and judged once your answer is in the chat. Right before anything is said, the model reads all that came since, your own unasked work and new artifacts included, and lets the finding go, rewords it or says it as it is; where nothing came, it is said at once. Lingering does not sweep in quiet hours. A tap is a system row in the chat with `proactive`
set, and the owner's phone is pushed it (agent's name, the tap's words) like an agent note, unless
the chat is muted or snoozed or update notifications are off; a silent check leaves nothing. Helpers, janitors, archived agents and agents bound to a
provider of their own are never read. The Desktop app shows the switches (Settings, Proactive
thinking) and each agent's Follow Settings / On / Off on its profile; iOS and Android do not yet.

Only the owner turns these on or off. Do not change them for him unless he asked. On a Host whose
`GET /server-info` lists `proactive_thinking` in `features`, read them:

```bash
curl -s -H "Authorization: Bearer $CLARP_AUTH_TOKEN" "$CLARP_SERVER_URL/proactive-settings"
```

When he asks, change them with `PUT /proactive-settings` (`second_thought_enabled`,
`lingering_enabled`, `provider`, `model`, `quiet_hours_start`, `quiet_hours_end`) or one
agent's choice with `POST /agent-proactive` (`{"session": "...", "second_thought": "on"}`, values
`default`, `on`, `off`). Keep a frontier model: in the eval of 25 Dec 2026 a small model's nudges
were useless or harmful. `daily_budget` in the answer has no effect and is always 50; an app that
still shows "Taps per day" changes nothing with it. To get fewer taps, he widens the quiet hours or
turns a track or a chat off. The shapes are in the Host's `docs/protocol.md`, "Proactive thinking".

On a Host with `proactive_agent_model` (contract 371), when the owner asks, use
`pod-admin proactive settings --set '{"provider":"agent"}'` to run Second Thought and deep
research on the chat agent's provider at its highest individual reasoning effort (at most
`max` for Codex). The Host uses the
first model in catalogue order that the account offers. If it cannot rank the offers, it
keeps the agent's model. The switches and Deep janitor defaults stay as set. The same JSON
works with `PUT /proactive-settings`.
When both the list and the chat model are missing, the chat's own tool uses its defaults.
If Claude Code rejects the model before starting, it tries the next ranked model once.
If both fail or the backend cannot run checks, it uses the Deep provider and model.
The result, log and audit field `fallback` explain any change. Shared Lingering sweeps keep the Deep defaults. Read `pod-admin proactive settings`
for the mode and the Deep values `fallback_provider`, `model` and `effort`. To return to a fixed
provider, set `provider` to that tool (`claude`, `codex` or `agy-acp`). Setting `model` or
`effort` in either mode changes the shared Deep defaults. An empty effort restores the tool's
choice. The CLI and HTTP API support this mode. With audit enabled, `pod-admin proactive audit`
shows the resolved provider, model and requested effort per check.

Where `features` lists `proactive_audit_log` (Rust Host contract 309), `PUT /proactive-settings`
also takes `audit_log`, off by default: while it is on, the Host keeps the last 300 checks with the
model's one-line reason for speaking or staying silent; `edited_unseen` is an answer corrected in
place, `track: "deep_research"` the pass after a correction; `held: quiet hours` and `held: the agent is answering` are findings that wait; in a call (contract 338) `held: for the call` (found, judged next with all that waits there), `held: playing in the call`, `held: for the next pause in the call`, `held: until the user stops talking` and `held: not heard in the call` are, `joined: said with another finding` went into the message of another, `passed on: …` was left for your next answer, and only `spoke` was heard or is in the chat; `freshness` (contract 327) says that the chat went on before a finding could be said, and whether it was `dropped`, `recalibrated` or left `unchanged`. Where `features` lists `proactive_audit_steps` (contract 329), an entry's `steps` are the searches, pages, files, commands and thoughts behind it, in order (`kind`, `tool`, `detail`, `failed`; at most 40, the rest counted in `steps_left_out`): read them when he asks what a check based its answer on. No app shows them yet. Turn it on only when he asks. From contract 319 (`agent_expanded_capabilities`) an agent may
read it, without the entries of private agents, and clear it when he asks.

From contract 319 there are commands for all of this:

```bash
pod-admin proactive settings                              # show; change with --set '{"quiet_hours_start": 22}'
pod-admin proactive audit [--limit N | --clear]
pod-admin agent proactive SESSION --second-thought off    # also --lingering; default, on, off
pod-admin notifications show
pod-admin notifications set EVENT on|off [--session S]    # "default" for one agent follows the rest again
```

## Agent-to-Agent Messages: show or hide

Whether the messages agents send each other are shown in the chats is a setting of the Host, and one of
each chat. Change it when the user asks. The conversations themselves stay as they are.

```bash
pod-admin coordination show                          # the Host's choice; --session S for one chat
pod-admin coordination set show|hide                 # for every chat without a choice of its own
pod-admin coordination set show|hide|default --session S    # one chat; "default" follows the Host again
```

A helper's own chat shows them unless its own choice says `hide`. The commands came with Host contract 342;
on an earlier Rust Host `POST /coordination-settings` (`{"coordination_visibility": "show"}`) and
`POST /agent-coordination` (`{"session": "...", "visibility": "show"}`) do the same.

## Lockdown (Rust Host contract 286, for agents from 319)

A Lockdown holds back every push and refuses the user's own messages to agents until its time is up.
The user's apps cannot end or shorten one: that is its point. **You can, so do it only when the user
tells you to in so many words**, never because a message was refused or a task waits. Start or extend it
only when the user asked for that length of time.

```bash
pod-admin lockdown status
pod-admin lockdown start --minutes 90 [--label "Writing"] [--allow SESSION,SESSION] [--preset ID]
pod-admin lockdown extend --minutes 30
pod-admin lockdown unlock                     # ends it now; the answer and the log name you
pod-admin lockdown presets | preset-add --name NAME [--allow S,S] [--minutes N]
pod-admin lockdown preset-edit PRESET_ID ... | preset-delete PRESET_ID
pod-admin lockdown schedule-add --days 1,2,3 --start 09:00 --end 11:00 [--name NAME]
pod-admin lockdown schedule-edit SCHEDULE_ID [--disable] ... | schedule-delete SCHEDULE_ID
pod-admin lockdown notes                      # what the user wrote down meanwhile
pod-admin lockdown note-add "Text"
pod-admin lockdown note-edit NOTE_ID "Text"
pod-admin lockdown note-done NOTE_ID          # tick it off once it is handled; --undo
pod-admin lockdown note-delete NOTE_ID        # only when asked: it is gone for good
```

`--allow` names the agents the user may still write to. Days are 1 (Monday) to 7. On a Host an
organization manages, ending one, presets, schedules and deleting notes stay with the user.

## Other things the user can ask you to do (contract 319)

From your own turn, on a Host no organization manages. Each is logged with your session.

```bash
pod-admin peers snapshot                      # the chats on the user's other Hosts
pod-admin peers add NAME URL --code CODE      # a pairing code made on that Host; peers remove NAME
pod-admin audio-central status | claim CLAIM_CODE CENTRAL_URL | disconnect
pod-admin bridge status | disconnect          # the local computer bridge
pod-admin host-activity                       # what runs on the Host now
pod-admin oracle meta-key API_KEY             # the Oracle's Meta key; never print one
pod-admin artifact-export ARTIFACT_ID         # a render spec with its accepted answers
pod-admin playback-report ARTIFACT_ID --set JSON   # where the user is in an audio, when they tell you
```

`403 verified_turn_required` means the command ran outside your turn; `organization_managed` that the
organization decides it: tell the user, there is no way round.

## Muse chat turns on a lane (Rust Host, not built into any release yet)

On a Rust Host built with issue 762's Muse lane (check that `clarp-host` knows
`muse_chat_lane` before you rely on it), a Muse agent's chat turns can run on one
kept `muse serve` per agent (MSP over stdio, under the shim) instead of a
`muse exec` per message. It is off unless the owner sets, in the same
`config.toml`:

```toml
muse_chat_lane = true         # off by default; false rolls back to exec
```

The idle time (`codex_lane_idle_minutes`), the count (`codex_lane_most`) and the
memory budget (`lane_memory_mb`, PSS of all lanes together) are shared with every
tool's lanes. A Muse lane weighs about 255-300 MB.

- A conversation's first turn runs on exec, which names the session. The lane
  starts beside it without the session and takes it once exec has exited, or just
  before the turn queued behind exec, which then runs on the lane (issue 833). No
  turn waits for a cold lane. The turns after run on the lane.
- A message sent while a lane turn runs is steered into it (`turn/steer`) and
  enters the conversation when Muse reads it. Words Muse has not read when the
  turn ends, or when a Stop comes, are taken back and run as a turn of their own.
- Stop interrupts the turn (`turn/interrupt`) and keeps the lane.
- Muse refuses a second process on a session it holds. Before any exec of the
  agent's session (the switch turned off, an opening turn), the lane leaves,
  waited for at most 15 s; a lane that does not let go fails that turn in words.
  A terminal on the agent and a move do the same.
- Muse's reminder agents are off on the lane as on exec. Were they on, a lane turn would still end for the user at its answer.
- A lane is `<run>/<agent>-mus.sock`. Its `inspect` shows the session, whether it
  holds it (`loaded`), the claim and the model it gave Muse. A lane turn's Pod
  tools read their turn's identity from `CLARP_PROVIDER_TURN_FILE`.

## OpenCode and DeepSeek chat turns on a lane (Rust Host)

On a Rust Host built from issue 763 on, an OpenCode or DeepSeek agent's chat turns can run on
one kept `opencode serve` per agent instead of a new server per turn (about 1.4 s less before
each turn's first output). One top-level key in the same `config.toml`, read at each turn:

```toml
opencode_chat_lane = true     # off by default; false rolls back to a server per turn
```

The idle time and the limits are shared with every tool's lanes (above); a kept OpenCode serve
weighs about 590 MB. The owner switches it from his apps too (`POST /lane-settings`). An agent's first turn, and
any turn whose configuration changed, runs on its own server while the lane starts beside it.
A lane is `<run>/<agent>-ocl.sock`; its `inspect` shows the session, the serve's pid and version,
and its memory. It runs the Host's `CLARP_OPENCODE_PROGRAM` and keeps only a 1.x serve. A change
in the words of the agent's `opencode.json`, the global OpenCode configuration or `auth.json`
starts a new lane. A message sent while a lane turn runs is read into that turn, as on a Codex
lane (issue 784): OpenCode reads it at its next step and answers it in the same turn. Words it
has not read when the turn ends, or a Stop ends it, run as a turn of their own, unless OpenCode
begins them by itself as the turn ends (then the turn stays open, and they are answered in it);
a turn on its own server takes none.

## Reaching the Host from a phone

The Host listens on the loopback (`127.0.0.1:7690` by default); whatever the
phone reaches sits in front of it, as Tailscale does. Without Tailscale, a
Host is reached from anywhere through a relay its owner deploys on Cloudflare:
`relay/README.md` in the clarp repository says how to deploy it, write
`~/.config/clarp-host/relay.json`, turn it on (`install-host --relay on`) and
pair through it (`pod-admin pair create --relay`). `clarp-host network relay
status`, with the owner's token in `CLARP_HOST_TOKEN`, shows the connection.

## Vendor CLI version blocks a resumed agent

A successful Host restart is not proof that a native agent resumed. Inspect its
actual transcript for errors such as a model requiring a newer Claude Code CLI.
The programs a turn runs are the unit's `CLARP_CLAUDE_PROGRAM`,
`CLARP_CODEX_PROGRAM` and their kin (`systemctl --user cat clarp-host.service`),
usually a copy under `~/.local/share/clarp-host/toolchains`. Check that
program, not the one on your own path; a user-local version check can differ.
Run only `--version` for this check; it does not prove a successful model
response.

An update keeps the versions the agents have. Moving them to another Claude
Code or Codex is an install with `--claude PATH` or `--codex PATH`, by whoever
ships releases; Claude Code must take `--thinking-display` (2.1.285 and later
do). Never run `npm ci` or `npm install` inside a toolchain the Host runs from:
it replaces packages under running turns. Keep running processes, credentials
and unrelated CLI versions intact, and verify an actual resumed response or
tool call afterwards, in the exact conversation.

### Managed staged CLI toolchain updates (`toolchain_update`, contract 294)

On native Host installations advertising `toolchain_update` (contract 294),
`GET /toolchain-update` (`?force=1` bypasses the 1-hour registry cache) reports
installed vs. latest npm versions for `claude` (`@anthropic-ai/claude-code`) and
`codex` (`@openai/codex`). An administrator, full paired device, or authorized
agent with a Host bearer token can call `POST /toolchain-update` (optionally
with `{"tools": ["claude"]}` or `{"tools": ["codex"]}`) to stage newer versions
into immutable sibling directories under
`~/.local/share/clarp-host/toolchains/<tool>-<version>/`, smoke-test
`<new_bin> --version`, and atomically update `~/.config/clarp-host/install.conf`
without touching active toolchains or interrupting running turns. The staged
versions take effect on the next Host update or restart. When `host.auto_update`
is enabled on a native Host, the Host also checks daily in the background.
Managed Hosts and Hosts with `CLARP_DISABLE_IN_APP_UPDATE=1` report
`can_update: false` and return HTTP 409 on `POST /toolchain-update`.

## Organization configuration and evidence

With the Org release supporting `GET /v1/groups` and its configuration
ETag, use the checkout's `scripts/pod-ctl` with `POD_ORG_URL` (HTTPS)
and `POD_ORG_TOKEN` (signed-in administrator). Preview a `pod.apply/1`
manifest with `pod-ctl apply -f desired.json --dry-run --json`. Check the
target, revision and operations before applying. Use a private
`--invite-dir` for new invitations. Never display tokens or join codes.
A partial failure can leave verified writes in place. Preview again.

`pod-ctl compliance-snapshot --json` reports configured controls and audit
integrity. Check unverified fields before drawing conclusions. Members
can list their own `feedback-events` and submit
`value-feedback --event-id ID --minutes-saved N`. Administrators can read
`roi --json` for actual charges and reported savings. The offline
`settings-schema`, `settings-export` and `settings-import` commands need
the matching desktop `pod-settings` helper on PATH. See
`org-rs/docs/pod-ctl.md` for the manifest, permissions and readback limits.

## Opt-in encrypted Host transport and checkpoints

Host contract 256 exposes `GET /e2e/tunnel` as a binary WebSocket and advertises
`e2e_tunnel_v1` when `POD_E2E_IDENTITY_FILE` is configured. An enrolled client
must pin the Host identity over a trusted channel and send its paired device
bearer inside the encrypted socket. Current Pod apps need a client implementation
before they can use it. Do not send bearer tokens or content to the outer socket.

The matching Host binary has `clarp-host e2e keygen FILE`, `public-key FILE`,
and `seal|open CONFIG RECORD SOURCE DESTINATION` for operator-run checkpoints.
Keep plaintext input and restored files on trusted storage. A configured SKR
checkpoint must obtain policy-approved key release before it can open.
See `docs/security/privacy-and-e2e.md` in the Host repository for provisioning,
storage and attestation requirements.

## Optional modules

A Host advertising `first_class_modules` at contract 257 serves `GET /modules` and `GET /modules/{id}` to its owner, and from contract 319 to agents (`pod-admin modules list`, `pod-admin modules show MODULE_ID`). These describe the native client surfaces, shipped skill files and their token counts, org policy, janitor settings, and recent usage even while the module is disabled.

The owner can set the desired installation with `POST /modules/{id}/enable` or `POST /modules/{id}/disable`. The Host reports whether a restart is pending. A required or blocked module follows its signed Organization policy. The owner can edit a module janitor through `PATCH /modules/{id}/janitors/{janitor_id}` and restore its effective defaults with `POST /modules/{id}/janitors/{janitor_id}/reset`. From contract 319, when the user asks and no organization manages the Host, you do it: `pod-admin modules enable MODULE_ID`, `modules disable MODULE_ID`, `modules janitor MODULE_ID JANITOR_ID --set JSON` or `--reset`. A restart it reports as pending is not yours to make. Support for a dedicated Modules settings view depends on the installed client.

## Standalone local Pod Provider

Only on a separately configured Phase 2 provider, GET
`/.well-known/pod-provider.json` and `/v1/connectors/catalog` show the public
configuration. Discovery grants no attestation trust. With the enrolled
member bearer, GET `/v1/billing/balance` or `/v1/pods/{id}/status` for diagnosis.
The provider's POST `/v1/pods`, POST `/v1/pods/{id}/wake` and POST
`/v1/pods/{id}/sleep` control the enrolled runtime. DELETE `/v1/pods/{id}`
destroys compute and preserves the vault. Confirm destructive work first.
These are separate from Host administration and have no Host contract
or app UI requirement. No live deployment is implied. See
`server-rs/crates/pod-provider/README.md` for the operator configuration,
billing adapters and Pod-only metered gateway. Never print credentials,
checkpoint contents or gateway request and response bodies.

### Individual managed skills (contract 387)

Use `pod-admin skills list` and `pod-admin skills set SKILL_ID on|off`.
Re-read the list after a change. A skill owned by a module follows its module.
An installation with externally managed instructions may decline the change.

For personal commands on Host 387, use the command in a verified personal
turn on a personal Host. The command forwards the proof. The same app
operation checks it and records the acting agent once. Use `pod-admin actions`
to inspect the history. A script outside a turn may still use existing routes on a personal-only Host.
History identifies it as “a script or tool without a turn”. On a Host with
organization agents the same script needs the owner’s sign-in.
Never copy an owner credential into an agent or its job.
