//! Non-blocking transcript notifications shared by module observers.
use super::HostEvent;
use crate::hub::PreviewKind;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::mpsc;

/// What the observer is told: an agent whose transcript moved, or that events were missed.
pub(super) enum Signal {
    Dirty(String),
    Lagged,
}

/// How many signals wait for the observer before further ones are folded into one sweep.
const INBOX: usize = 1_024;

/// The observer's end of the Host's events: [`Inbox::note`] is called from the feature's
/// `on_event` and never blocks; a full inbox turns into a sweep of the awake agents.
pub(super) struct Inbox {
    signals: mpsc::Sender<Signal>,
    overflowed: Arc<AtomicBool>,
}

impl Inbox {
    pub(super) fn note(&self, event: &HostEvent) {
        let signal = match event {
            HostEvent::Published(published) => match published.preview.as_ref() {
                Some(preview)
                    if matches!(
                        preview.kind,
                        PreviewKind::TranscriptUpdated
                            | PreviewKind::AgentActivity
                            | PreviewKind::AgentState
                    ) && !preview.agent_id.is_empty() =>
                {
                    Signal::Dirty(preview.agent_id.clone())
                }
                _ => return,
            },
            HostEvent::Lagged => Signal::Lagged,
        };
        if self.signals.try_send(signal).is_err() {
            self.overflowed.store(true, Ordering::Relaxed);
        }
    }
}

pub(super) fn channel() -> (Inbox, mpsc::Receiver<Signal>, Arc<AtomicBool>) {
    let (signals, receiver) = mpsc::channel(INBOX);
    let overflowed = Arc::new(AtomicBool::new(false));
    (
        Inbox {
            signals,
            overflowed: overflowed.clone(),
        },
        receiver,
        overflowed,
    )
}
