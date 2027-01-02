//! What `pod-admin doctor` says of whether agents can work on this Host, beside its plumbing:
//! each agent CLI (installed, a version the Host runs, signed in) with the exact command that
//! puts it right, and, on Linux, whether the Host keeps running after its user logs out.

use std::path::Path;
use std::time::{Duration, Instant};

use clarp_kernel::tool_setup;
use serde_json::{Value, json};

pub(super) fn disk_status(path: &Path) -> Value {
    let mut value = json!({});
    if let Ok(stat) = nix::sys::statvfs::statvfs(path) {
        #[allow(clippy::useless_conversion)]
        let size = u64::from(stat.fragment_size());
        #[allow(clippy::useless_conversion)]
        if let (Some(available), Some(total)) = (
            u64::from(stat.blocks_available()).checked_mul(size),
            u64::from(stat.blocks()).checked_mul(size),
        ) {
            value["available_bytes"] = json!(available);
            value["total_bytes"] = json!(total);
        }
    }
    value
}

/// The CLIs `doctor` reports on, in the order it lists them.
const BACKENDS: [&str; 7] = [
    "claude", "codex", "opencode", "agy-acp", "grok", "deepseek", "muse",
];

/// One CLI as `doctor` found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Backend {
    pub id: &'static str,
    pub name: &'static str,
    pub path: Option<String>,
    pub version: Option<String>,
    /// `ready`, `not_installed`, `unsupported`, `signed_out` or `unverified` (installed, and
    /// its sign-in is one this Host cannot read: run the tool once to see).
    pub state: &'static str,
    /// What to run to put it right; empty while it is ready.
    pub fix: String,
}

impl Backend {
    pub(super) fn usable(&self) -> bool {
        self.state == "ready"
    }

    pub(super) fn json(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "path": self.path, "version": self.version,
            "state": self.state, "fix": self.fix,
        })
    }

    pub(super) fn line(&self) -> String {
        let (level, said) = match self.state {
            "ready" => (
                "OK   ",
                match &self.version {
                    Some(version) => format!("ready ({version})"),
                    None => "ready".to_string(),
                },
            ),
            "not_installed" => ("--   ", "not installed".to_string()),
            "unsupported" => (
                "FAIL ",
                format!(
                    "{} is not supported; Pod runs 1.x",
                    self.version.as_deref().unwrap_or("this version")
                ),
            ),
            "signed_out" => ("WARN ", "installed, not signed in".to_string()),
            _ => ("OK   ", "installed; sign in by running it once".to_string()),
        };
        if self.fix.is_empty() {
            format!("{level} {}: {said}", self.name)
        } else {
            format!("{level} {}: {said} · {}", self.name, self.fix)
        }
    }
}

/// Every CLI `doctor` reports on, as it is now. Asks Claude Code and Codex for their sign-in
/// where no login file says one is there (a login kept in the macOS keychain, or an API key).
pub(super) async fn backends(home: &Path) -> Vec<Backend> {
    let home = home.to_owned();
    let looks = BACKENDS.map(|id| {
        let home = home.clone();
        tokio::task::spawn_blocking(move || backend(id, &home))
    });
    let mut found = Vec::new();
    for look in looks {
        if let Ok(backend) = look.await {
            found.push(backend);
        }
    }
    found
}

fn backend(id: &'static str, home: &Path) -> Backend {
    let setup = tool_setup::setup(id);
    let name = setup.map_or(id, |setup| setup.name);
    let install = setup.map_or_else(String::new, |setup| format!("install: {}", setup.install));
    let sign_in = setup
        .and_then(|setup| setup.first_sign_in())
        .map(|command| format!("sign in: {command}"))
        .unwrap_or_default();
    let program = clarp_backend::program(id).unwrap_or_default();
    let Some(path) = clarp_child::which(&program) else {
        return Backend {
            id,
            name,
            path: None,
            version: None,
            state: "not_installed",
            fix: [install, sign_in]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(", then "),
        };
    };
    let said = crate::tool_check::version(&path);
    let version = said
        .as_deref()
        .and_then(tool_setup::version_word)
        .map(str::to_string);
    let mut found = Backend {
        id,
        name,
        path: Some(path.display().to_string()),
        version: version.clone(),
        state: "ready",
        fix: String::new(),
    };
    match id {
        "opencode" | "deepseek" => {
            if !said.as_deref().is_none_or(tool_setup::opencode_supported) {
                found.state = "unsupported";
                found.fix = install;
            } else if id == "deepseek" && !crate::logins::opencode::deepseek_ready(home) {
                found.state = "signed_out";
                found.fix = "Sign in to the DeepSeek provider in OpenCode.".to_owned();
            }
        }
        "claude" | "codex" => {
            if !signed_in(id, &path, home) {
                found.state = "signed_out";
                let command = setup.and_then(|setup| setup.sign_in).unwrap_or_default();
                let command = runnable(command, &path, home);
                found.fix = format!("sign in: {command} (or tap Sign in in the app)");
            }
        }
        _ => found.state = "unverified",
    }
    found
}

/// A tool's own command as the user can run it from any terminal: a program in a folder of the
/// user's, which their shell may not look in yet, is named by its whole path.
fn runnable(command: &str, program: &Path, home: &Path) -> String {
    match (command.split_once(' '), program.strip_prefix(home)) {
        (Some((_, rest)), Ok(under_home)) => format!("~/{} {rest}", under_home.display()),
        _ => command.to_string(),
    }
}

/// Whether some CLI can be expected to answer: one that is ready, or one that is installed and
/// keeps its sign-in where this Host cannot read it.
pub(super) fn some_can_work(backends: &[Backend]) -> bool {
    backends
        .iter()
        .any(|backend| backend.usable() || backend.state == "unverified")
}

/// The one thing to do next on a Host no agent works on yet. `None` once there is an agent and
/// a CLI that can answer it.
pub(super) fn next_step(backends: &[Backend], agents: usize) -> Option<String> {
    let first = |state: &str| backends.iter().find(|backend| backend.state == state);
    if let Some(backend) = first("ready").or_else(|| first("unverified")) {
        return (agents == 0).then(|| {
            format!(
                "Next: go to a project you trust and make your first agent: \
                 pod-admin agent create Atlas --backend {} --cwd \"$PWD\"",
                backend.id
            )
        });
    }
    let again = "Then run pod-admin doctor again.";
    if let Some(backend) = first("signed_out").or_else(|| first("unsupported")) {
        return Some(format!("Next: {} · {}. {again}", backend.name, backend.fix));
    }
    let free = tool_setup::setup("opencode")?;
    Some(format!(
        "Next: install one agent CLI above. Without an account, OpenCode has free models: {}   {again}",
        free.install
    ))
}

/// Whether Claude Code or Codex is signed in: its login file says so, or, where there is none,
/// the tool itself does (`claude auth status`, `codex login status`).
fn signed_in(id: &str, program: &Path, home: &Path) -> bool {
    local_login(id, program, home) == Some(true)
}

pub(crate) fn local_login(id: &str, program: &Path, home: &Path) -> Option<bool> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        });
    if let Some(file) = crate::logins::files(home).get(id) {
        let (present, expires) = crate::logins::credential(id, file);
        if (present && (expires == 0 || expires > now_ms))
            || (id == "claude" && crate::logins::renewable_claude(file, now_ms))
        {
            return Some(true);
        }
    }
    cli_login(id, program)
}

/// A failed read may be the first sign that a renewable login was revoked.
/// Ask the tool itself without consulting the credential file again.
pub(crate) fn cli_login(id: &str, program: &Path) -> Option<bool> {
    let args: &[&str] = if id == "claude" {
        &["auth", "status"]
    } else {
        &["login", "status"]
    };
    let (well, said) = run(program, args, Duration::from_secs(10))?;
    if id == "claude" {
        serde_json::from_str::<Value>(&said)
            .ok()
            .and_then(|status| status["loggedIn"].as_bool())
    } else {
        Some(well)
    }
}

/// Runs a program with these arguments and no input, for at most `most`: whether it ended
/// well, and what it printed. `None` where it could not be started or did not end in time.
fn run(program: &Path, args: &[&str], most: Duration) -> Option<(bool, String)> {
    let mut child = crate::child::command(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < most => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let mut said = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut said).ok()?;
    Some((status.success(), said))
}

/// Whether a systemd Host on Linux keeps running once its user logs out: `Some(false)` where
/// lingering is off, `None` where it does not apply (macOS, a Host not run by systemd) or
/// could not be read.
pub(super) fn lingers(launcher: &str) -> Option<bool> {
    if !cfg!(target_os = "linux") || launcher != "systemd" {
        return None;
    }
    let uid = nix::unistd::getuid().to_string();
    let (well, said) = run(
        Path::new("loginctl"),
        &["show-user", &uid, "--property=Linger", "--value"],
        Duration::from_secs(5),
    )?;
    if !well {
        return None;
    }
    match said.trim() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

/// The command that keeps the Host running after its user logs out.
pub(super) const LINGER_FIX: &str = "loginctl enable-linger \"$USER\"";

/// Turns lingering on for this user, where the system lets them without a password.
pub(super) fn linger_on() -> bool {
    let uid = nix::unistd::getuid().to_string();
    let args = ["enable-linger", "--no-ask-password", &uid];
    run(Path::new("loginctl"), &args, Duration::from_secs(5)).is_some_and(|(well, _)| well)
}

/// What `doctor` says while lingering is off; `tried`: `--fix` could not turn it on.
pub(super) fn linger_off(tried: bool) -> String {
    let user = std::env::var("USER").unwrap_or_else(|_| "<your user>".to_string());
    let administrator = format!("sudo loginctl enable-linger {user}");
    if tried {
        format!(
            "WARN  Linger: off, and this system does not let you turn it on. Agents stop when you \
             log out. Ask an administrator to run: {administrator}"
        )
    } else {
        format!(
            "WARN  Linger: off. Agents stop when you log out. Fix: {LINGER_FIX} (if that is \
             refused, ask an administrator to run: {administrator})"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(state: &'static str, fix: &str) -> Backend {
        Backend {
            id: "codex",
            name: "Codex",
            path: None,
            version: Some("0.180.0".to_string()),
            state,
            fix: fix.to_string(),
        }
    }

    #[test]
    fn each_state_says_what_to_run() {
        assert_eq!(found("ready", "").line(), "OK    Codex: ready (0.180.0)");
        assert_eq!(
            found("not_installed", "install: npm install -g @openai/codex").line(),
            "--    Codex: not installed · install: npm install -g @openai/codex"
        );
        assert_eq!(
            found("signed_out", "sign in: codex login --device-auth").line(),
            "WARN  Codex: installed, not signed in · sign in: codex login --device-auth"
        );
        assert!(found("ready", "").usable());
        assert!(!found("signed_out", "x").usable());
    }

    #[test]
    fn the_next_step_is_one_command_and_stops_once_an_agent_can_answer() {
        let next = |state, agents| next_step(&[found(state, "sign in: codex login")], agents);
        let none = next("not_installed", 0).unwrap_or_default();
        assert!(none.contains("opencode.ai/install"), "{none}");
        let out = next("signed_out", 1).unwrap_or_default();
        assert!(
            out.starts_with("Next: Codex · sign in: codex login."),
            "{out}"
        );
        let ready = next("ready", 0).unwrap_or_default();
        assert!(
            ready.contains("agent create Atlas --backend codex"),
            "{ready}"
        );
        assert_eq!(next("ready", 1), None);
        assert_eq!(next("unverified", 1), None);
    }

    #[test]
    fn a_cli_whose_sign_in_cannot_be_read_is_not_a_host_without_one() {
        assert!(some_can_work(&[found("unverified", "")]));
        assert!(!some_can_work(&[
            found("signed_out", ""),
            found("not_installed", "")
        ]));
    }

    #[test]
    fn a_sign_in_command_runs_from_any_terminal() {
        let home = Path::new("/home/ada");
        let said = |program: &str| runnable("codex login --device-auth", Path::new(program), home);
        assert_eq!(
            said("/home/ada/.npm-global/bin/codex"),
            "~/.npm-global/bin/codex login --device-auth"
        );
        assert_eq!(said("/usr/bin/codex"), "codex login --device-auth");
    }
}
