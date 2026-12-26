//! An agent's Muse lane leaves when its `muse serve` ends, also while a request waits for it.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use clarp_shim::muse_lane::{Claim, Request, key};
use serde_json::{Value, json};

struct Lane {
    root: PathBuf,
    child: Child,
}

impl Drop for Lane {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_lane_whose_muse_ends_while_a_request_waits_leaves_and_takes_no_further_turn() {
    let fake = r#"#!/bin/sh
set -eu
read -r init
printf '%s\n' '{"id":1,"result":{}}'
read -r initialized
read -r resume
case "$resume" in (*'"method":"session/resume"'*) ;; (*) exit 1 ;; esac
printf '%s\n' '{"id":2,"result":{"session":{"sessionId":"s1"}}}'
read -r approval
printf '%s\n' '{"id":3,"result":{}}'
read -r turn
case "$turn" in (*'"method":"turn/start"'*) ;; (*) exit 1 ;; esac
exit 3
"#;
    let root = std::env::temp_dir().join(format!("clarp-muse-died-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir(&root).unwrap();
    let program = root.join("muse");
    fs::write(&program, fake).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let options = root.join("options.json");
    // No idle time: only the end of its Muse makes this lane leave.
    fs::write(
        &options,
        json!({key::SESSION: "s1", key::CWD: root}).to_string(),
    )
    .unwrap();
    let socket = root.join("lane.sock");
    let child = Command::new(env!("CARGO_BIN_EXE_clarp-shim"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&root)
        .arg("muse-lane")
        .arg(&socket)
        .arg(&program)
        .arg(&options)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lane = Lane { root, child };
    let mut ready = String::new();
    BufReader::new(lane.child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");

    let mut stream = UnixStream::connect(&socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let prompt = Request::Prompt {
        claim: Claim {
            turn: 3,
            attempt: 1,
            spool: lane.root.join("turn.jsonl"),
            socket: lane.root.join("turn.sock"),
        },
        text: "hello".into(),
        model: None,
        effort: None,
        token: None,
    };
    serde_json::to_writer(&mut stream, &prompt).unwrap();
    stream.write_all(b"\n").unwrap();
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).unwrap();
    let refused: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(refused["ok"], false, "{refused}");

    let until = Instant::now() + Duration::from_secs(10);
    while lane.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < until, "the lane stayed with no Muse");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!socket.exists());
}
