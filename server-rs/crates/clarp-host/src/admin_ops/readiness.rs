//! What `pod-admin doctor` says of whether agents can work on this Host, beside its plumbing:
//! each agent CLI (installed, a version the Host runs, signed in) with the exact command that
//! puts it right, and, on Linux, whether the Host keeps running after its user logs out.

use std::path::Path;
use std::time::{Duration, Instant};

use clarp_kernel::tool_setup;
use serde_json::{Value, json};

/// The CLIs `doctor` reports on, in the order it lists them.
const BACKENDS: [&str; 5] = ["claude", "codex", "opencode", "agy-acp", "grok"];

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
        .and_then(|setup| setup.sign_in)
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
        "opencode" => {
            if !said.as_deref().is_none_or(tool_setup::opencode_supported) {
                found.state = "unsupported";
                found.fix = install;
            }
        }
        "claude" | "codex" => {
            if !signed_in(id, &path, home) {
                found.state = "signed_out";
                found.fix = format!("{sign_in} (or tap Sign in in the app)");
            }
        }
        _ => found.state = "unverified",
    }
    found
}

/// Whether Claude Code or Codex is signed in: its login file says so, or, where there is none,
/// the tool itself does (`claude auth status`, `codex login status`).
fn signed_in(id: &str, program: &Path, home: &Path) -> bool {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        });
    if let Some(file) = crate::logins::files(home).get(id) {
        let (present, expires) = crate::logins::credential(id, file);
        if present && (expires == 0 || expires > now_ms) {
            return true;
        }
    }
    let args: &[&str] = if id == "claude" {
        &["auth", "status"]
    } else {
        &["login", "status"]
    };
    let Some((well, said)) = run(program, args, Duration::from_secs(10)) else {
        return false;
    };
    if id == "claude" {
        serde_json::from_str::<Value>(&said)
            .ok()
            .and_then(|status| status["loggedIn"].as_bool())
            .unwrap_or(false)
    } else {
        well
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
}
