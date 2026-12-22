//! Real lock holders signal readiness after exec and wait for stdin to close.
#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn lock(dir: &Path, flags: &[&str]) -> Command {
    let mut command = clarp_sealed::command(
        env!("CARGO_BIN_EXE_clarp-shim"),
        clarp_sealed::sealed(&clarp_sealed::runner(), dir, &[], &[]),
    );
    command
        .env("PATH", dir.join("absent"))
        .arg("lock")
        .args(flags)
        .arg("--no-fork")
        .arg(dir.join("guard"));
    command
}

fn holder(dir: &Path, mode: &str) -> Child {
    std::fs::create_dir_all(dir).unwrap();
    let mut child = lock(dir, &[mode, "--nonblock"])
        .args(["/bin/sh", "-c", "echo $$; read -r line || exit 0"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pid = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut pid)
        .unwrap();
    assert_eq!(pid.trim(), child.id().to_string());
    child
}

fn probe(dir: &Path, flags: &[&str], success: bool) {
    let output = lock(dir, flags)
        .args(["/bin/sh", "-c", "echo ran"])
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{output:?}");
    assert_eq!(output.stdout == b"ran\n", success);
    if !success {
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("guard"),
            "{output:?}"
        );
    }
}

#[test]
fn exclusive_survives_exec_without_flock_on_path() {
    let dir = std::env::temp_dir().join(format!("shim-exclusive-{}", std::process::id()));
    let mut child = holder(&dir, "--exclusive");
    probe(&dir, &["--exclusive", "--nonblock"], false);
    probe(&dir, &["--shared", "--nonblock"], false);
    assert!(child.wait().unwrap().success());
    probe(&dir, &["--exclusive", "--nonblock"], true);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_holders_exclude_writers_until_both_exit() {
    let dir = std::env::temp_dir().join(format!("shim-shared-{}", std::process::id()));
    let mut first = holder(&dir, "--shared");
    let mut second = holder(&dir, "--shared");
    probe(&dir, &["--exclusive", "--nonblock"], false);
    assert!(first.wait().unwrap().success());
    probe(&dir, &["--exclusive", "--nonblock"], false);
    assert!(second.wait().unwrap().success());
    probe(&dir, &["--exclusive", "--nonblock"], true);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn bounded_wait_times_out_or_acquires_after_release() {
    let dir = std::env::temp_dir().join(format!("shim-timeout-{}", std::process::id()));
    let mut child = holder(&dir, "--exclusive");
    let flags = ["--exclusive", "--timeout", "1"];
    let start = Instant::now();
    probe(&dir, &flags, false);
    assert!(start.elapsed() >= Duration::from_secs(1));
    let mut waiter = lock(&dir, &flags).arg("/bin/true").spawn().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(waiter.try_wait().unwrap().is_none());
    assert!(child.wait().unwrap().success());
    assert!(waiter.wait().unwrap().success());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn locked_tool_keeps_its_assigned_session_and_input() {
    let dir = std::env::temp_dir().join(format!("shim-context-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut child = lock(&dir, &["--exclusive", "--nonblock"])
        .env("CLARP_SESSION", "fixture")
        .args([
            "/bin/sh",
            "-c",
            r#"read -r input && printf '%s/%s' "$CLARP_SESSION" "$input""#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"first line\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"fixture/first line");
    std::fs::remove_dir_all(dir).unwrap();
}
