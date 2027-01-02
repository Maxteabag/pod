use serde_json::json;

use super::*;

/// A program in the place of the owner's tool.
fn tool(dir: &std::path::Path, name: &str, body: &str, renews: bool) -> Desk {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    Desk::new(path.to_str().unwrap(), renews)
}

#[tokio::test]
async fn a_tool_whose_file_is_still_open_for_writing_is_started_once_it_is_free() {
    let dir = std::env::temp_dir().join(format!("clarp-seats-busy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let busy = tool(&dir, "busy", "printf '{}'", false);
    // Held open for writing, as by a process forked while the file was written: it cannot
    // be started until that lets go of it.
    let held = std::fs::OpenOptions::new()
        .write(true)
        .open(dir.join("busy"))
        .unwrap();
    let lets_go = std::thread::spawn(move || {
        std::thread::sleep(BUSY_APART * 3);
        drop(held);
    });
    assert_eq!(busy.asking((&["tui"], 20)).await, Ok(json!({})));
    lets_go.join().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn an_asking_of_the_tool_is_read_to_its_end_or_ended_at_its_time() {
    let dir = std::env::temp_dir().join(format!("clarp-seats-tool-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // What it prints is read; it is given what it is asked, and told to renew no login
    // unless this Host keeps the logins.
    let says =
        r#"printf '{"asked": "%s %s", "renew": "%s"}' "$1" "$2" "${HOTSEAT_NO_REFRESH:-yes}""#;
    let reads = tool(&dir, "reads", says, false);
    let said = reads.asking((&["tui", "--snapshot"], 20)).await;
    assert_eq!(said, Ok(json!({ "asked": "tui --snapshot", "renew": "1" })));
    let keeps = tool(&dir, "keeps", says, true);
    let said = keeps.asking((&["list", "--json"], 20)).await;
    assert_eq!(said, Ok(json!({ "asked": "list --json", "renew": "yes" })));
    // One that ends badly, one that prints what cannot be read, one that is not there, and
    // a Host that was told none.
    let bad = tool(&dir, "bad", "printf '{}'\nexit 3", false);
    assert_eq!(bad.asking((&["tui"], 20)).await, Err(Failed::DidNotRun));
    let odd = tool(&dir, "odd", "echo Reading account quotas", false);
    assert_eq!(odd.asking((&["tui"], 20)).await, Err(Failed::NotReadable));
    let absent = Desk::new(dir.join("absent").to_str().unwrap(), false);
    assert_eq!(absent.asking((&["tui"], 20)).await, Err(Failed::DidNotRun));
    assert!(absent.told());
    let untold = Desk::new("", false);
    assert_eq!(untold.asking((&["tui"], 20)).await, Err(Failed::DidNotRun));
    assert!(!untold.told());
    // No more than the most is read of what it prints: what is cut off there is no answer.
    let prints = |bytes: u32| {
        format!(r#"printf '{{"a": "'; head -c {bytes} /dev/zero | tr '\0' a; printf '"}}'"#)
    };
    let much = tool(&dir, "much", &prints(9_000_000), false);
    assert!(much.asking((&["tui"], 20)).await.is_err());
    let enough = tool(&dir, "enough", &prints(7_000_000), false);
    assert!(enough.asking((&["tui"], 20)).await.is_ok());
    // One that takes too long is ended, with what it started: what that would have left
    // behind a little later is not there.
    let left = dir.join("left-behind");
    let lingers = format!(
        "(sleep 2; echo late > {}) &\nwait\nprintf '{{}}'",
        left.display()
    );
    let slow = tool(&dir, "slow", &lingers, false);
    let began = std::time::Instant::now();
    assert_eq!(slow.asking((&["tui"], 1)).await, Err(Failed::TookTooLong));
    assert!(
        began.elapsed() < Duration::from_millis(1_900),
        "it was waited for to its end"
    );
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert!(!left.exists(), "what it started went on");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn slow_codex_commits_before_a_second_reader_and_during_a_host_stop() {
    let dir = std::env::temp_dir().join(format!("pod-read-stop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let desk = tool(
        &dir,
        "slow-codex",
        r#"
        cd "$(dirname "$0")"
        mkdir active || { touch overlap; exit 3; }
        echo "$1" >> calls
        sleep 0.2
        touch saved
        rmdir active
        echo '{}'
    "#,
        true,
    );
    assert!(reading_seconds() > 120);
    let (first, second) = tokio::join!(
        desk.asking(desk::DESK_ASKED),
        desk.command(&["codex", "--json"], reading_seconds(), None, false)
    );
    assert!(first.is_ok() && second.is_ok());
    assert!(!dir.join("overlap").exists());
    std::fs::remove_file(dir.join("saved")).unwrap();
    let stop = async {
        while !dir.join("active").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        desk.stop();
        desk.drain().await;
        assert!(dir.join("saved").exists());
    };
    let (before, ()) = tokio::join!(desk.asking(desk::LIST_ASKED), stop);
    assert!(before.is_ok());
    assert!(desk.asking(desk::DESK_ASKED).await.is_err());
    assert!(
        desk.command(&["switch", "other"], 5, None, false)
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("calls"))
            .unwrap()
            .lines()
            .count(),
        3
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_timeout_signals_the_tool_and_waits_for_its_writeback() {
    let dir = std::env::temp_dir().join(format!("pod-read-term-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let desk = tool(
        &dir,
        "slow-codex",
        r#"
        cd "$(dirname "$0")"
        trap 'sleep 0.1; touch saved; exit 0' TERM
        sleep 30 & wait
    "#,
        true,
    );
    assert_eq!(
        desk.command(&["codex"], 1, None, false).await,
        Err(Failed::TookTooLong)
    );
    assert!(dir.join("saved").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn only_a_scope_that_never_started_the_tool_allows_a_direct_retry() {
    let desk = Desk::new("/unused", false);
    let run = |script: &str| {
        let mut scope = crate::child::asynchronous("/bin/sh");
        scope.args(["-c", script]);
        scope
    };
    let args = &["codex-account", "switch", "fixture"];
    for command in [
        run("exit 1"),
        crate::child::asynchronous("/missing/pod-systemd-run"),
    ] {
        assert!(
            desk.attempt(command, args, 5, None, true, true)
                .await
                .is_none()
        );
    }
    // No stdout from a real switch except the scope acknowledgement:
    // an error may be after activation and must never repeat the switch.
    let failed = run(r"printf '\000'; exit 1");
    assert_eq!(
        desk.attempt(failed, args, 5, None, true, true).await,
        Some(Err(Failed::DidNotRun))
    );
    let success = run(r"printf '\000'; exit 0");
    assert_eq!(
        desk.attempt(success, args, 5, None, true, true).await,
        Some(Ok(json!(true)))
    );
}

#[tokio::test]
async fn an_idle_host_does_not_wait_for_a_pending_login_lock_at_shutdown() {
    let desk = Desk::new("/unused", false);
    let _waiting = desk.credential_command.lock().await;
    desk.stop();
    tokio::time::timeout(Duration::from_secs(1), desk.drain())
        .await
        .unwrap();
}

#[test]
fn unreadable_desk_disables_spending_even_after_a_regular_desk_write() {
    for kept in [read_desk(true, None), read_desk(false, Some(b"not a desk"))] {
        assert!(kept.reset_ledger_unreadable);
        let mut written = kept;
        written
            .last_switch
            .insert("codex".into(), json!({"to":"second"}));
        let Ok(data) = serde_json::to_vec(&written) else {
            panic!("could not serialize desk")
        };
        let again = read_desk(false, Some(&data));
        assert!(again.reset_ledger_unreadable);
        assert_eq!(again.last_switch["codex"]["to"], "second");
    }
    assert!(!read_desk(false, None).reset_ledger_unreadable);
}

#[test]
fn a_restart_neither_cuts_short_nor_extends_the_reset_pause() {
    let mut kept = read_desk(true, None);
    let week = 7 * 24 * 60 * 60 * 1000;
    assert!(kept.update_reset_pause(10).is_some());
    let data = serde_json::to_vec(&kept).unwrap();
    let mut again = read_desk(false, Some(&data));
    assert!(again.update_reset_pause(10 + week - 1).is_none());
    assert!(again.reset_ledger_unreadable);
    assert!(again.update_reset_pause(10 + week).is_some());
    assert!(!again.reset_ledger_unreadable);
    assert!(again.update_reset_pause(11 + week).is_none());
}
