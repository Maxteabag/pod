//! A bootstrap token supplied by a deployment must never be echoed back.
use org_core::{get_meta_conn, random_token_hex, sha256_hex, Db};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn configured_bootstrap_is_accepted_without_echoing_it() {
    for flag in [true, false] {
        let root = std::env::temp_dir().join(format!("org-init-{}", random_token_hex(12)));
        std::fs::create_dir(&root).unwrap();
        let value = random_token_hex(32);
        let mut app = Command::new(env!("CARGO_BIN_EXE_pod-org-host"));
        // Binding now precedes initialization. Use a private ephemeral listener,
        // then inspect the committed value independently of console output.
        app.env_clear()
            .arg("serve")
            .arg("--data")
            .arg(&root)
            .args(["--listen", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if flag {
            app.args(["--bootstrap-token", &value]);
        } else {
            app.env("POD_ORG_BOOTSTRAP_TOKEN", &value);
        }
        let mut child = app.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (started, wait) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut output = String::new();
            for line in BufReader::new(stdout).lines() {
                let line = line.unwrap();
                if line.starts_with("pod-org-host listening on ") {
                    let _ = started.send(());
                }
                output.push_str(&line);
            }
            output
        });
        let ready = wait.recv_timeout(Duration::from_secs(20)).is_ok();
        if child.try_wait().unwrap().is_none() {
            child.kill().unwrap();
        }
        let out = child.wait_with_output().unwrap();
        let hash = Db::open(&root.join("org.db"))
            .unwrap()
            .with_conn(|conn| get_meta_conn(conn, "bootstrap_token_hash"))
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert!(ready, "the private Org server failed to initialize");
        assert!(hash.as_deref() == Some(sha256_hex(value.as_bytes()).as_str()));
        assert!(
            !reader.join().unwrap().contains(&value),
            "credential in stdout"
        );
        assert!(
            !String::from_utf8_lossy(&out.stderr).contains(&value),
            "credential in stderr"
        );
    }
}
