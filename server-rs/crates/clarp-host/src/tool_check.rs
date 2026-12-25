//! Whether an agent's CLI can be started, asked just before a turn starts it: a CLI that is
//! not on this computer, or is a version the Host cannot run (OpenCode 2.x), ends the turn at
//! once with what to install and how to sign in (`failures::TOOL_MISSING`), instead of the
//! launch being tried again for minutes. The CLI is looked for on the path the Host's
//! children get as it is now (`clarp_child::child_path`), so one installed after the Host
//! started counts at the next turn.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use clarp_kernel::{failures, tool_setup};

/// The words a turn of this backend ends with when its CLI cannot be started: `None` while it
/// can, and for a backend that starts no CLI a person installs (the gateway, the scripted one).
pub(crate) fn missing(backend: &str) -> Option<String> {
    let program = clarp_backend::program(backend)?;
    let Some(found) = clarp_child::which(&program) else {
        return Some(failures::tool_missing(backend, None));
    };
    if matches!(backend, "opencode" | "deepseek")
        && let Some(said) = version(&found)
        && !tool_setup::opencode_supported(&said)
    {
        let version = tool_setup::version_word(&said).unwrap_or(said.trim());
        return Some(failures::tool_missing(backend, Some(version)));
    }
    None
}

/// What one build of a program said of its version: the file's time and size, and the words.
type Said = (Option<SystemTime>, u64, Option<String>);

/// What a program said of its version (`PROGRAM --version`), asked once for each build of it:
/// kept while the file is the same one (its time and size), asked again once it changed.
/// `None` where it said nothing in time or could not be started.
pub(crate) fn version(program: &Path) -> Option<String> {
    static SAID: LazyLock<Mutex<HashMap<PathBuf, Said>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let meta = std::fs::metadata(program).ok()?;
    let stamp = (meta.modified().ok(), meta.len());
    if let Ok(said) = SAID.lock()
        && let Some((modified, len, version)) = said.get(program)
        && (*modified, *len) == stamp
    {
        return version.clone();
    }
    let version = ask_version(program, Duration::from_secs(10));
    if let Ok(mut said) = SAID.lock() {
        said.insert(program.to_owned(), (stamp.0, stamp.1, version.clone()));
    }
    version
}

fn ask_version(program: &Path, most: Duration) -> Option<String> {
    let mut child = crate::child::command(program)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < most => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut said = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut said).ok()?;
    let said = said.trim();
    (!said.is_empty()).then(|| said.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_backend_with_no_cli_of_its_own_is_never_missing() {
        assert_eq!(missing("scripted"), None);
        assert_eq!(missing("gateway"), None);
    }

    #[test]
    fn a_program_says_its_version_once_per_build() {
        let dir = std::env::temp_dir().join(format!("clarp-tool-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("opencode");
        std::fs::write(&program, "#!/bin/sh\necho 2.6.7\n").unwrap();
        let mut permissions = std::fs::metadata(&program).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&program, permissions).unwrap();
        let said = version(&program);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(said.as_deref(), Some("2.6.7"));
        assert!(!tool_setup::opencode_supported("2.6.7"));
    }
}
