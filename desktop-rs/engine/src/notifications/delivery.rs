//! Resolve incoming alerts against the roster and read state before displaying a popup.

use super::*;

impl Engine {
    pub(crate) fn notification_event(&mut self, event: &Object) {
        let mut incoming = Incoming::parse(event);
        if (self.accepts_cursor_events() && !self.notification_host_matches(event))
            || self.defer_notification(event, &incoming)
            || !self.accepts_row_event(&incoming.session, event)
        {
            return;
        }
        if self.accepts_cursor_events()
            && (self.has_chat_cursors() || event.contains_key("chat_cursor"))
            && (!incoming.decision_id.is_empty()
                || matches!(
                    incoming.event.as_str(),
                    "job_done" | "helper_report" | "account" | "call"
                ))
        {
            incoming.unread = Some(false);
        }
        if self.notification_host_matches(event) {
            incoming.host = self.notification_host().to_owned();
        }
        if (!self.notifications.offered && !self.has_chat_cursors()) || incoming.host.is_empty() {
            incoming.order = None;
        }
        let session = incoming.session.clone();
        let owned = self.has_chat_cursors()
            || (self.accepts_cursor_events()
                && (event.contains_key("chat_cursor") || !incoming.decision_id.is_empty()));
        if let Some(order) = &mut incoming.order {
            if !owned {
                order.agent_id.clear();
            }
            let scope = (
                incoming.host.clone(),
                session.clone(),
                order.epoch.clone(),
                order.agent_id.clone(),
            );
            if self
                .notifications
                .boundaries
                .get(&scope)
                .is_some_and(|end| order.position <= *end)
            {
                return;
            }
        }
        let cursor = if incoming.unread == Some(true) && incoming.decision_id.is_empty() {
            self.merge_chat_cursor(event)
        } else {
            None
        };
        if cursor == Some(true) {
            return;
        }
        let selected = session == self.selected;
        if cursor.is_none() && !selected && incoming.unread != Some(false) && !session.is_empty()
            && self.chat_cursor_unread(&session).is_none()
            && !self.roster.find(&session).is_some_and(|a| a.quiet || (self.has_chat_cursors() && (a.muted || a.role == "helper")))
        {
            let key = UnreadSource {
                host: incoming.host.clone(),
                // Legacy read boundaries still use the session, but its
                // local badge must not move with a recycled name.
                agent_id: if incoming.agent_id.is_empty() {
                    self.roster.find(&session).map(|a| a.agent_id.clone()).unwrap_or_default()
                } else {
                    incoming.agent_id.clone()
                },
                decision: incoming.decision_id.clone(),
                epoch: incoming.order.as_ref().map(|o| o.epoch.clone()),
            };
            let position = incoming.order.as_ref().map(|o| o.position);
            let entries = self.notifications.unread.entry(session.clone()).or_default();
            let changed = match entries.get_mut(&key) {
                Some(latest) => {
                    let next = (*latest).max(position);
                    let moved = next != *latest;
                    *latest = next;
                    moved
                }
                None => {
                    entries.insert(key, position);
                    true
                }
            };
            if changed {
                self.save_notification_reads();
            }
            self.mutate_roster(|r| r.apply_notification_event(event));
        }
        let quiet = self.roster.find(&session).is_some_and(|a| a.quiet);
        if event.get("type").and_then(Value::as_str) == Some("chat-unread") || !incoming.alerts(quiet) || (selected && !self.notifications.offered) {
            return;
        }
        if !incoming.decision_id.is_empty() && !incoming.host.is_empty() {
            if !self.remember_decision(&session, &incoming.decision_id) {
                return;
            }
            // The terminal Updates response can even predate the SSE replay.
            if !incoming.artifact_id.is_empty()
                && self.updates.artifacts().iter().any(|item| {
                    item.get("artifact_id").and_then(Value::as_str)
                        == Some(incoming.artifact_id.as_str())
                        && item.get("decision").is_some_and(|card| {
                            card.get("decision_id").and_then(Value::as_str)
                                == Some(incoming.decision_id.as_str())
                                && card
                                    .get("status")
                                    .and_then(Value::as_str)
                                    .is_some_and(|status| !status.is_empty() && status != "pending")
                        })
                })
            {
                return;
            }
        }
        // Cursor-bearing replies already have a persisted per-agent
        // position. The legacy id alone can repeat in the same millisecond.
        if cursor.is_none() && !self.notifications.recent.first_time(&incoming.notification_id) {
            return;
        }
        // Words are made here, as the popup is shown: in the app's language now.
        let title = [incoming.title_text(), incoming.persona.clone()].into_iter().find(|t| !t.is_empty()).unwrap_or_else(|| session.clone());
        let mut body = incoming
            .body_text()
            .or_else(|| event.get("preview_parts").and_then(Value::as_object).and_then(clarp_core::chat_preview::line))
            .unwrap_or_else(|| clarp_core::decision_receipt::preview_line(&incoming.preview));
        // An approval's answers in the card's own words, where Updates lists it.
        if incoming.response_type == "approval" {
            let listed = self.attention_items().iter().filter_map(Value::as_object).find(|i| json::string(i, "decision_id") == incoming.decision_id).cloned();
            for choice in incoming.options.iter_mut() {
                let said = listed.as_ref().map(|i| json::string(i, if choice.id == "accepted" { "yes_label" } else { "no_label" })).unwrap_or_default();
                if !said.is_empty() && (choice.label == notify_events::text("notify.action.yes") || choice.label == notify_events::text("notify.action.no")) {
                    choice.label = said;
                }
            }
        }
        // A failed turn says what its card says, in the app's language.
        if let Some(failure) = &incoming.failure {
            let now = chrono::Utc::now().timestamp_millis();
            let sentence = failure.turn_error(&incoming.message_id, &body).sentence_in(clarp_core::turn_error_text::app_language(), now);
            if !sentence.is_empty() {
                body = sentence;
            }
        }
        if body.is_empty() {
            let key = format!("notify.body.{}", incoming.event);
            let words = notify_events::text(&key);
            body = if words == key { notify_events::text("notify.body.done") } else { words };
        }
        // Reusing a session name does not replace the mounted transcript.
        // Until the replacement's log lands its first alert still matters.
        let selected = selected
            && (!self.has_chat_cursors()
                || incoming.agent_id.is_empty()
                || self
                    .transcript_identity(&session)
                    .is_some_and(|(_, owner, _)| owner == incoming.agent_id));
        let popup = Popup {
            title,
            body,
            session,
            notification: incoming,
            selected,
        };
        if popup.notification.failure.is_some() {
            let failures = &mut self.notifications.failures;
            failures.push(popup.clone());
            let extra = failures.len().saturating_sub(QUESTIONS_KEPT);
            failures.drain(..extra);
        }
        if !popup.notification.decision_id.is_empty() {
            self.notifications.last_question.insert(
                popup.session.clone(),
                popup.notification.decision_id.clone(),
            );
            let questions = &mut self.notifications.questions;
            questions.retain(|q| q.session != popup.session || q.notification.host != popup.notification.host || q.notification.decision_id != popup.notification.decision_id);
            questions.push(popup.clone());
            let extra = questions.len().saturating_sub(QUESTIONS_KEPT);
            for expired in questions.drain(..extra) {
                if self.notifications.last_question.get(&expired.session)
                    == Some(&expired.notification.decision_id)
                {
                    self.notifications.last_question.remove(&expired.session);
                }
            }
        } else {
            self.notifications.last_question.remove(&popup.session);
        }
        self.changes.push(Change::Notification(popup));
    }
}
