//! Switching has one queue per provider. Wait for the machine's login lock before
//! reading the active account, so a queued request sees the preceding switch.
use super::*;
use clarp_kernel::seat_switch;

/// A reset can refill the account already in use. Publish its durable
/// receipt both after commit and when the ledger is read, before a fresh
/// quota check can retire the hold. No login change is implied.
pub(super) fn refills(app: &App, tool: &str, kept: &Kept) {
    if tool == "codex"
        && let Some(ledger) = kept.resets.get(tool)
        && !ledger.holds.is_empty()
        && let Some(pool) = app.pools.iter().find(|p| p.tool() == tool)
    {
        pool.refills(ledger);
    }
}

pub(super) fn unavailable(tool: &str, alias: &str) -> resume::Answer {
    (
        503,
        json!({"ok":false,"error":"hotseat_unavailable","provider":tool,"alias":alias,
    "message":"Hotseat could not say which account is in use. Nothing was switched."}),
    )
}
pub(super) async fn manual(app: &App, tool: String, alias: String) -> resume::Answer {
    if !app.seats.told() {
        return unavailable(&tool, &alias);
    }
    let (owner, provider, target) = (app.clone(), tool.clone(), alias.clone());
    let task = tokio::spawn(async move {
        let answer = perform(&owner, &provider, &target, None).await;
        if answer.1["switched"] == true {
            owner.seats.wake();
            let reader = owner.clone();
            tokio::spawn(async move {
                reader.seats.read(&reader, true).await;
            });
        }
        answer
    });
    match tokio::time::timeout(Duration::from_secs(30), task).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => (
            500,
            json!({"ok":false,"error":"switch_error","provider":tool,"alias":alias}),
        ),
        Err(_) => {
            let state = app.seats.state.lock().await;
            let message = match state.running.get(&tool) {
                Some(current) if current["alias"] != alias => {
                    "Waiting for the previous account switch to finish."
                }
                Some(current) if current["waiting_for"] == "login" => {
                    "Waiting for work using this account to finish."
                }
                Some(current) if current["waiting_for"] == "hotseat" => {
                    "Waiting for Hotseat to finish checking accounts."
                }
                _ => "The switch is still running. The desk shows how it ended.",
            };
            (
                202,
                json!({"ok":true,"switched":false,"pending":true,"reason":"switch_in_progress","provider":tool,"alias":alias,
            "message":message}),
            )
        }
    }
}

async fn waiting(desk: &Desk, tool: &str, record: &Value, reason: Option<&str>) {
    let mut status = record.clone();
    if let Some(reason) = reason {
        status["waiting_for"] = json!(reason);
    }
    desk.state.lock().await.running.insert(tool.into(), status);
}

// Queue once per provider. Wait in the FIFO command queue without holding
// the login, and in the OS lock queue without holding the command. At either
// wakeup only *try* the other lock. The active account is read under both.
async fn reserve<'a>(
    desk: &'a Desk,
    pool: &crate::pool::Service,
    manual: bool,
    record: &Value,
) -> Result<(tokio::sync::MutexGuard<'a, ()>, std::fs::File), std::io::ErrorKind> {
    use std::io::ErrorKind;
    let mut file = pool.switch_file().await.ok_or(ErrorKind::Other)?;
    loop {
        if manual {
            waiting(desk, pool.tool(), record, Some("hotseat")).await;
        }
        let command = desk.credential_command.lock().await;
        match file.try_lock() {
            Ok(()) => return Ok((command, file)),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.kind()),
            Err(std::fs::TryLockError::WouldBlock) => drop(command),
        }
        if manual {
            waiting(desk, pool.tool(), record, Some("login")).await;
        }
        file = tokio::task::spawn_blocking(move || file.lock().map(|()| file))
            .await
            .map_err(|_| ErrorKind::Other)?
            .map_err(|e| e.kind())?;
        if let Ok(command) = desk.credential_command.try_lock() {
            return Ok((command, file));
        }
        file.unlock().map_err(|e| e.kind())?;
    }
}

pub(super) async fn perform(
    app: &App,
    tool: &str,
    target: &str,
    expected: Option<(&str, &str, &Value)>,
) -> resume::Answer {
    let Some(pool) = app.pools.iter().find(|p| p.tool() == tool) else {
        return unavailable(tool, target);
    };
    let desk = &app.seats;
    let queue = &desk.switches[usize::from(tool == "codex")];
    let busy = || (409, json!({"reason":"login_busy"}));
    let _serial = if expected.is_some() {
        let Ok(guard) = queue.try_lock() else {
            return (409, json!({"reason":"switch_pending"}));
        };
        guard
    } else {
        queue.lock().await
    };
    let now = app.clock.now_ms();
    let mut record = json!({"provider":tool,"alias":target,"requested_at":now,"finished_at":null,"state":"running","from":null});
    let mut stop = desk.stopping.subscribe();
    let reservation = tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => Err(std::io::ErrorKind::Interrupted),
        // A scheduled switch can wait for a gap in back-to-back turns.
        // Keep ten seconds of the claim's three-minute allowance in reserve.
        () = tokio::time::sleep(Duration::from_secs(170)), if expected.is_some() => return busy(),
        result = reserve(desk, pool, expected.is_none(), &record) => result,
    };
    let (command, lock) = match reservation {
        Ok((guard, file)) => (Some(guard), Some(file)),
        Err(std::io::ErrorKind::WouldBlock) if expected.is_some() => return busy(),
        Err(_) => (None, None),
    };
    if expected.is_none() {
        waiting(desk, tool, &record, None).await;
    }
    let active_args: &[&str] = if tool == "claude" {
        &["list", "--json"]
    } else {
        &["codex", "--no-quota", "--json"]
    };
    let active = match &lock {
        // A queued switch can have waited behind an explicit disable.
        Some(_) if !desk.selected() => Err(Failed::DidNotRun),
        Some(file) => desk
            .run_command(active_args, reading_seconds(), Some(file), false)
            .await
            .map(|v| {
                seat_switch::parse(tool, &v)
                    .into_iter()
                    .find(|s| s.active)
                    .map(|s| s.alias)
            }),
        None => Err(Failed::DidNotRun),
    };
    let (state, answer) = match active {
        Err(_) => ("unavailable", unavailable(tool, target)),
        Ok(from) => {
            record["from"] = json!(from);
            if expected.is_none() {
                waiting(desk, tool, &record, None).await;
            }
            if let Some((was, run, last)) = expected {
                let mut state = desk.state.lock().await;
                let same = state
                    .kept(app)
                    .await
                    .is_some_and(|kept| kept.last_switch.get(tool).unwrap_or(&Value::Null) == last);
                drop(state);
                if !same || from.as_deref() != Some(was) || !automatic::current(app, run).await {
                    return (409, json!({"reason":"superseded"}));
                }
            }
            if from.as_deref() == Some(target) {
                let alias = clarp_kernel::seats::display_alias(&json!(target));
                (
                    "already_active",
                    (
                        200,
                        json!({"ok":true,"switched":false,"reason":"already_active","from":from,"provider":tool,"alias":target,
                    "message":format!("{alias} is already the account in use.")}),
                    ),
                )
            } else {
                let args: &[&str] = if tool == "claude" {
                    &["switch", target, "--yes", "--json"]
                } else {
                    &["codex-account", "switch", target]
                };
                let confirmed = desk
                    .run_command(args, reading_seconds(), lock.as_ref(), tool == "codex")
                    .await
                    .is_ok_and(|v| {
                        if tool == "codex" {
                            v == true
                        } else {
                            clarp_kernel::python::truthy(&v["switched"])
                        }
                    });
                if confirmed {
                    (
                        "switched",
                        (
                            200,
                            json!({"ok":true,"switched":true,"from":from,"provider":tool,"alias":target}),
                        ),
                    )
                } else {
                    (
                        "failed",
                        (
                            409,
                            json!({"ok":false,"error":"switch_failed","from":from,"provider":tool,"alias":target,"message":"Hotseat did not confirm the switch."}),
                        ),
                    )
                }
            }
        }
    };
    if state == "switched" && tool == "codex" && !pool.has_selector() {
        // Publish the new target before any queued reading can answer.
        pool.switched_to(target);
    }
    drop(command);
    let at = app.clock.now_ms();
    record["state"] = json!(state);
    record["finished_at"] = json!(at);
    let mut held = desk.state.lock().await;
    held.running.remove(tool);
    if let Some(kept) = held.kept(app).await {
        if state == "switched" {
            kept.last_switch.insert(
                tool.into(),
                json!({"from":record["from"],"to":target,"at":at}),
            );
            kept.desk.mark_active(tool, target);
            kept.seats.mark_active(tool, target);
        }
        if expected.is_none() {
            kept.switches.insert(tool.into(), record);
        }
        if let Ok(bytes) = serde_json::to_vec(kept) {
            app.fleet.keep_said(KIND, KEPT.into(), Some(bytes)).await;
        }
    }
    drop(held);
    drop(lock);
    if state == "switched" {
        // Another account, and another seat beside it.
        crate::quota::look_again(app).await;
    }
    if state == "switched"
        && ((tool == "codex" && pool.has_selector()) || (tool != "codex" && expected.is_none()))
    {
        pool.available(true, |_| true);
    }
    answer
}
