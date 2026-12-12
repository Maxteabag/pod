//! A decision held for the desk or refused before delivery can outlive
//! the Host. No user text, device token or authorization grant is stored.

use super::{Dispatch, ESCALATE_AFTER, Job, Order, Pusher, Requested, Works, retry, waits};
use crate::edge::App;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Serialize, Deserialize)]
pub(crate) struct Reminder {
    pub(crate) agent_id: String,
    pub(crate) issued: crate::fleet::chat_cursor::Stamp,
    decision_id: String,
    revision: i64,
    pub(crate) due_ms: i64,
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
            issued: crate::fleet::chat_cursor::Stamp::current(asked.order),
            decision_id: asked.decision_id.clone(),
            revision: asked.revision,
            due_ms: now.saturating_add(i64::try_from(wait.as_millis()).unwrap_or(i64::MAX)),
            escalated: asked.escalated || target.is_none(),
            target,
        }
    }

    fn current(self, works: &Works, order: Order) -> Option<Dispatch> {
        let now = works.clock.now_ms();
        let directory = works.fleet.directory();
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
        asked.order = order;
        asked.escalated = self.escalated;
        let job = Job::Request(asked);
        Some(match self.target {
            None => Dispatch::First(job),
            Some(ticket) => Dispatch::Again(job, ticket),
        })
    }
}

impl Pusher {
    /// Persist a desk hold before acknowledging the question to the caller.
    pub(crate) async fn offer_decision(&self, app: &App, asked: Requested) {
        let directory = app.fleet.directory();
        let now = app.clock.now_ms();
        let at_desk = app
            .desks
            .lock()
            .is_ok_and(|d| d.active(now, &|id| directory.can_receive(id)));
        if at_desk
            && directory
                .push
                .active()
                .any(|row| directory.can_receive(&row.principal))
        {
            let reminder = Reminder::new(&asked, now, ESCALATE_AFTER, None);
            match app.fleet.defer_decision(reminder, asked.order).await {
                Ok(()) => return,
                Err(why) => app.fleet.unkept("push-reminder", &why.0),
            }
        }
        self.requested(asked);
    }

    pub(crate) fn arm(
        &self,
        runtime: &tokio::runtime::Handle,
        key: String,
        due_ms: i64,
        now_ms: i64,
        opening: Option<crate::agent::AgentHandle>,
    ) -> tokio::task::AbortHandle {
        let tx = self.tx.clone();
        let delay =
            Duration::from_millis(u64::try_from(due_ms.saturating_sub(now_ms)).unwrap_or(0));
        runtime
            .spawn(async move {
                tokio::time::sleep(delay).await;
                if let Some(agent) = opening {
                    // An archived agent starts with empty books after a restart.
                    // Hydrate only a due reminder through a read-only actor request.
                    // Neither restore the chat nor claim the timer before it opens.
                    if agent.is_dormant() && agent.books_if_loaded().is_none() {
                        let _ = agent.shown().await;
                    }
                    agent.opened().await;
                }
                let _ = tx.send(Dispatch::Due(key));
            })
            .abort_handle()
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
