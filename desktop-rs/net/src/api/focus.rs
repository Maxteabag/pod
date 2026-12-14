use super::{ApiClient, Body, CONNECT_TIMEOUT, Method, Ordering, Value, resolve};
use tokio::sync::oneshot;

#[derive(Default)]
pub(super) struct Queue {
    tail: Option<oneshot::Receiver<()>>,
    epoch: u64,
    ticket: u64,
    // The last visit may need a different payload after a capability probe.
    // Keep it only until dispatch, even when the same chat is chosen twice.
    pending: Option<(String, bool)>,
}

impl ApiClient {
    /// A legacy Host treats a visit as both focus and a read.
    pub fn select_chat(&self, session: &str) {
        self.post_selection(session, true, serde_json::json!({"session": session}));
    }

    /// The legacy wire format is identical, but an automatic restoration
    /// needs no write if the Host upgrades before dispatch.
    pub fn restore_chat_focus(&self, session: &str) {
        self.post_selection(session, false, serde_json::json!({"session": session}));
    }

    /// A cursor-aware Host tracks focus separately from a visible read.
    pub fn focus_without_read(&self, session: &str) {
        self.post_selection(
            session,
            true,
            serde_json::json!({"session": session, "read": false}),
        );
    }

    /// Invalidate queued writes without releasing the in-flight predecessor.
    /// Return the latest unsent (session, explicit click) for renegotiation.
    pub fn cancel_queued_focus(&self) -> Option<(String, bool)> {
        let mut endpoint = self.endpoint.write().expect("endpoint lock");
        let queue = &mut endpoint.focus;
        queue.epoch = queue.epoch.wrapping_add(1);
        queue.pending.take()
    }

    fn post_selection(&self, session: &str, explicit: bool, payload: Value) {
        // Reserve order before spawning. Every normal visit retains its
        // read boundary, while log reads and sends proceed independently.
        let (done, wait) = oneshot::channel();
        let (generation, epoch, ticket, url, auth, previous) = {
            let mut endpoint = self.endpoint.write().expect("endpoint lock");
            let Some(url) = endpoint
                .base
                .as_ref()
                .and_then(|base| resolve(base, "/select"))
            else {
                return;
            };
            let auth = endpoint.auth_header.clone();
            let queue = &mut endpoint.focus;
            queue.ticket = queue.ticket.wrapping_add(1);
            queue.pending = Some((session.to_owned(), explicit));
            (
                self.generation.load(Ordering::SeqCst),
                queue.epoch,
                queue.ticket,
                url,
                auth,
                queue.tail.replace(wait),
            )
        };
        let tag = format!("select:{session}");
        let body = Body::Json(payload);
        let this = self.clone();
        self.runtime.spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            // An invalidation racing this handoff either reclaims the
            // unsent visit or observes it dispatched. Never replay both.
            let current = {
                let mut endpoint = this.endpoint.write().expect("endpoint lock");
                let queue = &mut endpoint.focus;
                let current =
                    epoch == queue.epoch && generation == this.generation.load(Ordering::SeqCst);
                if current && ticket == queue.ticket {
                    queue.pending = None;
                }
                current
            };
            if current {
                // Start the acknowledgement deadline only at the front of
                // the queue and include the response body in the budget.
                let reply = this
                    .execute_mutate_json(&tag, Method::POST, url, auth, body, Some(CONNECT_TIMEOUT))
                    .await;
                this.deliver(generation, reply);
            }
            let _ = done.send(());
        });
    }
}
