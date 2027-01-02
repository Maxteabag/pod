use super::*;
use clarp_core::chat_key::Session;

// i18n-screen: updates

/// The way to a handed-over browser ([`Engine::handoff_door`]).
pub struct HandoffDoor {
    pub base: String,
    pub token: String,
    pub handoff_id: String,
}

impl Engine {
    /// Answers an artifact's decision (iOS `submitDecision`): `action` is
    /// `resolve` with `{"choice"}` or `{"answer"}`, or `dismiss`; always
    /// against the revision the user saw. The artifacts reload after.
    pub fn send_decision(&mut self, artifact_id: &str, decision_id: &str, action: &str, body: Value, revision: i64) {
        // Attention aliases have their own namespace. Route through the same
        // unambiguous row as the card, including a peer or a held publication.
        if let Some(owner) = self.form_owner_mut(artifact_id) {
            owner.send_local_decision(artifact_id, decision_id, action, body, revision);
        }
    }

    // Notifications already chose a Host by decision. Their artifact ID
    // only names a status line and may be absent or not yet listed.
    pub(crate) fn send_local_decision(&mut self, artifact_id: &str, decision_id: &str, action: &str, mut body: Value, revision: i64) {
        let key = format!("decision:{decision_id}");
        if decision_id.is_empty() || !matches!(action, "resolve" | "dismiss") || self.updates.pending_actions.contains_key(&key) {
            return;
        }
        if let Some(object) = body.as_object_mut() {
            object.insert("expected_revision".into(), json!(revision));
        }
        self.updates.pending_actions.insert(key, artifact_id.to_owned());
        // i18n: card status while its answer goes to the computer
        self.updates.put_artifact_status(artifact_id.to_owned(), (tr!("Sending…"), StatusTone::Plain));
        self.changes.push(Change::Updates);
        let path = format!("/decisions/{}/{action}", clarp_core::endpoint::percent_encode_segment(decision_id));
        self.api.post_json(&format!("decision-answer:{artifact_id}|{decision_id}"), &path, body, None);
    }

    /// The way to the browser a card hands over: the Host that made the card,
    /// and this device's token there.
    pub fn handoff_door(&self, artifact_id: &str) -> Option<HandoffDoor> {
        let (row, owner) = self.artifact_with_owner(artifact_id)?;
        let handoff_id = row.get("handoff_id").and_then(Value::as_str).filter(|id| !id.is_empty())?;
        Some(HandoffDoor { base: owner.base_url.clone(), token: owner.token.clone(), handoff_id: handoff_id.to_owned() })
    }

    /// Gives a handed-over browser back to its agent, done or not
    /// (`POST /browser-handoffs/{id}/done` or `/cancel`).
    pub fn end_handoff(&mut self, artifact_id: &str, done: bool) {
        let Some(door) = self.handoff_door(artifact_id) else { return };
        let Some(owner) = self.form_owner_mut(artifact_id) else { return };
        let key = format!("handoff:{artifact_id}");
        if owner.updates.pending_actions.contains_key(&key) {
            return;
        }
        owner.updates.pending_actions.insert(key, artifact_id.to_owned());
        // i18n: card status while its answer goes to the computer
        owner.updates.put_artifact_status(artifact_id.to_owned(), (tr!("Sending…"), StatusTone::Plain));
        owner.changes.push(Change::Updates);
        let id = clarp_core::endpoint::percent_encode_segment(&door.handoff_id);
        let path = format!("/browser-handoffs/{id}/{}", if done { "done" } else { "cancel" });
        owner.api.post_json(&format!("handoff-end:{artifact_id}"), &path, json!({}), None);
    }

    /// Removes a non-decision artifact from Clarp (`POST /artifacts/{id}/discard`).
    /// Source files on disk are kept; the Host returns 409 if the artifact changed.
    pub fn discard_artifact(&mut self, artifact_id: &str, expected_updated_at: i64) {
        if let Some(peer) = self.artifact_peer_mut(artifact_id) {
            if let Some((engine, _)) = peer {
                engine.discard_artifact(artifact_id, expected_updated_at);
            }
            return;
        }
        self.discard_local_artifact(artifact_id, expected_updated_at);
    }

    pub fn library_discard_pending(&self, session: &str, id: &str) -> bool {
        self.artifact_host(session)
            .is_some_and(|owner| owner.updates.discard_pending(id))
    }

    pub fn discard_library_artifact(&mut self, session: &str, id: &str, expected_updated_at: i64) {
        if self.selected_artifact(session, id).is_none() {
            return;
        }
        if let Some(peer) = self.peer_mut(session) {
            if let Some((engine, _)) = peer {
                engine.discard_local_artifact(id, expected_updated_at);
            }
            return;
        }
        self.discard_local_artifact(id, expected_updated_at);
    }

    fn discard_local_artifact(&mut self, artifact_id: &str, expected_updated_at: i64) {
        if artifact_id.is_empty() || !self.artifact_identity_ready() || self.updates.identifying || self.updates.discard_pending(artifact_id) {
            return;
        }
        let tag = self.updates.next_artifact_tag("artifact-discard", artifact_id);
        let discard = Discard { scope: self.native_scope(), tag: Some(tag.clone()) };
        self.updates.discards.insert(artifact_id.to_owned(), discard);
        // i18n: card status while its deletion goes to the computer
        self.updates.pending_artifact_status(artifact_id, tr!("Deleting…"));
        self.changes.push(Change::Updates);
        let path = format!("/artifacts/{}/discard", clarp_core::endpoint::percent_encode_segment(artifact_id));
        self.api.post_json(
            &tag,
            &path,
            json!({ "expected_updated_at": expected_updated_at }),
            None,
        );
    }

    /// Sends an HTML form's answers (iOS `HTMLFormView`): a fresh submission
    /// id with the form's version; the Host's receipt must echo both.
    pub fn submit_html_form(&mut self, artifact_id: &str, version: Value, answers: Value) {
        if artifact_id.is_empty() || !answers.is_object() {
            return;
        }
        if let Some(owner) = self.form_owner_mut(artifact_id) {
            owner.post_html_form(artifact_id, version, answers);
        } else if self.updates.initial_host() && self.can_submit_unlisted() && !only_here(artifact_id)
            && self.artifact_identity_ready() && !self.artifact_gone(artifact_id)
        {
            self.post_html_form(artifact_id, version, answers);
        }
    }

    pub(super) fn post_html_form(&mut self, artifact_id: &str, version: Value, answers: Value) {
        let submission = uuid::Uuid::new_v4().to_string();
        // i18n: card status while its answer goes to the computer
        self.updates.pending_artifact_status(artifact_id, tr!("Sending…"));
        self.changes.push(Change::Updates);
        let path = format!("/artifacts/{}/submit", clarp_core::endpoint::percent_encode_segment(artifact_id));
        let mut body = json!({"submission_id": submission, "version": version.clone(), "answers": answers});
        self.ask_voice(&mut body);
        self.api.post_json(&self.updates.artifact_tag(&format!("form-submit:{artifact_id}|{submission}|{version}")), &path, body, None);
    }

    /// Saves an assistant answer, or what somebody made of it, as a persistent
    /// `research` artifact (`POST /artifacts`). Returns a ticket when the
    /// request was dispatched: it is saved once `take_saved_answers` has it.
    pub fn save_answer_as_artifact(&mut self, session: &Session, message_id: &str, markdown: &str) -> Option<String> {
        on_peer!(self.peer_mut(session), |engine, local| {
            return engine.save_answer_as_artifact(local, message_id, markdown);
        });
        if session.is_empty() || markdown.trim().is_empty() || !self.artifact_identity_ready() {
            return None;
        }
        // i18n: fallback title when saving an assistant message as an artifact
        let fallback = tr!("Saved answer");
        let body = clarp_core::text::save_answer_artifact_payload(session, markdown, &fallback);
        // One answer can be saved several times, each time with other words.
        let ticket = uuid::Uuid::new_v4().to_string();
        self.api.create_artifact(&self.updates.artifact_tag(&format!("save-artifact:{ticket}")), body);
        self.updates.saving_answers.insert(ticket.clone(), message_id.to_owned());
        Some(ticket)
    }

    /// Whether the Host did not say yet what became of it.
    pub fn is_saving_answer(&self, ticket: &str) -> bool {
        self.updates.saving_answers.contains_key(ticket)
            || self.peers.list.iter().any(|peer| peer.engine.updates.saving_answers.contains_key(ticket))
    }

    /// The answers the Hosts have saved as artifacts since the last call.
    pub fn take_saved_answers(&mut self) -> Vec<SavedAnswer> {
        let mut saved = std::mem::take(&mut self.updates.saved_answers);
        for peer in &mut self.peers.list {
            saved.append(&mut peer.engine.updates.saved_answers);
        }
        saved
    }
}
