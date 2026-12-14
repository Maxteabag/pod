use super::{ApiClient, Body, CONNECT_TIMEOUT, Method, Ordering, Value, resolve};

impl ApiClient {
    /// The restored selection and a user opening another chat can race on
    /// reconnect. Reserve the ordering before spawning so the older request
    /// cannot arrive last. Transcript reads and sends proceed independently.
    pub fn select_chat(&self, session: &str) {
        self.post_selection(session, serde_json::json!({"session": session}));
    }

    /// A cursor-aware Host tracks focus separately from a visible read.
    pub fn focus_without_read(&self, session: &str) {
        self.post_selection(session, serde_json::json!({"session": session, "read": false}));
    }

    /// The reader left this Host's agent chats. Skip queued writes, retaining
    /// the predecessor so a later visit still waits for a request on the wire.
    pub fn cancel_queued_focus(&self) {
        let mut endpoint = self.endpoint.write().expect("endpoint lock");
        endpoint.focus_epoch = endpoint.focus_epoch.wrapping_add(1);
    }

    fn post_selection(&self, session: &str, payload: Value) {
        let (done, wait) = tokio::sync::oneshot::channel();
        let (generation, epoch, url, auth, previous) = {
            let mut endpoint = self.endpoint.write().expect("endpoint lock");
            let Some(url) = endpoint.base.as_ref().and_then(|base| resolve(base, "/select")) else { return };
            (
                self.generation.load(Ordering::SeqCst),
                endpoint.focus_epoch,
                url,
                endpoint.auth_header.clone(),
                endpoint.last_focus.replace(wait),
            )
        };
        let tag = format!("select:{session}");
        let body = Body::Json(payload);
        let this = self.clone();
        self.runtime.spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            let current = {
                let endpoint = this.endpoint.read().expect("endpoint lock");
                epoch == endpoint.focus_epoch && generation == this.generation.load(Ordering::SeqCst)
            };
            if current {
                // The tiny acknowledgement gets one connection budget, including
                // the body. Start it only at the head of the queue. A stalled
                // response must not block every subsequent visit.
                let reply = this.execute_mutate_json(&tag, Method::POST, url, auth, body, Some(CONNECT_TIMEOUT)).await;
                this.deliver(generation, reply);
            }
            let _ = done.send(());
        });
    }
}
