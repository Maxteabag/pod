//! A queued clear, decision, desk hold or confirmed refusal can outlive
//! the Host. No user text, device token or authorization grant is stored.

use super::{Dispatch, ESCALATE_AFTER, Job, Order, Pusher, Requested, Works, retry, waits};
use crate::edge::App;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Serialize, Deserialize)]
pub(crate) struct Reminder {
    pub(crate) agent_id: String,
    pub(crate) issued: crate::fleet::chat_cursor::Stamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) clear: Option<super::Read>,
    decision_id: String,
    revision: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<i64>,
    #[serde(default)]
    time_sensitive: bool,
    pub(crate) due_ms: i64,
    #[serde(skip)]
    claim_failures: u32,
    escalated: bool,
    target: Option<retry::Ticket>,
}

impl Reminder {
    pub(super) fn new(
        asked: &Requested,
        now: i64,
        wait: Duration,
        target: Option<retry::Ticket>,
    ) -> Self {
        Self {
            agent_id: asked.agent_id.clone(),
            issued: asked
                .issued
                .clone()
                .unwrap_or_else(|| crate::fleet::chat_cursor::Stamp::current(asked.order)),
            clear: None,
            decision_id: asked.decision_id.clone(),
            revision: asked.revision,
            expires_at: asked.expires_at,
            time_sensitive: asked.time_sensitive,
            due_ms: now.saturating_add(i64::try_from(wait.as_millis()).unwrap_or(i64::MAX)),
            claim_failures: 0,
            escalated: asked.escalated || target.is_none(),
            target,
        }
    }

    pub(crate) fn clears(
        directory: &crate::fleet::Directory,
        read: &super::Read,
        now: i64,
    ) -> Vec<Self> {
        directory
            .push
            .alert_routes()
            .filter(|row| row.platform == "ios" || row.provider == "fcm")
            .filter(|row| directory.can_receive(&row.principal))
            .map(|row| Self::clear_after(read, now, Duration::ZERO, retry::Ticket::new(row, 0)))
            .collect()
    }

    pub(super) fn clear_after(
        read: &super::Read,
        now: i64,
        wait: Duration,
        target: retry::Ticket,
    ) -> Self {
        Self {
            agent_id: read.agent_id.clone(),
            issued: crate::fleet::chat_cursor::Stamp::for_clear(read),
            clear: Some(read.clone()),
            decision_id: String::new(),
            revision: 0,
            expires_at: None,
            time_sensitive: false,
            due_ms: now.saturating_add(i64::try_from(wait.as_millis()).unwrap_or(i64::MAX)),
            claim_failures: 0,
            escalated: false,
            target: Some(target),
        }
    }

    /// A failed local delete made no network attempt. Keep the original
    /// recipient and provider backoff intact while the store recovers.
    pub(crate) fn retry_claim(&mut self, now: i64) {
        let delay = (1_000_i64 << self.claim_failures.min(6)).min(60_000);
        self.claim_failures = self.claim_failures.saturating_add(1);
        self.due_ms = now.saturating_add(delay);
    }

    fn current(self, works: &Works, order: Order) -> Option<Dispatch> {
        let now = works.clock.now_ms();
        let directory = works.fleet.directory();
        if let Some(read) = self.clear {
            // An accepted receipt still belongs to its original agent
            // after deletion. Never resolve this clear by session alone.
            let (_, original_session) = directory.shown_as(&self.agent_id)?;
            if read.agent_id != self.agent_id || original_session != read.session {
                return None;
            }
            return Some(Dispatch::Again(Job::Read(read), self.target?));
        }
        let member = directory.by_id(&self.agent_id)?;
        let view = member.agent.view();
        let artifact = view.books.artifacts.of_decision(&self.decision_id)?;
        let decision = artifact.decision.as_ref()?;
        if !waits(
            (&decision.status, decision.revision, decision.expires_at),
            self.revision,
            now,
        ) {
            return None;
        }
        let body = artifact.public(&member.record.persona, &view.books.goals, now);
        let (_, mut asked) = crate::library::decision_notice(&directory, &body, now)?;
        // In this process use the exact boundary the desktop saw on SSE.
        // On recovery, old and new process orders are incomparable.
        asked.order = self.issued.in_this_process().unwrap_or(order);
        // A read of a pre-restart reply can still cover this question
        // during a refusal. Keep the original order on any new timer.
        asked.issued = Some(self.issued);
        asked.escalated = self.escalated;
        let job = Job::Request(asked);
        Some(match self.target {
            None => Dispatch::First(job),
            Some(ticket) => Dispatch::Again(job, ticket),
        })
    }
}

impl Pusher {
    /// Keep the original recipients before acknowledging a withdrawal or
    /// answer. A blocked delivery must not strand the old question banner.
    pub(crate) async fn close_decision(&self, app: &App, read: super::Read) {
        let pending = Reminder::clears(&app.fleet.directory(), &read, app.clock.now_ms());
        if !pending.is_empty()
            && let Err(why) = app.fleet.defer_deliveries(pending, read.order).await
        {
            app.fleet.unkept("push-clear", &why.0);
            self.read(read);
            return;
        }
        self.observe_read(read);
    }

    /// Save each still-unattempted target before acknowledging the question.
    /// A blocked first phone must not make a later phone or question vanish
    /// on restart. No provider call is made on the request's thread.
    pub(crate) async fn offer_decision(&self, app: &App, mut asked: Requested) {
        let directory = app.fleet.directory();
        let now = app.clock.now_ms();
        let at_desk = app
            .desks
            .lock()
            .is_ok_and(|d| d.active(now, &|id| directory.can_receive(id)));
        let wait = if at_desk {
            ESCALATE_AFTER
        } else {
            Duration::ZERO
        };
        asked.escalated = at_desk;
        let pending: Vec<_> = directory
            .push
            .alert_routes()
            .filter(|row| directory.can_receive(&row.principal))
            .map(|row| Reminder::new(&asked, now, wait, Some(retry::Ticket::new(row, 0))))
            .collect();
        if pending.is_empty() {
            return;
        }
        if let Err(why) = app.fleet.defer_deliveries(pending, asked.order).await {
            app.fleet.unkept("push-reminder", &why.0);
            // Keep the ordinary in-memory fallback and its desk policy.
            asked.escalated = false;
            self.requested(asked);
        }
    }

    pub(crate) fn arm(
        &self,
        runtime: &tokio::runtime::Handle,
        key: String,
        reminder: &Reminder,
        now_ms: i64,
        opening: Option<crate::agent::AgentHandle>,
    ) -> Option<tokio::task::AbortHandle> {
        let due_ms = reminder.due_ms;
        let dispatch = if reminder.time_sensitive
            && reminder.expires_at.is_some()
            && reminder.target.is_some()
        {
            // A previous response can take longer than this card's entire
            // lifetime. The original desk hold and retry due time still apply.
            Dispatch::Expiring(key)
        } else if reminder.target.as_ref().is_some_and(retry::Ticket::android) {
            Dispatch::AndroidDue {
                key,
                agent_id: reminder.agent_id.clone(),
            }
        } else {
            Dispatch::Due(key)
        };
        if due_ms <= now_ms && opening.is_none() {
            // Preserve recipient order when queuing an immediate decision.
            let _ = self.tx.send(dispatch);
            return None;
        }
        let tx = self.tx.clone();
        let delay =
            Duration::from_millis(u64::try_from(due_ms.saturating_sub(now_ms)).unwrap_or(0));
        Some(
            runtime
                .spawn(async move {
                    tokio::time::sleep(delay).await;
                    if let Some(agent) = opening {
                        // The first due phone can start the archived worker
                        // while its view still holds the empty startup books.
                        // Every recipient must wait for the actual view.
                        // A queue read goes through the mailbox when the
                        // view is incomplete. It cannot use a startup glance.
                        if agent.books_if_loaded().is_none() {
                            let _ = agent.queue().await;
                        }
                    }
                    let _ = tx.send(dispatch);
                })
                .abort_handle(),
        )
    }
}

pub(super) fn claim(works: &Works, key: String) -> Option<Dispatch> {
    // Sample before claiming so a concurrent read can still cover the
    // new attempt. The fleet serializes cancellation and the claim.
    let order = super::observe_order(works.clock.as_ref());
    match works.runtime.block_on(works.fleet.take_reminder(key)) {
        Ok(Some(reminder)) => reminder.current(works, order),
        Ok(None) => None,
        Err(why) => {
            works.fleet.unkept("push-reminder", &why.0);
            None
        }
    }
}
