//! Record the outcome of an app send without making its response wait on disk.
use crate::edge::App;
use clarp_intentions::{Error, quick_chat, store};
use clarp_protocol::{requests::SendRequest, responses::SendResponse};
use std::sync::{Arc, OnceLock};
use tokio::sync::mpsc;

#[derive(Default)]
pub(super) struct Deliveries(OnceLock<mpsc::UnboundedSender<Receipt>>);

struct Receipt {
    text: String,
    id: String,
    now: i64,
    owner: Option<(String, String)>,
}

impl Receipt {
    fn save(self, root: &std::path::Path) -> Result<Option<String>, Error> {
        let _guard = store::lock_store();
        let mut records = store::try_load_tracked_records(root, self.now)?;
        let changed = match self.owner {
            Some((session, name)) => quick_chat::link(
                &mut records,
                &self.text,
                &self.id,
                self.now,
                &session,
                &name,
            ),
            None => quick_chat::capture(&mut records, &self.text, &self.id, self.now),
        };
        if changed.is_some() {
            store::save_tracked_records(root, &records)?;
        }
        Ok(changed)
    }
}

impl Deliveries {
    // Preserve admission order even when the user immediately picks a recipient.
    fn submit(&self, app: &App, receipt: Receipt) {
        let tx = self.0.get_or_init(|| {
            let (tx, mut rx) = mpsc::unbounded_channel::<Receipt>();
            let root = super::root(app);
            let hub = app.hub.clone();
            tokio::spawn(async move {
                while let Some(receipt) = rx.recv().await {
                    let now = receipt.now;
                    let path = root.clone();
                    match tokio::task::spawn_blocking(move || receipt.save(&path)).await {
                        Ok(Ok(Some(id))) => {
                            hub.publish(
                                serde_json::json!({"type":"intention-updated","id":id}),
                                now,
                            );
                        }
                        Ok(Ok(None)) => {}
                        Ok(Err(e)) => eprintln!("clarp-host: intention delivery failed: {e}"),
                        Err(e) => eprintln!("clarp-host: intention delivery worker failed: {e}"),
                    }
                }
            });
            tx
        });
        if tx.send(receipt).is_err() {
            eprintln!("clarp-host: intention delivery worker unavailable");
        }
    }
}

/// Early returns (including routing timeouts) leave a delegation unassigned.
/// A session alone is not proof of delivery: clarify echoes the requested one.
pub(crate) struct Delivery<'a> {
    app: &'a App,
    queue: Option<Arc<Deliveries>>,
    pending: Option<Receipt>,
    delegation: bool,
}

impl<'a> Delivery<'a> {
    pub(crate) fn new(app: &'a App, request: &SendRequest, user: bool) -> Self {
        let queue = if user && !request.text.trim().is_empty() {
            app.features.service::<Deliveries>()
        } else {
            None
        };
        let pending = queue.as_ref().map(|_| Receipt {
            text: request.text.trim().into(),
            id: request
                .client_msg_id
                .as_deref()
                .unwrap_or_default()
                .trim()
                .into(),
            now: app.clock.now_ms(),
            owner: None,
        });
        Self {
            app,
            queue,
            pending,
            delegation: request.orchestrator_fallback == Some(true),
        }
    }

    pub(crate) fn answered(&mut self, answer: &SendResponse) {
        if !answer.ok || answer.dispatch.is_empty() {
            return;
        }
        if let Some(mut receipt) = self.pending.take()
            && let Some(member) = self.app.member(&answer.session)
            && let Some(queue) = &self.queue
        {
            let r = &member.record;
            let name = if r.persona.is_empty() {
                &r.session
            } else {
                &r.persona
            };
            receipt.owner = Some((r.session.clone(), name.clone()));
            if receipt.id.is_empty() {
                receipt.id.clone_from(&answer.trace_id);
            }
            queue.submit(self.app, receipt);
        }
    }
}

impl Drop for Delivery<'_> {
    fn drop(&mut self) {
        if self.delegation
            && let Some(receipt) = self.pending.take()
            && let Some(queue) = &self.queue
        {
            queue.submit(self.app, receipt);
        }
    }
}
