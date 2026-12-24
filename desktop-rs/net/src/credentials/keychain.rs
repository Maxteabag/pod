//! Device tokens in the macOS login Keychain: a generic password per Host,
//! service `com.maxteabag.Clarp`, account the Host URL. Through
//! `/usr/bin/security`, so the item's access list names that tool rather
//! than this ad-hoc signed binary, whose identity changes with every
//! build: an updated app still reads its token without a Keychain prompt.
//! The token goes over stdin (`security -i`), never on a command line. A
//! locked Keychain fails ("User interaction is not allowed") rather than
//! prompting.

use std::borrow::Cow;
#[cfg(target_os = "macos")]
use std::io::Write;
#[cfg(target_os = "macos")]
use std::process::{Command, Output, Stdio};
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

use super::APPLICATION;

#[cfg(target_os = "macos")]
const SECURITY: &str = "/usr/bin/security";
/// `errSecItemNotFound`, as `security`'s exit status.
#[cfg(target_os = "macos")]
const NOT_FOUND: i32 = 44;
/// A Keychain that wants its password puts up a dialog and `security`
/// waits on it, unseen from SSH: give up rather than hang.
#[cfg(target_os = "macos")]
const PATIENCE: Duration = Duration::from_secs(20);

#[cfg(target_os = "macos")]
fn failure(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if stderr.is_empty() { format!("{SECURITY} exited with {}", output.status) } else { format!("Keychain: {stderr}") }
}

/// Runs `security` with `input` on stdin, killing it after `PATIENCE`.
/// Its output is a line or two, well within a pipe's buffer.
#[cfg(target_os = "macos")]
fn run(arguments: &[&str], input: Option<&str>) -> Result<Output, String> {
    let mut child = Command::new(SECURITY)
        .args(arguments)
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{SECURITY}: {error}"))?;
    if let Some(input) = input {
        // Dropped after writing: EOF ends `security -i`.
        let written = child.stdin.take().ok_or("the Keychain tool takes no input")?.write_all(input.as_bytes());
        if let Err(error) = written {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{SECURITY}: {error}"));
        }
    }
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().map_err(|error| format!("{SECURITY}: {error}")),
            Ok(None) if started.elapsed() < PATIENCE => std::thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let killed = child.kill().and_then(|()| child.wait().map(drop));
                let note = killed.err().map(|error| format!(" (and could not be stopped: {error})")).unwrap_or_default();
                return Err(format!("the Keychain did not answer in {} s; it may be locked and waiting for its password in a dialog on the Mac's screen{note}", PATIENCE.as_secs()));
            }
            Err(error) => return Err(format!("{SECURITY}: {error}")),
        }
    }
}

#[cfg(target_os = "macos")]
fn find(server_url: &str) -> Result<Option<String>, String> {
    let output = run(&["find-generic-password", "-s", APPLICATION, "-a", server_url, "-w"], None)?;
    match output.status.code() {
        Some(0) => Ok(Some(decode(&String::from_utf8_lossy(&output.stdout)).into_owned())),
        Some(NOT_FOUND) => Ok(None),
        _ => Err(failure(&output)),
    }
}

#[cfg(target_os = "macos")]
fn add(server_url: &str, token: &str) -> Result<(), String> {
    let command = store_command(server_url, token)?;
    let output = run(&["-i"], Some(&command))?;
    // Interactive mode reports a failed command on stderr but exits 0:
    // the token counts as stored only once it reads back.
    match find(server_url) {
        Ok(Some(stored)) if stored == token => Ok(()),
        Ok(_) => Err(if output.stderr.is_empty() { "The Keychain did not keep the device token".into() } else { failure(&output) }),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "macos")]
fn delete(server_url: &str) -> Result<(), String> {
    let output = run(&["delete-generic-password", "-s", APPLICATION, "-a", server_url], None)?;
    match output.status.code() {
        Some(0) | Some(NOT_FOUND) => Ok(()),
        _ => Err(failure(&output)),
    }
}

#[cfg(target_os = "macos")]
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|error| format!("Keychain call failed: {error}"))?
}

/// The stored token for `server_url`, or an empty string when there is none
/// or the Keychain cannot be read.
#[cfg(target_os = "macos")]
pub async fn lookup(server_url: &str) -> String {
    let server = server_url.to_owned();
    match blocking(move || find(&server)).await {
        Ok(token) => token.unwrap_or_default(),
        Err(error) => {
            eprintln!("credentials: lookup for {server_url} failed: {error}");
            String::new()
        }
    }
}

/// Stores (replacing) the token for `server_url`.
#[cfg(target_os = "macos")]
pub async fn store(server_url: &str, token: &str) -> Result<(), String> {
    let (server, token) = (server_url.to_owned(), token.to_owned());
    blocking(move || add(&server, &token)).await
}

/// Deletes the token for `server_url`; succeeds when there was none.
#[cfg(target_os = "macos")]
pub async fn remove(server_url: &str) -> Result<(), String> {
    let server = server_url.to_owned();
    blocking(move || delete(&server)).await
}

const ENCODED: &str = "clarp:b64:v1:";
// security's interactive reader reserves a byte of its 4096-byte buffer
// for a terminator. Reject a long line before it can run a truncated write.
const COMMAND_LIMIT: usize = 4095;

fn plain_word(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\'' | b'\\'))
}

fn encode(value: &str) -> Cow<'_, str> {
    if plain_word(value) && !value.starts_with(ENCODED) {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(format!("{ENCODED}{}", URL_SAFE_NO_PAD.encode(value)))
    }
}

fn decode(output: &str) -> Cow<'_, str> {
    // security -w appends one newline after the value.
    let raw = output.strip_suffix('\n').unwrap_or(output);
    // A prefix alone does not mean the item was encoded by Clarp.
    // Only unwrap payloads that the writer would put in an envelope.
    if let Some(encoded) = raw.strip_prefix(ENCODED)
        && let Ok(bytes) = URL_SAFE_NO_PAD.decode(encoded)
        && let Ok(value) = String::from_utf8(bytes)
        && (!plain_word(&value) || value.starts_with(ENCODED))
    {
        return Cow::Owned(value);
    }
    Cow::Borrowed(raw)
}

fn store_command(account: &str, value: &str) -> Result<String, String> {
    if !plain_word(account) {
        return Err("The Host URL has characters the Keychain tool cannot take".into());
    }
    let value = encode(value);
    let command = format!("add-generic-password -U -s {APPLICATION} -a {account} -w {value}\n");
    if command.len() > COMMAND_LIMIT {
        return Err("The credential is too long for the Keychain tool's interactive input".into());
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNT: &str = "org-session:https://org.example.test";

    #[test]
    fn the_interactive_command_round_trips_json_and_utf8() {
        let json = r#"{"access_token":"access ticket","refresh_token":"tøken\"🔑"}"#;
        for value in [json, " leading\t 雪\0\n ", "", "-flag", "clarp:b64:v1:literal"] {
            let command = store_command(ACCOUNT, value).unwrap();
            assert_eq!(command.lines().count(), 1);
            let word = command.split_ascii_whitespace().last().unwrap();
            assert!(plain_word(word));
            assert!(word.starts_with(ENCODED));
            assert_eq!(decode(&format!("{word}\n")), value);
        }
    }

    #[test]
    fn existing_raw_credentials_read_back_unchanged() {
        let plain = "cld_AbC-123_x";
        assert_eq!(encode(plain), plain);
        for value in [plain, " { \"access_token\": \"old token\" }\n", "clarp:b64:v1:YWJj", "clarp:b64:v1:!"] {
            assert_eq!(decode(&format!("{value}\n")), value);
        }
    }

    #[test]
    fn unsafe_accounts_and_truncated_commands_are_rejected_before_writing() {
        for account in ["", "-x", "a b", "a\nadd-generic-password", "a\"b", "a'b", "a\\b"] {
            assert!(store_command(account, "token").is_err(), "{account:?}");
        }
        assert!(store_command(ACCOUNT, &"x".repeat(COMMAND_LIMIT)).is_err());
    }
}
