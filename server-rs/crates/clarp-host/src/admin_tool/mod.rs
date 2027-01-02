//! `pod-admin`, as far as an agent uses it: writing to another agent.
//!
//! On the Python Host `pod-admin` is the owner's tool for the whole installation, and
//! agents use one part of it: `pod-admin prompt --to SESSION --from ME --text ...` is how
//! an agent hands work or a result to another (the skill `clarp-agent-communication`). An
//! agent on this Host calls the same command; this is what it does here. The arguments, what
//! is printed and the exit codes are the Python tool's (`bin/pod-admin.py`, `cmd_prompt`).
//!
//! With `--server NAME` the message goes to an agent of another Host the owner named
//! ([`crate::peers`]): the Python Host beside this one, while agents move over one by one.
//!
//! Two more commands are an agent's: `pod-admin sessions` lists the agents it can write
//! to, and `pod-admin model` shows or sets which model an agent runs (the skill
//! `clarp-sessions`). And an agent makes another, and says how a helper's work stands, with
//! `pod-admin agent create` and `pod-admin agent helper-state`: these are what the
//! program `clarp-sub-agent` calls (the skill `clarp-sub-agents`).
//!
//! Two more are what an agent asks of its user's phone: `pod-admin location` gives where
//! the user is, asking the phone for it when what is known is old (the skill `location`),
//! and `pod-admin calendar` asks for an event in the user's calendar (the skill
//! `calendar`).
//!
//! And an agent stops another's turn, or repairs it, with `pod-admin stop` and `pod-admin
//! repair` (the skill `clarp-sessions`), known by its own turn.
//!
//! And an agent shows or sets how an agent is heard, its language and engines, with
//! `pod-admin transcription agent` (the skill `clarp-transcription`).
//!
//! And an agent leaves a note for its user with `pod-admin tell-user` (the Python Host's PR
//! 482): from its own running turn, known by the turn's token, also from a turn that answers
//! another agent ([`crate::coordination::leave_note`]).
//!
//! What an agent does through a route the apps use too (branching a chat, renaming and muting,
//! saved chats, Lockdown notes, settings, and all of `pod-admin org`) is in [`capabilities`].
//!
//! Everything else `pod-admin` does belongs to the Python installation: asked for here, it
//! says that it is not on this Host, and does nothing.

pub(crate) mod activity;
mod agent;
mod browser_handoff;
mod capabilities;
mod comms;
pub(crate) mod delayed;
mod janitor;
mod messaging;
mod misc;
mod sessions;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

use clarp_kernel::python;
use serde_json::{Value, json};

use crate::artifact_tool::parse;
use crate::edge::App;
use crate::peers;
use crate::request_tool;
use crate::tools::{NOT_HERE, ToolAnswer, ToolCall};

pub(crate) use messaging::{prompt, stop_resume_help};

/// What argparse says of a command line it cannot read, and exits 2 with.
fn usage(why: &str) -> ToolAnswer {
    ToolAnswer::said(
        2,
        format!(
            "usage: pod-admin prompt [-h] --to TO [--from FROM_SESSION] --text TEXT [--delay DELAY] \
             [--origin {{automation,watcher}}] [--server SERVER]\n\
             pod-admin prompt: error: {why}"
        ),
    )
}

fn not_here(what: &str) -> ToolAnswer {
    let message = match what {
        "setup" | "onboard" => format!(
            "pod-admin {what}: not supported. Run `pod-admin pair create` to connect a device, \
             `pod-admin url` to check the computer's address, or `pod-admin doctor` to verify setup."
        ),
        "network" => "pod-admin network: not a pod-admin command. The relay's state: \
             `CLARP_HOST_TOKEN=\"$(sed -n 's/^CLARP_HOST_TOKEN=//p' ~/.config/clarp-host/env)\" \
             ~/.local/share/clarp-host/bin/clarp-host network relay status`. Turn the relay on or \
             off by installing again with `--relay on` or `--relay off`, or run \
             `tailscale serve --bg <port>` to reach this computer on your tailnet."
            .to_owned(),
        "tts" => "pod-admin tts: configure text-to-speech providers and API keys in Pod Settings, \
             Speech and voice, or ~/.config/clarp-host/config.toml."
            .to_owned(),
        "transcription" => "pod-admin transcription: use `pod-admin transcription discover` to inspect \
             available engines, `pod-admin transcription settings` for the computer, \
             or `pod-admin transcription agent` for one agent."
            .to_owned(),
        "push" => "pod-admin push: push registrations are managed per paired device (`pod-admin pair list`)."
            .to_owned(),
        "logs" | "log" => "pod-admin logs: the Host's own log is \
             `journalctl --user -u clarp-host.service --since -1h` on Linux and the files under \
             ~/.local/share/clarp-host/logs on macOS. `pod-admin search WORDS` searches the chats."
            .to_owned(),
        "restart" | "start" => format!(
            "pod-admin {what}: restart the Host with `systemctl --user restart clarp-host.service` \
             on Linux, or by running the installer again on macOS. Running turns are cut off."
        ),
        "peers" => "pod-admin peers: say list, snapshot, add or remove.".to_owned(),
        "uninstall" => "pod-admin uninstall: stop and disable the service with \
             `systemctl --user disable --now clarp-host.service` (or your OS service manager) \
             and remove ~/.local/share/clarp-host."
            .to_owned(),
        _ => format!(
            "pod-admin {what}: unsupported command. Run `pod-admin --help` to see available commands."
        ),
    };
    ToolAnswer::said(NOT_HERE, message)
}

/// A value as the Python tool prints it: on lines of its own, two spaces in.
fn shown(value: &Value) -> ToolAnswer {
    match serde_json::to_string_pretty(value) {
        Ok(shown) => ToolAnswer::printed(0, shown),
        Err(error) => ToolAnswer::said(1, format!("pod-admin: {error}")),
    }
}

/// A value as Python's `json.dumps(value, indent=2)` writes it: two spaces in, and every sign
/// beyond ASCII written as its escape.
fn python_indented(value: &Value) -> String {
    let shown = serde_json::to_string_pretty(value).unwrap_or_default();
    let mut out = String::with_capacity(shown.len());
    for sign in shown.chars() {
        if sign.is_ascii() {
            out.push(sign);
        } else {
            let mut units = [0u16; 2];
            for unit in sign.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

/// What the Python tool says when the Host refuses an `agent` command, and exits 1 with.
fn refused_by_host(status: u16, body: &Value) -> ToolAnswer {
    ToolAnswer::said(
        1,
        format!("pod-admin: HTTP {status}: {}", python::dumps(body)),
    )
}

fn home() -> std::path::PathBuf {
    std::env::var_os("HOME").map_or_else(|| std::path::PathBuf::from("/"), std::path::PathBuf::from)
}

/// Where this Host's files are (`CLARP_SHARE_DIR`, which its unit sets), else where its
/// installer puts them.
fn share_dir() -> std::path::PathBuf {
    // A place that is not absolute is no place a timer can be started from.
    let from_env = |name| {
        std::env::var_os(name)
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    from_env("CLARP_SHARE_DIR").unwrap_or_else(|| {
        from_env("XDG_DATA_HOME")
            .unwrap_or_else(|| home().join(".local/share"))
            .join("clarp-host")
    })
}

/// A path as it was written where the tool was called: `~` is the home of whoever runs
/// this Host, anything that does not begin at the root begins where the tool was called.
fn written_from(call: &ToolCall, path: &str) -> std::path::PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None if path == "~" => home(),
        None => std::path::Path::new(&call.cwd).join(path),
    }
}

/// The same path as the one it is, whatever it was written as: without the links on its
/// way, where it is there.
fn named_from(call: &ToolCall, path: &str) -> String {
    let whole = written_from(call, path);
    let whole = whole.canonicalize().unwrap_or(whole);
    whole.display().to_string()
}

/// A moment as the Python tool prints it: `2026-11-17 09:00:00 UTC`.
fn utc(ms: i64) -> String {
    let seconds = ms.div_euclid(1000);
    let (days, of_day) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // The day counted from 1970-01-01 as a date of the calendar.
    let shifted = days + 719_468;
    let (era, of_era) = (shifted.div_euclid(146_097), shifted.rem_euclid(146_097));
    let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let (hour, minute, second) = (of_day / 3_600, of_day % 3_600 / 60, of_day % 60);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

/// What argparse says of the command line of a command that has no commands of its own,
/// when it cannot read it; and exits 2 with.
fn misread(command: &str, line: &str, why: &str) -> ToolAnswer {
    let named = format!("pod-admin {command}");
    ToolAnswer::said(
        2,
        format!("usage: {named} [-h] {line}\n{named}: error: {why}"),
    )
}

/// The options a command must be given, of those it was not given: what argparse says.
fn left_out(parsed: &crate::artifact_tool::Parsed, needed: &[&str]) -> Option<String> {
    let missing: Vec<&str> = needed
        .iter()
        .copied()
        .filter(|name| parsed.option(name).is_none())
        .collect();
    (!missing.is_empty()).then(|| {
        format!(
            "the following arguments are required: {}",
            missing.join(", ")
        )
    })
}

/// What `pod-admin`, `pod-admin -h` and `pod-admin --help` print: every command with what it
/// is for, the ones a new user needs first. `pod-admin COMMAND -h` says a command's options.
const OVERVIEW: &str = "usage: pod-admin COMMAND [ARGS...]   (pod-admin COMMAND -h for a command's options)

Getting started:
  doctor             check the Host and each agent CLI, and say what to run next (--fix: put right what Pod can)
  agent              create, branch, list, warm, rename, tag, mute, snooze and archive agents, and see their cost and
                     changes (agent create NAME --backend claude --cwd DIR)
  sessions           list the agents and what they are doing
  pair               connect a phone or another computer (pair create)
  url                print this Host's address

Talking to agents:
  jobs               list active and recent jobs, show one timeline or the end of its log
  queue              list, edit, withdraw, send, steer or take over by queued message ID
  prompt             send or manage delayed messages (--to NAME --text TEXT, --list, --cancel ID)
  stop               stop an agent's running turn
  repair             restart an agent that is stuck
  model              show or change an agent's model and effort
  search             search past conversations, tool calls and files
  schedule           send messages later or on a schedule
  chats              an agent's saved chats: list, start a fresh one, restore, delete
  request, reply     ask another agent for something, and answer such a request
  tell-user          send the user a message from an agent

Agents and automation:
  persona, portrait  an agent's identity, voice and picture
  janitor, trigger   background maintenance agents and what wakes them
  intention          the user's intentions found in messages and recordings
  decision           snooze a question that waits for the user, or answer it when they said so
  browser-handoff    show an agent's private browser to the user, live, wait until they are done in it, or cancel it
  settings           send behavior while busy and automatic check-ins
  proactive          the settings and the audit of what agents do unasked
  controller-action  actions the voice controller may run
  skills             list and toggle managed skills or repair their links
  front-desk         ask the front desk (organization Hosts)
  org                the organizations this computer belongs to: join one, have agents work for it, its rooms,
                     what is published there, and the shield between a room and this computer
  experience         a summary of how turns went lately
  bookkeeping        audio bookkeeping on and off

Calls, voice and devices:
  call, oracle       phone calls and the voice assistant
  vocab              manage dictation packs, terms, profiles, assignments and previews
  voice, transcription  voice settings and speech-to-text models
  location, calendar ask the user's phone for its location, add a calendar event
  client-log         read what the apps logged
  lockdown           start, extend or end a Lockdown; its presets, schedules and notes
  notifications      which events alert the user, for all agents or one
  coordination       show or hide the messages agents send each other, in all chats or one
  recording, picture delete a recording or a picture
  playback-history   what the user has listened to
  playback-report    where in an audio artifact the listening stands

The Host:
  update, rollback   install a newer Pod, or go back to the one before
  backup             back the Host's data up, check or restore a backup
  paths              print where the Host keeps its data
  agent-folder       make, check, export, preview and add local agent folders
  plugin             review and manage owner-installed functions
  modules            the Host's optional modules: list, turn on or off, set their janitors
  peers              the other Hosts this one knows: list, add, remove, see their agents
  audio-central      the shared voice service: status, claim, disconnect
  bridge             the user's own computer, where they let this Host use it
  actions            show recent actions by personal agents without their arguments
  accounts           show tool sign-ins, usage and saved seats, or switch accounts
  host-activity      whether anything runs that keeps the machine awake
  artifact-export    a form with its answer, for a move to another Host
  version            print this Host's version";

/// The options of a command that take a value, and its usage line (`admin_usage.tsv`).
fn usage_of(path: &str) -> Option<(&'static str, &'static str)> {
    include_str!("../admin_usage.tsv").lines().find_map(|line| {
        let (name, definition) = line.split_once('\t')?;
        if name == path {
            definition.split_once('\t')
        } else {
            None
        }
    })
}

/// Usage lines and value-taking flags from the Python argparse tree, with the
/// Rust commands added. Reading help never dispatches the command.
fn help(args: &[String]) -> Option<ToolAnswer> {
    // A value equal to --help (especially prompt --text) still belongs to its option.
    if !args
        .iter()
        .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
    {
        return None;
    }
    let mut path = String::new();
    let mut prefix = 0;
    for arg in args.iter().take_while(|arg| !arg.starts_with('-')) {
        if !path.is_empty() {
            path.push(' ');
        }
        path.push_str(arg);
        if usage_of(&path).is_none() {
            break;
        }
        prefix += 1;
    }
    let path = args[..prefix].join(" ");
    if path.is_empty() {
        return Some(ToolAnswer::printed(0, OVERVIEW));
    }
    let (valued, line) = usage_of(&path)?;
    let mut tail = args[prefix..].iter();
    while let Some(arg) = tail.next() {
        match arg.as_str() {
            "--" => break,
            "-h" | "--help" => return Some(ToolAnswer::printed(0, line)),
            option if valued.split_whitespace().any(|name| name == option) => {
                tail.next();
            }
            _ => {}
        }
    }
    None
}

pub async fn run(app: &App, call: &ToolCall, owner_token: bool) -> ToolAnswer {
    if let Some(answer) = help(&call.argv) {
        return answer;
    }
    // A command of an optional feature is answered by the feature that claims it, when the
    // Host was composed with it.
    if let Some((command, rest)) = call.argv.split_first()
        && let Some(feature) = app.features.admin_command(command)
    {
        return feature.run_admin_command(app, call, rest).await;
    }
    if call
        .argv
        .first()
        .is_some_and(|v| matches!(v.as_str(), "queue" | "jobs" | "accounts"))
        && let Err(refused) = crate::controls::personal_call(app, call, owner_token).await
    {
        return refused;
    }
    if let Some(answer) = capabilities::run(app, call, owner_token).await {
        return answer;
    }
    match call.argv.split_first() {
        Some((command, [])) if command == "actions" => activity::list(app, call, owner_token).await,
        Some((command, [])) if command == "help" => ToolAnswer::printed(0, OVERVIEW),
        Some((command, [])) if matches!(command.as_str(), "version" | "--version" | "-V") => {
            ToolAnswer::printed(0, crate::admin_ops::version(app))
        }
        Some((command, rest)) if command == "browser-handoff" => {
            browser_handoff::run(app, call, rest, owner_token).await
        }
        Some((command, rest)) if command == "front-desk" => {
            crate::org::front_desk::command(app, call, owner_token, rest).await
        }
        Some((command, rest)) if command == "controller-action" => {
            crate::controller_action_tool::run(app, call, rest).await
        }
        Some((command, rest)) if command == "voice" => misc::voice_migrate(app, rest).await,
        Some((command, rest)) if command == "client-log" => misc::client_log(app, rest).await,
        Some((command, rest)) if command == "bookkeeping" => misc::bookkeeping(app, rest).await,
        Some((command, rest)) if command == "experience" => {
            crate::experience_watch::command(app, rest).await
        }
        Some((command, rest)) if command == "pair" => {
            crate::admin_pair::run(app, call, rest, owner_token).await
        }
        Some((command, rest)) if command == "prompt" => prompt(app, call, rest, owner_token).await,
        Some((command, rest)) if command == "tell-user" => {
            messaging::tell_user(app, call, rest).await
        }
        Some((command, rest)) if command == "agent" => {
            agent::agent(app, call, rest, owner_token).await
        }
        Some((command, rest)) if command == "persona" => agent::persona(app, call, rest).await,
        Some((command, rest)) if command == "portrait" => agent::portrait(app, call, rest).await,
        Some((command, [action])) if command == "peers" && action == "list" => {
            match peers::list_public(app).await {
                Ok(listed) => shown(&json!(listed)),
                Err(why) => ToolAnswer::said(2, format!("pod-admin peers: {}", why.message())),
            }
        }
        Some((command, _)) if command == "sessions" => messaging::sessions(app),
        Some((command, rest)) if command == "search" => {
            crate::search::tool(app, call, rest, owner_token).await
        }
        Some((command, rest)) if command == "url" => misc::url(app, rest),
        Some((command, rest)) if command == "paths" => match parse(rest, &[], &[], &[]) {
            Ok(_) => misc::paths(&app.config.data_dir),
            Err(why) => ToolAnswer::said(2, why),
        },
        Some((command, rest)) if command == "model" => {
            messaging::model(app, call, rest, owner_token).await
        }
        Some((command, [what, rest @ ..])) if command == "transcription" && what == "settings" => {
            crate::heard::hearing::settings(app, rest).await
        }
        Some((command, [what, rest @ ..])) if command == "transcription" && what == "agent" => {
            crate::heard::hearing::agent(app, call, rest).await
        }
        Some((command, [what, rest @ ..])) if command == "transcription" && what == "discover" => {
            crate::heard::hearing::discover(app, rest).await
        }
        Some((command, rest)) if command == "request" => {
            request_tool::request(app, call, rest).await
        }
        Some((command, rest)) if command == "reply" => {
            request_tool::reply(
                app,
                rest,
                call.env
                    .get(crate::turn_identity::TURN_ENV)
                    .map(String::as_str),
            )
            .await
        }
        Some((command, rest)) if command == "call" => comms::call(app, call, rest).await,
        Some((command, rest)) if command == "oracle" => comms::oracle(app, rest).await,
        Some((command, rest)) if command == "schedule" => {
            comms::schedule(app, call, rest, owner_token).await
        }
        Some((command, rest)) if command == "janitor" => {
            janitor::janitor(app, call, rest, owner_token).await
        }
        Some((command, rest)) if command == "trigger" => janitor::trigger(app, rest).await,
        Some((command, rest)) if command == "location" => misc::location(app, rest).await,
        Some((command, rest)) if command == "calendar" => misc::calendar(app, rest),
        Some((command, rest)) if command == "resume" => messaging::resume(app, call, rest).await,
        Some((command, rest)) if command == "doctor" || command == "status" => {
            crate::admin_ops::doctor(app, rest).await
        }
        Some((command, rest)) if command == "backup" => {
            crate::admin_ops::backup(app, call, rest, owner_token).await
        }
        Some((command, rest)) if command == "skills" => {
            crate::admin_ops::skills(app, call, rest, owner_token).await
        }
        Some((command, rest)) if command == "update" => crate::admin_ops::update(app, rest).await,
        Some((command, _)) if command == "rollback" => crate::admin_ops::rollback(app).await,
        Some((command, rest)) if command == "stop" || command == "repair" => {
            messaging::control(app, call, command, rest).await
        }
        Some((command, _)) => not_here(command),
        None => ToolAnswer::said(2, OVERVIEW),
    }
}
