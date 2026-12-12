//! Per-conversation FCM ordering. A slow Google response never owns the APNs
//! sender. Under pressure older replies are dropped before a waiting decision.
use super::{Counted, Dispatch, Event, Job, Rang, Targets, Works, deliver, reminders};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;
use tokio::sync::oneshot;

struct Pending {
    job: Job,
    rows: Vec<(String, String)>,
    ticket: Option<super::retry::Ticket>,
    rang: Rang,
    told: Option<oneshot::Sender<Rang>>,
}

impl Pending {
    fn finish(mut self, android: Counted) {
        let total = self.rang.alert.get_or_insert_with(Counted::default);
        total.merge(android);
        if let Some(told) = self.told {
            let _ = told.send(self.rang);
        }
    }
}

enum Entry {
    Ready(Box<Pending>),
    // Retain the durable key until this chat's lane can actually send.
    Decision(String),
}

impl Entry {
    fn protected(&self) -> bool {
        match self {
            Self::Decision(_) => true,
            Self::Ready(p) => match &p.job {
                Job::Request(_) | Job::Read(_) => true,
                Job::Turn(turn, _) => matches!(turn.event, Event::NeedsYou | Event::Update),
                _ => false,
            },
        }
    }

    fn send(self, works: &Works, timers: &mpsc::Sender<Dispatch>) {
        match self {
            Self::Ready(next) => {
                let count = deliver(
                    works,
                    &next.job,
                    Targets::Android(&next.rows, timers, next.ticket.as_ref()),
                );
                next.finish(count);
            }
            Self::Decision(key) => {
                let Some(Dispatch::Again(job, ticket)) = reminders::claim(works, key) else {
                    return;
                };
                let rows: Vec<_> = works
                    .fleet
                    .directory()
                    .push
                    .active()
                    .filter(|row| ticket.targets(row))
                    .map(|row| (row.token.clone(), row.principal.clone()))
                    .collect();
                if !rows.is_empty() && works.android.configured() {
                    deliver(works, &job, Targets::Android(&rows, timers, Some(&ticket)));
                }
            }
        }
    }
}

#[derive(Default)]
struct Lane {
    queue: VecDeque<Entry>,
    since: Option<Instant>,
}

impl Lane {
    fn prune(&mut self) {
        let Some(started) = self.since else {
            return;
        };
        while let Some(victim) = clarp_kernel::fcm::slow_queue_victim(
            started.elapsed(),
            self.queue.iter().map(Entry::protected),
        ) {
            if self.queue[victim].protected() {
                break;
            }
            if let Some(Entry::Ready(dropped)) = self.queue.remove(victim) {
                let failed = dropped.rows.len() as u32;
                dropped.finish(Counted {
                    enabled: true,
                    failed,
                    ..Counted::default()
                });
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Lanes(HashMap<String, Weak<Mutex<Lane>>>);

impl Lanes {
    pub(super) fn submit(
        &mut self,
        works: Arc<Works>,
        job: Job,
        targets: (Vec<(String, String)>, Option<super::retry::Ticket>),
        rang: Rang,
        told: Option<oneshot::Sender<Rang>>,
        timers: &std::sync::mpsc::Sender<super::Dispatch>,
    ) {
        let session = match &job {
            Job::Turn(t, _) => &t.session,
            Job::Request(r) => &r.session,
            Job::Ring(r, _) => &r.ring.session,
            Job::Read(r) => &r.session,
            Job::BadgeWake => return,
        }
        .clone();
        let pending = Pending {
            job,
            rows: targets.0,
            ticket: targets.1,
            rang,
            told,
        };
        self.enqueue(works, session, Entry::Ready(Box::new(pending)), timers);
    }

    pub(super) fn due(
        &mut self,
        works: Arc<Works>,
        session: String,
        key: String,
        timers: &mpsc::Sender<Dispatch>,
    ) {
        self.enqueue(works, session, Entry::Decision(key), timers);
    }

    fn enqueue(
        &mut self,
        works: Arc<Works>,
        session: String,
        pending: Entry,
        timers: &mpsc::Sender<Dispatch>,
    ) {
        self.0.retain(|_, lane| lane.strong_count() > 0);
        let lane = self.0.entry(session).or_default();
        let held = lane.upgrade().unwrap_or_else(|| {
            let held = Arc::new(Mutex::new(Lane::default()));
            *lane = Arc::downgrade(&held);
            held
        });
        let mut queue = held.lock().unwrap_or_else(|e| e.into_inner());
        if queue.since.is_some() {
            queue.queue.push_back(pending);
            queue.prune();
            return;
        }
        queue.since = Some(Instant::now());
        drop(queue);
        let timers = timers.clone();
        std::thread::spawn(move || {
            let mut next = pending;
            loop {
                next.send(&works, &timers);
                let mut lane = held.lock().unwrap_or_else(|e| e.into_inner());
                lane.prune();
                let Some(queued) = lane.queue.pop_front() else {
                    lane.since = None;
                    return;
                };
                lane.since = Some(Instant::now());
                next = queued;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_conversation_cannot_drop_another_decision_or_read() {
        let mut lane = Lane {
            queue: (0..4).map(|i| Entry::Decision(i.to_string())).collect(),
            since: Some(Instant::now() - std::time::Duration::from_secs(10)),
        };
        let ready = |job| {
            Entry::Ready(Box::new(Pending {
                job,
                rows: Vec::new(),
                ticket: None,
                rang: Rang::default(),
                told: None,
            }))
        };
        lane.queue
            .push_back(ready(Job::Read(super::super::Read::default())));
        lane.queue
            .push_back(ready(Job::Turn(super::super::TurnDone::default(), None)));
        lane.prune();
        assert_eq!(lane.queue.len(), 5);
        assert!(lane.queue.iter().all(Entry::protected));
    }
}
