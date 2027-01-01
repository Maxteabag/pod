//! A queued clear, decision, desk hold or confirmed refusal can outlive
//! the Host. No user text, device token or authorization grant is stored.

use super::{Dispatch, Job, Order, Pusher, Requested, Works, attention_arbiter, retry, waits};
use crate::edge::App;
use clarp_kernel::devices::PushRow;
use serde::{Deserialize, Serialize};
use std::sync::mpsc;
use std::time::Duration;

/// What the arbiter has said so far about a question it kept off the phone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Held {
    /// How often it has stayed silent.
    pub(crate) silences: u32,
    /// The owner sat at the desk when it last did.
    pub(crate) at_desk: bool,
}

impl Held {
    /// Whether the arbiter has already kept the question silent after the first wait, at the
    /// desk where the owner still sits. Nothing it judged by has changed, so it is not asked
    /// again before the owner leaves.
    pub(super) fn settled(self, desk_active: bool) -> bool {
        self.silences > 1 && self.at_desk && desk_active
    }

    /// The same after one more silence.
    pub(super) fn silent(self, desk_active: bool) -> Self {
        Self {
            silences: self.silences.saturating_add(1),
            at_desk: desk_active,
        }
    }

    /// How long until the question is looked at again. At the desk that is every few minutes,
    /// to notice that the owner has left it.
    pub(super) fn wait(self) -> Duration {
        attention_arbiter::recheck_after(if self.at_desk { 1 } else { self.silences })
    }
}

#[derive(Clone, Serialize, Deserialize)]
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
    target: Option<retry::Ticket>,
    #[serde(default)]
    held: Held,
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
            target,
            held: asked.held,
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
            target: Some(target),
            held: Held::default(),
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
        if !decision.needs_attention(now)
            || !waits(
                (&decision.status, decision.revision, decision.expires_at),
                self.revision,
                now,
            )
        {
            return None;
        }
        let body = artifact.public(&member.record.persona, &view.books.goals, now);
        let by_name = decision.told_by_name();
        let by_name = by_name.as_ref();
        let (_, mut asked) = crate::library::decision_notice(&directory, &body, by_name, now)?;
        // In this process use the exact boundary the desktop saw on SSE.
        // On recovery, old and new process orders are incomparable.
        asked.order = self.issued.in_this_process().unwrap_or(order);
        // A read of a pre-restart reply can still cover this question
        // during a refusal. Keep the original order on any new timer.
        asked.issued = Some(self.issued);
        asked.held = self.held;
        let job = Job::Request(asked);
        Some(match self.target {
            None => Dispatch::First(job),
            Some(ticket) => Dispatch::Again(job, ticket),
        })
    }
}

impl Pusher {
    /// Save each still-unattempted target before acknowledging the question.
    /// A blocked first phone must not make a later phone or question vanish
    /// on restart. No provider call is made on the request's thread.
    pub(crate) async fn offer_decision(&self, app: &App, asked: Requested) {
        let directory = app.fleet.directory();
        let now = app.clock.now_ms();
        let pending: Vec<_> = directory
            .push
            .alert_routes()
            .filter(|row| directory.can_receive(&row.principal))
            .map(|row| {
                Reminder::new(
                    &asked,
                    now,
                    Duration::ZERO,
                    Some(retry::Ticket::new(row, 0)),
                )
            })
            .collect();
        if pending.is_empty() {
            return;
        }
        if let Err(why) = app.fleet.defer_deliveries(pending, asked.order).await {
            app.fleet.unkept("push-reminder", &why.0);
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

/// Whether a question can wait that long and still be open.
pub(super) fn outlasts(asked: &Requested, now: i64, wait: Duration) -> bool {
    let wait = i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
    asked
        .expires_at
        .is_none_or(|expires| expires > now.saturating_add(wait))
}

/// Keeps a question that was not sent to this phone, to be judged again after `held.wait()` if
/// the owner has neither answered it nor read its chat by then. It survives a restart.
pub(super) fn hold(
    works: &Works,
    jobs: &mpsc::Sender<Dispatch>,
    asked: &Requested,
    row: &PushRow,
    held: Held,
) {
    let asked = Requested {
        held,
        ..asked.clone()
    };
    let wait = held.wait();
    let ticket = retry::Ticket::new(row, 0);
    let reminder = Reminder::new(&asked, works.clock.now_ms(), wait, Some(ticket.clone()));
    let Err(why) = works
        .runtime
        .block_on(works.fleet.defer_delivery(reminder, asked.order))
    else {
        return;
    };
    works.fleet.unkept("push-reminder", &why.0);
    let jobs = jobs.clone();
    works.runtime.spawn(async move {
        tokio::time::sleep(wait).await;
        let _ = jobs.send(Dispatch::Again(Job::Request(asked), ticket));
    });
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_question_silenced_at_the_desk_is_judged_again_once_and_then_when_the_owner_leaves() {
        let first = Held::default().silent(true);
        assert!(
            !first.settled(true),
            "after three minutes it is judged again"
        );
        let second = first.silent(true);
        assert!(second.settled(true), "nothing has changed at the desk");
        assert!(!second.settled(false), "the owner has left the desk");
        assert_eq!(second.wait(), first.wait(), "the desk is watched all along");

        // Away from the desk each silence makes the next look come later.
        let away = second.silent(false);
        assert!(!away.settled(true) && !away.settled(false));
        assert!(away.wait() > second.wait());
        assert!(away.silent(false).wait() > away.wait());
    }

    #[test]
    fn a_question_is_held_only_while_it_would_still_be_open_afterwards() {
        let until = |expires_at| Requested {
            expires_at,
            ..Requested::default()
        };
        let wait = Duration::from_secs(180);
        assert!(outlasts(&until(None), 1_000, wait));
        assert!(outlasts(&until(Some(181_001)), 1_000, wait));
        assert!(!outlasts(&until(Some(181_000)), 1_000, wait));
    }

    #[test]
    fn a_reminder_keeps_what_the_arbiter_said_and_reads_one_from_before_it_did() {
        let asked = Requested {
            held: Held::default().silent(true),
            ..Requested::default()
        };
        let kept = Reminder::new(&asked, 0, Duration::ZERO, None);
        let mut stored = serde_json::to_value(&kept).unwrap();
        let read: Reminder = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(read.held, asked.held);
        stored.as_object_mut().unwrap().remove("held");
        let older: Reminder = serde_json::from_value(stored).unwrap();
        assert_eq!(older.held, Held::default());
    }
}
