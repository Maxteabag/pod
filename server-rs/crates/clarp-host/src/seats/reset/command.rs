//! The legacy request can spend. Never send one as a capability probe.
//! Modern wrappers opt in with a marker. The new request omits "models"
//! so both old adapters reject it if the installation changes mid-call.
use super::*;
use tokio::io::AsyncReadExt as _;

pub(super) async fn modern(command: &[String]) -> bool {
    const MARK: &[u8] = b"#!/bin/sh\n# pod-reset-v1\n";
    let Some(path) = command.first().and_then(|s| clarp_child::which(s)) else {
        return false;
    };
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return false;
    };
    let mut prefix = [0; MARK.len()];
    file.read_exact(&mut prefix).await.is_ok() && prefix == MARK
}

fn request(attempt: &Attempt, op: &str) -> Value {
    json!({"pod_reset":1,"op":op,"attempt_id":attempt.id,"account":attempt.account,
        "demand":attempt.models,"windows":attempt.windows})
}

pub(super) async fn prepare(command: &[String], attempt: &Attempt) -> Option<String> {
    let Some((ran, reply)) = ask(command, request(attempt, "prepare")).await else {
        eprintln!("clarp-host: banked reset preparation did not start");
        return None;
    };
    if !ran || reply["attempt_id"] != attempt.id || reply["status"] != "eligible" {
        let why = reply["status"]
            .as_str()
            .filter(|status| {
                matches!(
                    *status,
                    "no_eligible_grant"
                        | "busy"
                        | "cooldown"
                        | "not_applicable"
                        | "unverified"
                        | "no_owned_reset_accounts"
                )
            })
            .unwrap_or("missing or invalid reply");
        eprintln!("clarp-host: banked reset preparation declined ({why})");
        return None;
    }
    let name = reply["account"].as_str()?;
    attempt.windows.contains_key(name).then(|| name.to_owned())
}

pub(super) async fn run(command: &[String], attempt: &Attempt, checking: bool) -> Option<Receipt> {
    let saved = attempt.account.as_ref().map_or_else(
        || attempt.windows.keys().cloned().collect::<Vec<_>>(),
        |a| vec![a.clone()],
    );
    let request = if attempt.account.is_some() {
        request(attempt, if checking { "reconcile" } else { "redeem" })
    } else if checking {
        json!({"models":attempt.models,"reconcile_only":true})
    } else {
        json!({"models":attempt.models})
    };
    let (ran, reply) = ask(command, request).await?;
    if let Some(account) = &attempt.account {
        if reply["attempt_id"] != attempt.id
            || (reply["account"].is_string() && reply["account"] != *account)
        {
            return Some(banked_reset::receipt(false, "", &saved, checking));
        }
        if checking && ran && reply["status"] == "not_spent" && reply["account"] == *account {
            return Some(Receipt {
                status: "not_spent".into(),
                ..Receipt::default()
            });
        }
    }
    Some(banked_reset::receipt(
        ran,
        &reply.to_string(),
        &saved,
        checking,
    ))
}

// None means it never started. From spawn onwards, a missing answer
// carries no evidence that the request failed to reach the service.
pub(super) async fn ask(command: &[String], request: Value) -> Option<(bool, Value)> {
    let (program, args) = command.split_first()?;
    let mut child = clarp_child::prepared(program, Some(KEEPS));
    child.args(args);
    {
        use std::os::unix::process::CommandExt as _;
        child.process_group(0);
    }
    let mut child = tokio::process::Command::from(child);
    child
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut process = match child.spawn() {
        Ok(process) => process,
        Err(why) => {
            eprintln!("clarp-host: banked reset command {program:?} failed to spawn: {why}");
            return None;
        }
    };
    if let Some(mut stdin) = process.stdin.take()
        && let Err(why) = stdin.write_all(request.to_string().as_bytes()).await
    {
        eprintln!("clarp-host: banked reset command {program:?} stdin write failed: {why}");
    }
    let pid = process.id();
    let finished = tokio::time::timeout(
        Duration::from_secs(banked_reset::TIMEOUT_SECONDS),
        process.wait_with_output(),
    )
    .await;
    match finished {
        Ok(Ok(output)) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr = stderr.trim();
            if !stderr.is_empty() {
                let snippet: String = stderr.chars().take(2000).collect();
                eprintln!(
                    "clarp-host: banked reset command {program:?} (exit {:?}) stderr: {snippet}",
                    output.status.code()
                );
            }
            Some((
                output.status.success(),
                serde_json::from_slice(&output.stdout).unwrap_or(Value::Null),
            ))
        }
        Ok(Err(why)) => {
            eprintln!("clarp-host: banked reset command {program:?} wait failed: {why}");
            Some((false, Value::Null))
        }
        Err(_) => {
            eprintln!(
                "clarp-host: banked reset command {program:?} timed out after {}s",
                banked_reset::TIMEOUT_SECONDS
            );
            // Whatever it started goes with it.
            if let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()) {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(pid),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
            Some((false, Value::Null))
        }
    }
}
