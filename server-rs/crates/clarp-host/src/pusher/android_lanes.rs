//! Per-conversation FCM ordering. A slow Google response never owns the APNs
//! sender. Under pressure older replies are dropped before a waiting decision.
use super::{
    Counted, Dispatch, Event, Job, Rang, Reads, Targets, Works, deliver, reminders, retry, rings,
};
use retry::Ticket;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;
use tokio::sync::oneshot;

pub(super) struct Pending {
    job: Job,
    rows: Vec<Ticket>,
    rang: Rang,
    told: Option<oneshot::Sender<Rang>>,
}

impl Pending {
    pub(super) fn counted(
        job: Job,
        rows: Vec<Ticket>,
        rang: Rang,
        told: Option<oneshot::Sender<Rang>>,
    ) -> Self {
        Self {
            job,
            rows,
            rang,
            told,
        }
    }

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
    Due(String),
}

impl Entry {
    fn protected(&self) -> bool {
        match self {
            Self::Due(_) => true,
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
                let count = deliver(works, &next.job, Targets::Android(&next.rows, timers));
                next.finish(count);
            }
            Self::Due(key) => {
                let Some(Dispatch::Again(job, ticket)) = reminders::claim(works, key) else {
                    return;
                };
                deliver(
                    works,
                    &job,
                    Targets::Android(std::slice::from_ref(&ticket), timers),
                );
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

/// The counted account message and fallback ring must wait for their
/// Apple results. Normal chat work can enter the Android lane immediately.
pub(super) fn independent(job: &Job) -> bool {
    matches!(job, Job::Turn(_, None) | Job::Read(_))
}

pub(super) fn targets(works: &Works) -> Vec<Ticket> {
    if !works.android.configured() {
        return Vec::new();
    }
    let directory = works.fleet.directory();
    directory
        .push
        .active()
        .filter(|r| r.provider == "fcm" && directory.can_receive(&r.principal))
        .map(|r| Ticket::new(r, 0))
        .collect()
}

/// Route chat jobs before any blocking Apple I/O. Only a time-sensitive
/// question with an expiry can bypass its normal delivery queue. A ring goes to the rings'
/// own thread: it waits behind no other push.
pub(super) fn route(
    works: Arc<Works>,
    incoming: mpsc::Receiver<Dispatch>,
    apple: mpsc::Sender<Dispatch>,
    rings: mpsc::Sender<rings::Job>,
    timers: mpsc::Sender<Dispatch>,
) {
    let mut lanes = Lanes::default();
    let mut reads = Reads::default();
    for dispatch in incoming {
        match dispatch {
            Dispatch::ReadBoundary(read) => {
                reads.due(&read);
                let _ = apple.send(Dispatch::ReadBoundary(read));
            }
            Dispatch::Expiring(key) => {
                let sender = works.clone();
                let timers = timers.clone();
                // Retain the key while waiting for a worker. The claim
                // rechecks the revision, read, expiry and privacy rules.
                works.runtime.spawn_blocking(move || {
                    let Some(Dispatch::Again(job, ticket)) = reminders::claim(&sender, key) else {
                        return;
                    };
                    let recipient = if ticket.android() {
                        Targets::Android(std::slice::from_ref(&ticket), &timers)
                    } else {
                        Targets::Apple(&timers, Some(&ticket))
                    };
                    deliver(&sender, &job, recipient);
                });
            }
            Dispatch::AndroidDue { key, agent_id } => {
                let directory = works.fleet.directory();
                if let Some((_, session)) = directory.shown_as(&agent_id) {
                    lanes.enqueue(works.clone(), session, Entry::Due(key), &timers);
                } else {
                    let _ = reminders::claim(&works, key);
                }
            }
            Dispatch::AndroidReady(pending) => lanes.submit(works.clone(), pending, &timers),
            Dispatch::Again(job, ticket) if ticket.android() => {
                if retry::relevant(&job, &reads, &works) {
                    let pending = Pending::counted(job, vec![ticket], Rang::default(), None);
                    lanes.submit(works.clone(), Box::new(pending), &timers);
                }
            }
            Dispatch::First(job) if independent(&job) => {
                if let Job::Read(read) = &job
                    && retry::current_epoch(read)
                    && !reads.due(read)
                {
                    continue;
                }
                let rows = targets(&works);
                if !rows.is_empty() {
                    let copy = match &job {
                        Job::Turn(done, _) => Job::Turn(done.clone(), None),
                        Job::Read(read) => Job::Read(read.clone()),
                        _ => unreachable!(),
                    };
                    let pending = Pending::counted(copy, rows, Rang::default(), None);
                    lanes.submit(works.clone(), Box::new(pending), &timers);
                }
                let _ = apple.send(Dispatch::First(job));
            }
            Dispatch::First(Job::Ring(rung, told)) => {
                let _ = rings.send((rung, told));
            }
            other => {
                let _ = apple.send(other);
            }
        }
    }
}

#[derive(Default)]
struct Lanes(HashMap<String, Weak<Mutex<Lane>>>);

impl Lanes {
    fn submit(
        &mut self,
        works: Arc<Works>,
        pending: Box<Pending>,
        timers: &mpsc::Sender<Dispatch>,
    ) {
        let session = match &pending.job {
            Job::Turn(t, _) => &t.session,
            Job::Request(r) => &r.session,
            Job::Ring(r, _) => &r.ring.session,
            Job::Read(r) => &r.session,
            Job::BadgeWake => return,
        }
        .clone();
        self.enqueue(works, session, Entry::Ready(pending), timers);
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
            queue: (0..4).map(|i| Entry::Due(i.to_string())).collect(),
            since: Some(Instant::now() - std::time::Duration::from_secs(10)),
        };
        let ready = |job| {
            Entry::Ready(Box::new(Pending {
                job,
                rows: Vec::new(),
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
