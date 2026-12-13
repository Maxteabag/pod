use super::{ApiClient, Body, Method, Ordering, Value, resolve};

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

    fn post_selection(&self, session: &str, payload: Value) {
        let (done, wait) = tokio::sync::oneshot::channel();
        let (generation, url, auth, previous) = {
            let mut endpoint = self.endpoint.write().expect("endpoint lock");
            let Some(url) = endpoint.base.as_ref().and_then(|base| resolve(base, "/select")) else { return };
            (self.generation.load(Ordering::SeqCst), url, endpoint.auth_header.clone(), endpoint.last_focus.replace(wait))
        };
        let tag = format!("select:{session}");
        let body = Body::Json(payload);
        let this = self.clone();
        self.runtime.spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            if generation == this.generation.load(Ordering::SeqCst) {
                let reply = this.execute_mutate_json(&tag, Method::POST, url, auth, body, None).await;
                this.deliver(generation, reply);
            }
            let _ = done.send(());
        });
    }
}
