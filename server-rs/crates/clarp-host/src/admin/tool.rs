//! Agent CLI tool forwarding (`clarp-host tool`).

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use super::commands::peer_command;
use super::marked_request;
use super::save::Called;
use crate::ids;
use crate::tools::On;

/// What a tool run by an agent ended with: its exit code, and what it prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    pub exit: u8,
    pub stdout: String,
    pub stderr: String,
}

/// The Host a `config.toml` names, as the installer writes one for the Rust Host: its
/// address and the token it takes. `None` for any other file: a tool of this Host never
/// speaks to a Host of another kind.
pub(super) fn host_in(config: &str) -> Option<(String, String)> {
    let (mut ours, mut address, mut port, mut token) = (false, "", "", "");
    let mut in_server = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            in_server = line == "[server]";
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        match (in_server, key.trim()) {
            (true, "kind") => ours = value == "clarp-host",
            (true, "bind_addr") => address = value,
            (true, "port") => port = value,
            (true, "auth_token") => token = value,
            _ => {}
        }
    }
    (ours && !address.is_empty() && !port.is_empty())
        .then(|| (format!("{address}:{port}"), token.to_string()))
}

/// Find the first configuration that names this Rust Host. A tool forwarded from the
/// Python Host may inherit settings that point to the Python installation.
/// The token in a lane's turn file: one line, a few hundred bytes at most. Anything else is no
/// token.
fn turn_from_file(path: &std::path::Path) -> Option<String> {
    use std::io::Read as _;
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    let token = text.trim();
    (!token.is_empty() && !token.contains(char::is_whitespace)).then(|| token.to_string())
}

pub(super) fn installed_host(
    env: impl Fn(&'static str) -> Option<OsString>,
) -> Option<(String, String)> {
    let named = |variable| env(variable).filter(|value| !value.is_empty());
    let read = |path: PathBuf| host_in(&std::fs::read_to_string(path).ok()?);
    named("CLAUDE_PWA_CONFIG")
        .map(PathBuf::from)
        .and_then(read)
        .or_else(|| {
            named("POD_CONFIG_DIR")
                .or_else(|| named("CLARP_CONFIG_DIR"))
                .map(|dir| PathBuf::from(dir).join("config.toml"))
                .and_then(read)
        })
        .or_else(|| {
            let config = named("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| named("HOME").map(|home| PathBuf::from(home).join(".config")))?;
            read(config.join("clarp-host").join("config.toml"))
        })
}

/// `clarp-host tool NAME [ARGS...]`: one of an agent's own tools. It is a pipe: what it was
/// called with goes to the Host the agent runs on, and what the Host answers is printed. The
/// Host is found by what it told the turn (`CLARP_HOST_ADDR`), or, for a worker an agent left
/// running, in the file the installer wrote for the agents of this Host. A tool that is
/// called where neither says so does nothing and says why.
///
/// `owner_mode`: the token is the administrator's, put there on purpose by the owner's own
/// command (CLARP_HOST_TOKEN), and the Host is told so. A token read from the installer's file
/// is never marked.
pub fn tool(mut args: impl Iterator<Item = String>, token: &str, owner_mode: bool) -> ToolOutcome {
    let Some(name) = args.next() else {
        return ToolOutcome {
            exit: 2,
            stdout: String::new(),
            stderr: "usage: clarp-host tool NAME [ARGS...]\n".to_string(),
        };
    };
    let argv: Vec<String> = args.collect();
    let argv = match from_stdin(&name, argv, || {
        use std::io::Read as _;
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text).map(|_| text)
    }) {
        Ok(argv) => argv,
        Err(why) => {
            return ToolOutcome {
                exit: 2,
                stdout: String::new(),
                stderr: format!("{name}: {why}. Nothing was done.\n"),
            };
        }
    };
    if matches!(name.as_str(), "pod-admin" | "clarp-admin")
        && argv.first().is_some_and(|s| s == "agent-folder")
        && matches!(
            argv.get(1).map(String::as_str),
            None | Some("init" | "check" | "pack" | "--help" | "help" | "-h")
        )
    {
        return super::folders::run("", "", false, None, &argv[1..]);
    }
    // Local packaging and help work even before the first Host is running.
    if matches!(name.as_str(), "pod-admin" | "clarp-admin")
        && argv.first().is_some_and(|a| a == "plugin")
        && matches!(
            argv.get(1).map(String::as_str),
            None | Some("pack" | "--help" | "-h" | "help")
        )
    {
        return super::plugin::run("", "", false, None, &argv[1..]);
    }
    // Offline backup restore must run while clarp-host is stopped, so handle it locally
    // before attempting any HTTP connection to a running Host.
    if matches!(name.as_str(), "pod-admin" | "clarp-admin")
        && argv.first().map(String::as_str) == Some("backup")
        && argv.get(1).map(String::as_str) == Some("restore")
    {
        return crate::admin_ops::offline_restore_cli(&argv[2..]);
    }
    // Job monitors stop their workers on exit 1. Only a valid Host answer may name
    // a terminal or superseded job. A failure to get that answer leaves it unknown.
    let job_active = matches!(name.as_str(), "pod-agent-bg" | "clarp-agent-bg")
        && argv.get(1).is_some_and(|arg| arg == "job-active");
    let wait_limit = wait_ends(&name, &argv);
    let unavailable = |why: String| ToolOutcome {
        exit: if job_active { 2 } else { 69 },
        stdout: String::new(),
        stderr: format!("{why}\n"),
    };
    let (address, token) = match (
        std::env::var("POD_HOST_ADDR")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var(crate::TOOL_ADDR_ENV).ok()),
        installed_host(std::env::var_os),
    ) {
        (Some(address), _) => (address, token.to_string()),
        // The token the caller has, when it has one; else the one in the file.
        (None, Some((address, kept))) if token.is_empty() => (address, kept),
        (None, Some((address, _))) => (address, token.to_string()),
        (None, None) => {
            return unavailable(format!(
                "{name}: this agent's Host is not known ({} is not set, and no file of an \
                 installed Rust Host names one). Nothing was done.",
                crate::TOOL_ADDR_ENV
            ));
        }
    };
    let token = token.as_str();
    // What the Host may need to know of where the tool was called. Never a token.
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars()
        .filter(|(key, _)| {
            key.starts_with("POD_") || key.starts_with("CLARP_") || key.starts_with("CLAUDE_PWA_")
        })
        .filter(|(key, _)| !key.ends_with("_TOKEN"))
        .collect();
    // A turn of a Codex lane is told who it is in a file its lane rewrites at each turn: its
    // app-server's environment cannot change between turns (issue 742).
    if !env.contains_key(crate::turn_identity::TURN_ENV)
        && let Some(token) = std::env::var(crate::lane::TURN_FILE_ENV)
            .ok()
            .and_then(|path| turn_from_file(std::path::Path::new(&path)))
    {
        env.insert(crate::turn_identity::TURN_ENV.to_string(), token);
    }
    if matches!(name.as_str(), "pod-admin" | "clarp-admin")
        && argv
            .first()
            .is_some_and(|s| matches!(s.as_str(), "plugin" | "agent-folder"))
    {
        let owner = owner_mode && !env.contains_key(crate::turn_identity::TURN_ENV);
        let turn = env.get(crate::turn_identity::TURN_ENV).map(String::as_str);
        if argv[0] == "agent-folder" {
            return super::folders::run(&address, token, owner, turn, &argv[1..]);
        }
        return super::plugin::run(&address, token, owner, turn, &argv[1..]);
    }
    let cwd = std::env::current_dir()
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    let started_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(0));
    // Naming a peer is done from here: it checks its own authority before it spends a pairing
    // code at the other Host. The rest of `peers` is asked of the Host as any command.
    if matches!(name.as_str(), "pod-admin" | "clarp-admin")
        && argv.first().is_some_and(|arg| arg == "peers")
        && matches!(argv.get(1).map(String::as_str), Some("add" | "remove"))
        && !argv
            .iter()
            .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
    {
        let turn = env
            .get(crate::turn_identity::TURN_ENV)
            .map(String::as_str)
            .filter(|turn| !turn.is_empty());
        let words = argv.into_iter().skip(1);
        let result = peer_command(words, token, turn, "", address, true);
        return match result {
            Ok(shown) => ToolOutcome {
                exit: 0,
                stdout: format!("{shown}\n"),
                stderr: String::new(),
            },
            Err(why) => ToolOutcome {
                exit: 2,
                stdout: String::new(),
                stderr: format!("{name} peers: {why}\n"),
            },
        };
    }
    // Keep the direct update path for owner terminals using older Hosts.
    // Agent invocations go through /tools/run with their own credential.
    if matches!(name.as_str(), "pod-admin" | "clarp-admin")
        && argv == ["update"]
        && owner_mode
        && !env.contains_key(crate::turn_identity::TURN_ENV)
        && !env.contains_key("CLAUDE_PWA_SESSION")
        && !env.contains_key("CLARP_SESSION")
    {
        return match marked_request(
            "POST",
            &address,
            "/server-update",
            token,
            true,
            Some(&json!({})),
        ) {
            Ok((200 | 202, body)) if body["ok"] == true => ToolOutcome {
                exit: 0,
                stdout: format!(
                    "{}\n",
                    body["message"].as_str().unwrap_or("Update accepted.")
                ),
                stderr: String::new(),
            },
            Ok((409, _)) => unavailable(
                "Use the Pod installer (install-from-release or install-host) on this computer."
                    .into(),
            ),
            Ok((_, body)) => unavailable(
                body["message"]
                    .as_str()
                    .or_else(|| body["error"].as_str())
                    .unwrap_or("The update was refused.")
                    .into(),
            ),
            Err(why) => unavailable(why),
        };
    }
    let tell_user = matches!(name.as_str(), "pod-admin" | "clarp-admin")
        && argv.first().is_some_and(|arg| arg == "tell-user");
    let write_tool = is_write_tool(&name, &argv);
    // Read the capability in the invoking tool's process. The server never
    // opens an arbitrary path supplied by an HTTP tool caller.
    let mut credential = String::new();
    if matches!(
        name.as_str(),
        "pod-goal" | "pod-agent-tasks" | "clarp-goal" | "clarp-agent-tasks"
    ) && argv.first().is_some_and(|s| s == "bookkeeping")
        && match argv.get(1).map(String::as_str) {
            Some("observe") => {
                argv.len() == 3
                    || (argv.len() == 4 && serde_json::from_str::<Value>(&argv[3]).is_ok())
            }
            Some("record") => argv.len() == 6 && serde_json::from_str::<Value>(&argv[5]).is_ok(),
            _ => false,
        }
        && let Some(id) = argv.get(2)
    {
        let explicit = std::env::var_os("CLARP_DELEGATION_TOKEN_FILE")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let valid_id = id.len() == 18
            && id.starts_with("dg")
            && id[2..].bytes().all(|b| b.is_ascii_hexdigit());
        if !valid_id {
            return ToolOutcome {
                exit: 4,
                stdout: String::new(),
                stderr: "agent_tasks: unknown delegation or wrong credential\n".into(),
            };
        }
        let path = explicit.unwrap_or_else(|| {
            let dir = std::env::var_os("CLARP_DELEGATION_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::var_os("XDG_DATA_HOME")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| crate::config::home().join(".local/share"))
                        .join("clarp-host/delegations")
                });
            dir.join(format!("{id}.token"))
        });
        let read = || -> std::io::Result<String> {
            use std::io::Read as _;
            let mut text = String::new();
            use std::os::unix::fs::OpenOptionsExt as _;
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(nix::libc::O_NONBLOCK)
                .open(&path)?;
            if !file.metadata()?.is_file() {
                return Err(std::io::ErrorKind::InvalidInput.into());
            }
            file.take(66).read_to_string(&mut text)?;
            if text.len() >= 66 {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            Ok(text)
        };
        match read() {
            Ok(value) => {
                let value = value.trim();
                if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
                    credential = value.into();
                }
            }
            Err(e) => {
                return ToolOutcome {
                    exit: 4,
                    stdout: String::new(),
                    stderr: format!("agent_tasks: cannot read the delegation credential: {e}\n"),
                };
            }
        }
    }
    let mut asked = json!({
        "tool": name,
        "argv": argv,
        "cwd": cwd,
        "env": env,
        "ppid": std::os::unix::process::parent_id(),
        "started_ms": started_ms,
    });
    if !credential.is_empty() {
        asked["bookkeeping_credential"] = json!(credential);
    }
    if tell_user {
        // Each attempt carries the same id, including when the Host wrote the note but
        // the connection closed before the tool received the answer.
        asked["note_id"] = json!(format!("tell-{}", ids::hex(8)));
    } else if write_tool {
        // Every write invocation carries one stable id so retries on a slow or lost reply
        // are deduplicated on the Host rather than executed twice (issue 884).
        asked["call_id"] = json!(format!("call-{}", ids::hex(12)));
    }
    let mut retries = if tell_user || write_tool { 6 } else { 0 };
    let mut delay = retry_initial_delay();
    let max_delay = retry_max_delay(delay);
    // Since when the Host has not answered a wait for a card's answer.
    let began = std::time::Instant::now();
    let mut unanswered_since: Option<std::time::Instant> = None;
    loop {
        let result = marked_request(
            "POST",
            &address,
            "/tools/run",
            token,
            owner_mode,
            Some(&asked),
        );
        let retryable = match &result {
            Err(_) | Ok((502..=504, _)) => true,
            Ok((200, answer)) => answer.is_null(),
            _ => false,
        };
        if retryable && retries > 0 {
            retries -= 1;
            std::thread::sleep(delay);
            delay = (delay * 2).min(max_delay);
            continue;
        }
        if !retryable {
            unanswered_since = None;
        } else if asks_again(
            wait_limit,
            began.elapsed(),
            unanswered_since
                .get_or_insert_with(std::time::Instant::now)
                .elapsed(),
        ) {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        let answer = match result {
            Ok((200, answer)) if (tell_user || write_tool) && answer.is_null() => {
                let hint = unanswered_write_hint(&name, &argv);
                return unavailable(format!(
                    "{name}: the Host at {address} sent no tool answer{hint}"
                ));
            }
            Ok((200, answer)) => answer,
            Ok((status, answer)) => {
                return unavailable(format!(
                    "{name}: the Host at {address} refused ({status}): {}",
                    answer["error"].as_str().unwrap_or("no reason given")
                ));
            }
            Err(why) => {
                let hint = if tell_user || write_tool {
                    unanswered_write_hint(&name, &argv)
                } else {
                    String::new()
                };
                return unavailable(format!(
                    "{name}: the Host at {address} does not answer: {why}{hint}"
                ));
            }
        };
        // What the tool waits for has not happened yet: the Host says when to ask again.
        if let Some(again_ms) = answer["again_ms"].as_u64() {
            std::thread::sleep(Duration::from_millis(again_ms.clamp(100, 60_000)));
            continue;
        }
        // There may be more to come: this much of it is told now.
        let on = answer.get("on").filter(|on| !on.is_null());
        if let Some(on) = on.and_then(|on| serde_json::from_value::<On>(on.clone()).ok()) {
            if print_now(&on).is_err() {
                // Whoever read it has gone.
                return ToolOutcome {
                    exit: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                };
            }
            asked["argv"] = json!(on.argv);
            continue;
        }
        // Files are written by whoever called the tool.
        let save = answer.get("save").filter(|save| !save.is_null());
        if let Some(save) = save.and_then(|save| serde_json::from_value(save.clone()).ok()) {
            let turn = env.get(crate::turn_identity::TURN_ENV);
            let called = Called {
                address: &address,
                token,
                owner_mode,
                turn: turn.map(String::as_str).filter(|turn| !turn.is_empty()),
            };
            return super::save::save(&called, &save);
        }
        let exit = answer["exit"]
            .as_i64()
            .and_then(|code| u8::try_from(code).ok());
        if job_active && !matches!(exit, Some(0..=2)) {
            return unavailable(format!(
                "{name}: the Host at {address} sent no valid job state"
            ));
        }
        return ToolOutcome {
            exit: exit.unwrap_or(1),
            stdout: answer["stdout"].as_str().unwrap_or("").to_string(),
            stderr: answer["stderr"].as_str().unwrap_or("").to_string(),
        };
    }
}

fn print_now(on: &On) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut said = std::io::stderr();
    said.write_all(on.stderr.as_bytes())?;
    let mut told = std::io::stdout();
    told.write_all(on.stdout.as_bytes())?;
    told.flush()
}

/// Initial retry delay for idempotent write tools (1 s in production; overridable in debug
/// tests so timeout/retry tests complete quickly).
fn retry_initial_delay() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("CLARP_TEST_TOOL_RETRY_DELAY_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(1)
}

fn retry_max_delay(initial: Duration) -> Duration {
    if initial < Duration::from_secs(1) {
        initial.saturating_mul(4)
    } else {
        Duration::from_secs(16)
    }
}

/// Whether a `/tools/run` invocation mutates Host state and should carry a `call_id` + retries
/// (issue 884). Read-only queries and help invocations return `false`.
pub(super) fn is_write_tool(name: &str, argv: &[String]) -> bool {
    if argv.is_empty()
        || argv
            .iter()
            .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
        || argv.first().is_some_and(|arg| arg == "help")
    {
        return false;
    }
    let first = argv.first().map(String::as_str).unwrap_or("");
    let second = argv.get(1).map(String::as_str).unwrap_or("");
    match name {
        "pod-recordings" | "clarp-recordings" => {
            matches!(first, "rename" | "notes" | "tag" | "delete")
        }
        "pod-app" | "clarp-app" => {
            !matches!(first, "devices" | "state" | "schema" | "get" | "history")
                && !matches!((first, second), ("audio", "find" | "list"))
        }
        "pod-admin" | "clarp-admin" => match first {
            "actions" | "sessions" | "search" | "paths" | "doctor" | "client-log" | "location"
            | "update" | "rollback" => false,
            "jobs" => false,
            "queue" => second != "list",
            "accounts" => !matches!(second, "desk" | "usage" | "status" | "summary"),
            "peers" => second != "list",
            "backup" => second != "verify",
            "calendar" => matches!(second, "create" | "add" | "update" | "delete" | "cancel"),
            "experience" => !matches!(second, "" | "status" | "tail" | "list" | "show"),
            "bookkeeping" => second != "observe",
            "agent" => !matches!(second, "" | "list" | "show" | "status" | "info" | "get"),
            "org" => {
                let third = argv.get(2).map(String::as_str).unwrap_or("");
                !matches!(
                    (second, third),
                    ("" | "list" | "watch" | "subscriptions", _)
                        | (
                            "room" | "artifact",
                            "" | "list" | "history" | "show" | "revisions" | "download"
                        )
                        | ("shield", "" | "status")
                )
            }
            _ => true,
        },
        "pod-agent-bg" | "clarp-agent-bg" => !matches!(
            second,
            "" | "job-active" | "job-cancelled" | "list" | "status"
        ),
        "pod-goal" | "pod-agent-tasks" | "clarp-goal" | "clarp-agent-tasks" => {
            if first == "bookkeeping" {
                second != "observe"
            } else {
                !matches!(
                    first,
                    "list"
                        | "show"
                        | "status"
                        | "get"
                        | "ledger"
                        | "receipts"
                        | "documents"
                        | "doc"
                        | "read"
                )
            }
        }
        "pod-agent-artifacts" | "clarp-agent-artifacts" => !matches!(
            first,
            "list"
                | "list-types"
                | "get"
                | "show"
                | "revisions"
                | "history"
                | "report-history"
                | "wait"
        ),
        "pod-story" | "clarp-story" => !matches!(first, "list" | "get" | "show"),
        _ => false,
    }
}

fn flag_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    let prefix = format!("{flag}=");
    for (idx, arg) in argv.iter().enumerate() {
        if arg == flag {
            return argv
                .get(idx + 1)
                .map(String::as_str)
                .filter(|v| !v.is_empty());
        }
        if let Some(val) = arg.strip_prefix(&prefix)
            && !val.is_empty()
        {
            return Some(val);
        }
    }
    None
}

fn snippet_for_search(text: &str) -> String {
    let collapsed: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('"', "");
    let mut out = String::new();
    for ch in collapsed.chars().take(40) {
        out.push(ch);
    }
    if out.is_empty() {
        "<words>".to_string()
    } else {
        out
    }
}

/// Guidance appended when a write tool still gets no answer after retries (issue 884):
/// tells the caller the write may yet land and how to read it back before sending again.
pub(super) fn unanswered_write_hint(name: &str, argv: &[String]) -> String {
    let target = flag_value(argv, "--to")
        .or_else(|| flag_value(argv, "--session"))
        .or_else(|| {
            (matches!(name, "pod-admin" | "clarp-admin")
                && argv.first().is_some_and(|arg| arg == "tell-user"))
            .then(|| flag_value(argv, "--from"))
            .flatten()
        });
    let words = flag_value(argv, "--text")
        .or_else(|| flag_value(argv, "--message"))
        .map(snippet_for_search);
    match target {
        Some(session) => {
            let snippet = words.as_deref().unwrap_or("<words>");
            format!(
                "; the write may yet land — read it back with `pod-admin search \"{snippet}\" \
                 --session {session}` before sending again"
            )
        }
        None => "; the write may yet land — read it back (for example with \
                 `pod-admin search \"<words>\" --session <target>`) before sending again"
            .to_string(),
    }
}

/// The goal tool's argument that is exactly `-`, replaced by what was piped into the tool.
/// Linux holds one argument to 128 KiB, and a goal's stored texts can grow past that (issue
/// 768): read here, in the tool's own process, the body goes to the Host over HTTP whole. One
/// `-` a call, since one standard input fills one argument. Other tools keep `-` as it was
/// given: for some of them it is a word of their own.
pub(super) fn from_stdin(
    name: &str,
    mut argv: Vec<String>,
    read: impl FnOnce() -> std::io::Result<String>,
) -> Result<Vec<String>, String> {
    // What is said to an organization is often long, and a token to join one is seen by nobody
    // who lists this computer's processes.
    let org = matches!(name, "pod-admin" | "clarp-admin")
        && argv.first().is_some_and(|command| command == "org");
    let goal = matches!(
        name,
        "pod-goal" | "pod-agent-tasks" | "clarp-goal" | "clarp-agent-tasks"
    );
    // Where a file goes is typed, and never piped.
    let saves = org && argv.get(2).is_some_and(|verb| verb == "download");
    if saves || (!org && !goal) {
        return Ok(argv);
    }
    let mut dashes = argv.iter().enumerate().filter(|(_, arg)| *arg == "-");
    let Some((at, _)) = dashes.next() else {
        return Ok(argv);
    };
    if dashes.next().is_some() {
        return Err("only one argument may be - (read from standard input)".to_string());
    }
    argv[at] = read().map_err(|why| format!("cannot read standard input: {why}"))?;
    Ok(argv)
}

/// How long a wait for a card's answer asks again a Host that does not answer: a release
/// restarts the Host, and it is away for seconds.
pub(super) const RESTART_GRACE: Duration = Duration::from_secs(120);

/// How long a wait for a card's answer, or for what happens in an organization, lasts by its own
/// `--timeout` (without one 600 seconds, as the Host reads it, and for as long as it runs): such
/// a wait only reads, and every ask carries the time it began ([`crate::artifact_tool`]), so
/// asking it again changes nothing. `None` for every other call, which is never asked again: a
/// ring, for one, lives in the Host's memory, and asked again after a restart it would be refused
/// as a call already made, or placed once more.
pub(super) fn wait_ends(name: &str, argv: &[String]) -> Option<Duration> {
    let words: Vec<&str> = argv.iter().take(2).map(String::as_str).collect();
    let mut seconds = match (name, words.as_slice()) {
        ("pod-agent-artifacts" | "clarp-agent-artifacts", ["wait", ..]) => 600,
        ("pod-admin" | "clarp-admin", ["org", "watch"]) => u64::MAX,
        _ => return None,
    };
    let mut args = argv.iter();
    while let Some(arg) = args.next() {
        let given = match arg.strip_prefix("--timeout=") {
            Some(value) => Some(value),
            None if arg == "--timeout" => args.next().map(String::as_str),
            None => None,
        };
        if let Some(value) = given.and_then(|value| value.trim().parse::<u64>().ok()) {
            seconds = value.max(1);
        }
    }
    Some(Duration::from_secs(seconds))
}

/// Whether a call the Host did not answer is asked again: a wait for a card's answer that has
/// time left of its own, while the Host has been away for less than [`RESTART_GRACE`].
pub(super) fn asks_again(
    wait_limit: Option<Duration>,
    waited: Duration,
    away_for: Duration,
) -> bool {
    wait_limit.is_some_and(|limit| waited < limit) && away_for < RESTART_GRACE
}
