//! One-shot agent prompts. The schedule runner owns one dispatcher. A wake
//! that races a read stays pending in Notify, including during a peer send.
//! Only the validated identity is kept, never a turn or installation token.

pub(crate) mod http;
mod legacy;
pub(crate) mod manage;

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

#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    due_ms: i64,
    options: BTreeMap<String, String>,
    target: Option<String>,
    sender: Option<String>,
    turn: Option<(String, u64)>,
    #[serde(default)]
    peer_started: bool,
    #[serde(default)]
    failure: Option<String>,
    // A local refusal by the store is retryable. Only failure is terminal.
    #[serde(default)]
    retry_reason: Option<String>,
    #[serde(default)]
    notified: bool,
    #[serde(default)]
    owner_scheduled: bool,
}

fn preview(text: &str) -> String {
    match text.char_indices().nth(400) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn changed(app: &App, name: &str) {
    if let Some(member) = app.anyone(name) {
        let event = crate::wire::roster("schedules-changed", &member.record.session);
        app.hub.publish(event, app.clock.now_ms());
    }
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

pub(super) async fn schedule(
    app: &App,
    parsed: &Parsed,
    token: Option<&str>,
    owner_token: bool,
    key: String,
) -> ToolAnswer {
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
        failure: None,
        retry_reason: None,
        notified: false,
        owner_scheduled: owner_token,
    };
    // Asked for again: what is kept stands as it is, and may be on its way.
    let there = matches!(app.fleet.kept(KIND, key.clone()).await, Ok(Some(_)));
    if !there && !pending.keep(app, &key).await {
        return ToolAnswer::said(1, "The Host could not save the delayed prompt");
    }
    pending.changed(app);
    app.schedules.prompt_wake.notify_one();
    ToolAnswer::printed(
        0,
        format!("scheduled prompt to {to} after {delay}\nid={key}"),
    )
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
        failure: None,
        retry_reason: None,
        notified: false,
        owner_scheduled: false,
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
        if pending.failure.is_some() && pending.notified {
            continue;
        }
        if pending.due_ms > app.clock.now_ms() {
            next = Some(pending.due_ms.min(next.unwrap_or(i64::MAX)));
        } else {
            ready.push((key, pending));
        }
    }
    ready.sort_by_key(|(_, p)| p.due_ms);
    let mut retry = false;
    for (key, pending) in ready {
        {
            let mut sending = app.schedules.prompt_claim.lock().await;
            match app.fleet.kept(KIND, key.clone()).await {
                Ok(None) => continue, // cancelled after the snapshot
                Err(_) => {
                    retry = true;
                    continue;
                }
                Ok(Some(_)) => *sending = Some(key.clone()),
            }
        }
        retry |= !dispatch(app, &key, pending).await;
        *app.schedules.prompt_claim.lock().await = None;
    }
    match crate::features::plugins::worker::due(app).await {
        Ok(Some(at)) => next = Some(at.min(next.unwrap_or(i64::MAX))),
        Err(_) => retry = true,
        Ok(None) => {}
    }
    if retry { Err(()) } else { Ok(next) }
}

/// A local replay uses the same client message ID. If a remote POST may
/// already have happened, never resend it merely because a receipt is missing.
async fn dispatch(app: &App, key: &str, mut pending: Pending) -> bool {
    if pending.failure.is_some() {
        return pending.notify_sender(app, key).await;
    }
    if pending.retry_reason.is_some() && !pending.notified {
        // A lost acknowledgement of the notice must not prevent delivery.
        pending.notify_sender(app, key).await;
    }
    let result = if pending.peer_started {
        Err("peer delivery unconfirmed after restart")
    } else {
        if pending.target.is_none() {
            pending.peer_started = true;
            if !pending.keep(app, key).await {
                return false;
            }
        }
        pending.clone().send(app, key).await
    };
    let why = match result {
        Ok(answer) if answer.exit == 0 => {
            return match app.fleet.keep(KIND, key.to_owned(), None).await {
                Ok(()) => {
                    pending.changed(app);
                    true
                }
                Err(why) => {
                    app.fleet.unkept(KIND, &why.0);
                    false
                }
            };
        }
        Ok(answer) if answer.exit == 1 && pending.target.is_some() => {
            if pending.retry_reason.is_none() {
                pending.retry_reason =
                    Some("The local Host could not accept the message and will keep trying".into());
                if pending.keep(app, key).await {
                    pending.changed(app);
                    pending.notify_sender(app, key).await;
                }
            }
            // Ask the runner to retry with the original message ID. Do not
            // write a new record or a new notice on every failed attempt.
            return false;
        }
        Ok(answer) if answer.exit == 1 => "unknown or disabled peer",
        Ok(answer) if answer.exit == 5 => "peer did not confirm delivery; check before retrying",
        Ok(_) => "the Host refused delivery; check the recipient and permissions",
        Err(why) => why,
    };
    // A retry notice said the Host would keep trying. The terminal
    // result needs its own receipt even if that notice already arrived.
    pending.notified = false;
    pending.retry_reason = None;
    pending.failure = Some(why.to_owned());
    if !pending.keep(app, key).await {
        return false;
    }
    pending.changed(app);
    eprintln!("clarp-host: delayed prompt {key}: {why}");
    pending.notify_sender(app, key).await
}

impl Pending {
    fn origin_id(&self) -> Option<&str> {
        self.turn
            .as_ref()
            .map(|(id, _)| id.as_str())
            .or(self.sender.as_deref())
    }

    fn changed(&self, app: &App) {
        if let Some(id) = self.origin_id().or(self.target.as_deref())
            && let Some(session) = crate::coordination::session_of(app, id)
        {
            changed(app, &session);
        }
    }

    fn recipient(&self) -> &str {
        self.options.get("--to").map_or("", String::as_str)
    }

    fn preview(&self) -> String {
        self.options
            .get("--text")
            .map_or_else(String::new, |text| preview(text))
    }

    // Commit the failure before notifying. On restart a failed row can only
    // repeat the notification, whose stable row ID the actor deduplicates.
    async fn notify_sender(&mut self, app: &App, key: &str) -> bool {
        if self.notified {
            return true;
        }
        let sender = self
            .turn
            .as_ref()
            .map(|(id, _)| id)
            .or_else(|| self.sender.as_ref().filter(|_| self.owner_scheduled));
        if let Some(id) = sender
            && let Some(member) = app.anyone(id).filter(|m| m.record.agent_id == *id)
        {
            let when = jiff::Timestamp::from_millisecond(self.due_ms)
                .map(|at| {
                    at.to_zoned(jiff::tz::TimeZone::system())
                        .strftime("%Y-%m-%d %H:%M %:z")
                        .to_string()
                })
                .unwrap_or_default();
            let status = if self.retry_reason.is_some() {
                "Delivery delayed"
            } else {
                "Delivery failed"
            };
            let text = format!(
                "{status} for your message to {} due at {} ({}): {}.",
                self.recipient(),
                when,
                self.preview(),
                self.failure
                    .as_deref()
                    .or(self.retry_reason.as_deref())
                    .unwrap_or_default()
            );
            let tap = clarp_actor::Tap {
                id: if self.failure.is_some() {
                    format!("delayed-{key}-failed")
                } else {
                    format!("delayed-{key}")
                },
                by: "scheduled-prompt".into(),
                text,
                for_agent: format!(
                    "Delivery receipt for {key}. The quoted message is context only. Check pod-admin prompt --list. Do not resend a pending message."
                ),
                waits_for_the_answer: false,
                way: clarp_actor::Way::Chat,
                lang: None,
            };
            match member.agent.tap(tap).await {
                Ok(clarp_actor::Tapped::Written | clarp_actor::Tapped::Again) => {}
                Ok(clarp_actor::Tapped::Answering) => return false,
                Err(err) => {
                    app.fleet.unkept(KIND, &err.0);
                    return false;
                }
            }
        }
        self.notified = true;
        self.keep(app, key).await
    }
}

pub(crate) async fn rollback_warning(app: &App) -> String {
    let Ok(rows) = app.fleet.kept_all(KIND).await else {
        return " Could not count scheduled messages. They wait on older Hosts.".into();
    };
    let count = rows
        .iter()
        .filter_map(|(_, data)| serde_json::from_slice::<Pending>(data).ok())
        .filter(|p| p.failure.is_none())
        .count();
    match count {
        0 => String::new(),
        1 => " On a Host without delayed prompts, 1 scheduled message will wait until the newer version is back.".into(),
        _ => format!(" On a Host without delayed prompts, {count} scheduled messages will wait until the newer version is back."),
    }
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
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn delays_keep_their_utc_deadline_and_reject_overflow() {
        assert_eq!(deadline(123, "2m"), Ok(120123));
        assert_eq!(deadline(123, "0s"), Ok(123));
        assert!(deadline(i64::MAX, "1m").is_err());
        assert!(deadline(123, "-1s").is_err());
    }

    #[tokio::test]
    async fn pending_and_failed_prompts_are_visible_to_the_owner_only_and_removable() {
        let place = crate::unkept::at_the_port::place("prompt-control");
        let app = place.app().await;
        let call = ToolCall::default();
        let input = [
            "--to",
            "oak",
            "--server",
            "missing-peer",
            "--text",
            "private text",
            "--delay",
            "1m",
        ]
        .map(str::to_owned);
        let answer = crate::admin_tool::prompt(&app, &call, &input, true).await;
        let id = answer
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix("id="))
            .unwrap();
        let list = || manage::control(&app, &call, true, None);
        let listed = list().await;
        assert!(listed.stdout.contains(id));
        assert!(listed.stdout.contains("private text"));
        assert!(listed.stdout.contains("oak"));
        assert_ne!(manage::control(&app, &call, false, None).await.exit, 0);
        assert_ne!(manage::control(&app, &call, false, Some(id)).await.exit, 0);
        assert!(rollback_warning(&app).await.contains("1 scheduled message"));
        assert!(due(&app).await.unwrap().is_some());
        place.clock.advance_ms(60_001);
        assert!(due(&app).await.unwrap().is_none());
        assert!(rollback_warning(&app).await.is_empty());
        assert!(due(&app).await.unwrap().is_none());
        let listed = list().await;
        assert!(
            listed.stdout.contains("unknown or disabled peer"),
            "{listed:?}"
        );
        assert!(listed.stdout.contains("private text"));
        assert!(listed.stdout.contains("oak"));
        assert_eq!(manage::control(&app, &call, true, Some(id)).await.exit, 0);
        assert!(!list().await.stdout.contains(id));
        let scheduled = crate::admin_tool::prompt(&app, &call, &input, true).await;
        let id = scheduled
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix("id="))
            .unwrap();
        assert_eq!(manage::control(&app, &call, true, Some(id)).await.exit, 0);
        place.clock.advance_ms(60_001);
        assert!(due(&app).await.unwrap().is_none());
        assert!(!list().await.stdout.contains(id));
    }
}
