//! One-shot agent prompts. The schedule runner owns one dispatcher. A wake
//! that races a read stays pending in Notify, including during a peer send.
//! Only the validated identity is kept, never a turn or installation token.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::messaging::{deliver, parse_delay};
use crate::artifact_tool::Parsed;
use crate::edge::App;
use crate::tools::{ToolAnswer, ToolCall};

const KIND: &str = "delayed-prompt";
pub(crate) const KEPT: &[crate::kept::Kind] = &[crate::kept::Kind::book(
    KIND,
    crate::kept::Key::Plain,
    crate::kept::fits::<Pending>,
)];

#[derive(Serialize, Deserialize)]
struct Pending {
    due_ms: i64,
    options: BTreeMap<String, String>,
    target: Option<String>,
    sender: Option<String>,
    turn: Option<(String, u64)>,
    #[serde(default)]
    peer_started: bool,
}

fn deadline(now: i64, delay: &str) -> Result<i64, String> {
    let seconds = parse_delay(delay)?;
    let due = seconds
        .checked_mul(1000)
        .filter(|milliseconds| *milliseconds >= 0)
        .and_then(|milliseconds| now.checked_add(milliseconds))
        .ok_or("delay is out of range")?;
    jiff::Timestamp::from_millisecond(due).map_err(|e| e.to_string())?;
    Ok(due)
}

pub(super) async fn schedule(app: &App, parsed: &Parsed, token: Option<&str>) -> ToolAnswer {
    let delay = parsed.option("--delay").unwrap_or_default();
    let to = parsed.option("--to").unwrap_or_default();
    let due_ms = match deadline(app.clock.now_ms(), delay) {
        Ok(due) => due,
        Err(why) => return ToolAnswer::said(1, why),
    };
    let peer = parsed.option("--server").is_some_and(|s| !s.is_empty());
    let target = if peer {
        None
    } else if let Some(member) = app.member(to.trim()) {
        Some(member.record.agent_id.clone())
    } else {
        return ToolAnswer::said(4, "Cannot schedule prompt for an unknown agent");
    };
    let turn = match crate::coordination::token_of(app, token).await {
        Ok(turn) => turn,
        Err(why) => return ToolAnswer::said(1, why.message()),
    };
    let sender = parsed
        .option("--from")
        .and_then(|name| app.anyone(name.trim()))
        .map(|member| member.record.agent_id.clone());
    let mut options = parsed.options.clone();
    options.remove("--delay");
    let pending = Pending {
        due_ms,
        options,
        sender,
        target,
        turn,
        peer_started: false,
    };
    let key = format!("clarp-admin-{}", crate::ids::hex(16));
    if !pending.keep(app, &key).await {
        return ToolAnswer::said(1, "The Host could not save the delayed prompt");
    }
    app.schedules.prompt_wake.notify_one();
    ToolAnswer::printed(0, format!("scheduled prompt to {to} after {delay}"))
}

impl Pending {
    async fn keep(&self, app: &App, key: &str) -> bool {
        let Ok(bytes) = serde_json::to_vec(self) else {
            return false;
        };
        if let Err(why) = app.fleet.keep(KIND, key.to_owned(), Some(bytes)).await {
            app.fleet.unkept(KIND, &why.0);
            return false;
        }
        true
    }

    async fn send(mut self, app: &App, key: &str) -> Result<ToolAnswer, &'static str> {
        let mut call = ToolCall::default();
        if let Some((id, turn)) = &self.turn {
            let session =
                crate::coordination::session_of(app, id).ok_or("sender no longer exists")?;
            let token = app
                .turns
                .token(id, *turn)
                .ok_or("sender identity unavailable")?;
            if self.target.is_none()
                && app
                    .lockdown
                    .blocked_cross_agent_bypass(app.clock.now_ms(), &session, None)
                    .is_some()
            {
                return Err("peer send blocked by Lockdown");
            }
            call.env
                .insert(crate::turn_identity::TURN_ENV.to_owned(), token);
        }
        if let Some(id) = &self.target {
            let session =
                crate::coordination::session_of(app, id).ok_or("recipient no longer exists")?;
            self.options.insert("--to".into(), session);
        }
        if let Some(id) = &self.sender {
            let session =
                crate::coordination::session_of(app, id).ok_or("sender no longer exists")?;
            self.options.insert("--from".into(), session);
        } else if self
            .options
            .get("--from")
            .is_some_and(|name| app.anyone(name.trim()).is_some())
        {
            return Err("sender identity has changed");
        }
        let mut parsed = Parsed {
            options: self.options,
            ..Default::default()
        };
        if !parsed.options.contains_key("--from") && !parsed.options.contains_key("--server") {
            parsed.flags.insert("--scheduled-prompt".into());
        }
        Ok(deliver(app, &call, &parsed, false, key.to_owned(), self.target).await)
    }
}

/// A local delayed message committed together with its janitor's notebook.
pub(crate) async fn send_local(
    app: &App,
    key: &str,
    target: &crate::fleet::AgentRecord,
    text: String,
) -> bool {
    let pending = Pending {
        due_ms: app.clock.now_ms(),
        options: BTreeMap::from([
            ("--to".into(), target.session.clone()),
            ("--text".into(), text),
        ]),
        target: Some(target.agent_id.clone()),
        sender: None,
        turn: None,
        peer_started: false,
    };
    pending
        .send(app, key)
        .await
        .is_ok_and(|answer| answer.exit == 0)
}

async fn due(app: &App) -> Result<Option<i64>, ()> {
    let rows = app
        .fleet
        .kept_all(KIND)
        .await
        .map_err(|why| app.fleet.unread(KIND, &why.0))?;
    let mut next = None;
    let mut ready = Vec::new();
    for (key, bytes) in rows {
        let Ok(pending) = serde_json::from_slice::<Pending>(&bytes) else {
            app.fleet.unread(KIND, "invalid delayed prompt");
            continue;
        };
        if pending.due_ms > app.clock.now_ms() {
            next = Some(pending.due_ms.min(next.unwrap_or(i64::MAX)));
        } else {
            ready.push((key, pending));
        }
    }
    ready.sort_by_key(|(_, p)| p.due_ms);
    let mut retry = false;
    for (key, mut pending) in ready {
        // A local replay uses the very same client message ID. For an older peer,
        // a crash after the POST may be indistinguishable from a lost answer.
        let result = if pending.peer_started {
            Err("peer delivery unconfirmed after restart")
        } else {
            if pending.target.is_none() {
                pending.peer_started = true;
                if !pending.keep(app, &key).await {
                    retry = true;
                    continue;
                }
            }
            pending.send(app, &key).await
        };
        match result {
            Ok(answer) if answer.exit == 0 => {}
            Ok(answer) if answer.exit == 1 => {
                retry = true;
                continue;
            }
            Ok(answer) => eprintln!(
                "clarp-host: delayed prompt {key} not confirmed (exit {})",
                answer.exit
            ),
            Err(why) => eprintln!("clarp-host: delayed prompt {key}: {why}"),
        }
        if let Err(why) = app.fleet.keep(KIND, key, None).await {
            app.fleet.unkept(KIND, &why.0);
            retry = true;
        }
    }
    match crate::features::plugins::worker::due(app).await {
        Ok(Some(at)) => next = Some(at.min(next.unwrap_or(i64::MAX))),
        Err(_) => retry = true,
        Ok(None) => {}
    }
    if retry { Err(()) } else { Ok(next) }
}

pub(crate) fn start(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        loop {
            let wake = app.schedules.prompt_wake.notified();
            let wait = match due(&app).await {
                Ok(None) => {
                    wake.await;
                    continue;
                }
                Ok(Some(at)) => {
                    // Revisit the wall clock after a suspend, as cron does.
                    let left = at.saturating_sub(app.clock.now_ms()).clamp(0, 60_000);
                    Duration::from_millis(left as u64)
                }
                Err(()) => Duration::from_millis(app.config.schedules_checked_every_ms.max(1)),
            };
            tokio::select! {
                () = wake => {}
                () = tokio::time::sleep(wait) => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_keep_their_utc_deadline_and_reject_overflow() {
        assert_eq!(deadline(123, "2m"), Ok(120123));
        assert_eq!(deadline(123, "0s"), Ok(123));
        assert!(deadline(i64::MAX, "1m").is_err());
        assert!(deadline(123, "-1s").is_err());
    }
}
