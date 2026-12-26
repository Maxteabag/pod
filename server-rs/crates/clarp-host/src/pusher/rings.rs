//! The rings' own thread: an agent that calls waits behind no other push. A finished turn's or a
//! question's push asks the attention arbiter first, which can take its whole time for each, and
//! a ring that waited behind a few of them rang late or not at all.
use std::sync::{Arc, mpsc};

use clarp_push::RingAlerts;
use tokio::sync::oneshot;

use super::payload::called;
use super::{Dispatch, Rang, Rung, Works, alerted, calls_on};

/// A ring as it is now, and who waits to hear what became of its pushes.
pub(super) type Job = (Box<Rung>, Option<oneshot::Sender<Rang>>);

/// Whether a ring that began to ring rings no longer: it was answered, declined or cancelled
/// while its push waited, or its time ran out. A phone that is rung then rings for nobody. What
/// became of a ring is told whenever it comes.
pub(super) fn over(works: &Works, rung: &Rung) -> bool {
    rung.kind == "ring"
        && (works.clock.now_ms() >= rung.ring.expires_at
            || works.calls.ring_is_over(&rung.ring.ring_id))
}

/// Carries out the rings in the order they came: what becomes of a ring follows its call.
pub(super) fn run(works: &Arc<Works>, jobs: mpsc::Receiver<Job>, timers: &mpsc::Sender<Dispatch>) {
    let mut rings = RingAlerts::default();
    for (rung, told) in jobs {
        let pushed = !works.lockdown.is_active(works.clock.now_ms()) && {
            let on = calls_on(works, &rung.ring.agent_id) && !over(works, &rung);
            rings.pushed(rung.kind, &rung.ring.ring_id, on)
        };
        if !pushed {
            if let Some(told) = told {
                let _ = told.send(Rang::default());
            }
            continue;
        }
        // A ring is pushed as an incoming call first, to the phones the desk names for it: the
        // phones of a ring that begins to ring, and none for what becomes of one.
        let counted = called(works, &rung);
        let reached = counted["sent"].as_u64().unwrap_or(0);
        let rang = Rang {
            calls: Some(counted),
            ..Rang::default()
        };
        // The alert of a ring follows where no phone was rung as a call, and never for a ring
        // held as a live voice call, in any state of it: a phone that cannot hold one must never
        // be shown one.
        let mode = rung.ring.conversation_mode.as_str();
        if clarp_kernel::rings::alert_follows(mode, reached) && !over(works, &rung) {
            alerted(
                works,
                timers,
                super::Job::Ring(rung, None),
                false,
                rang,
                told,
            );
        } else if let Some(told) = told {
            let _ = told.send(rang);
        }
    }
}
