//! Artifact status, media fetches and the owning chat connection.
use super::*;

impl Engine {
    /// How the card's latest answer went: "Sending…", "Answers accepted"
    /// or "Not sent: …" ("" before any, and once a decision's is in).
    pub fn artifact_status(&self, artifact_id: &str) -> &str {
        on_peer!(self.owner_ref(artifact_id), |engine, _local| engine
            .artifact_status(artifact_id));
        self.updates
            .artifact_status
            .get(artifact_id)
            .map_or("", |(text, _)| text.as_str())
    }

    /// The tone the card draws its status in (the text is in the user's
    /// language, so the card never reads it for this).
    pub fn artifact_status_tone(&self, artifact_id: &str) -> StatusTone {
        on_peer!(self.owner_ref(artifact_id), |engine, _local| engine
            .artifact_status_tone(artifact_id));
        self.updates
            .artifact_status
            .get(artifact_id)
            .map_or(StatusTone::Plain, |(_, tone)| *tone)
    }

    /// A card the window could not open or send says why.
    pub fn set_artifact_status(&mut self, artifact_id: &str, status: &str) {
        self.set_artifact_status_in(artifact_id, status, StatusTone::Plain);
    }

    /// A card's status that reports a failure (drawn as one).
    pub fn set_artifact_problem(&mut self, artifact_id: &str, status: &str) {
        self.set_artifact_status_in(artifact_id, status, StatusTone::Danger);
    }

    fn set_artifact_status_in(&mut self, artifact_id: &str, status: &str, tone: StatusTone) {
        on_peer!(self.owner_mut(artifact_id), |engine, _local| engine
            .set_artifact_status_in(artifact_id, status, tone));
        self.set_local_artifact_status(artifact_id, status, tone);
    }

    pub fn set_selected_artifact_status(
        &mut self,
        session: &str,
        id: &str,
        status: &str,
        failed: bool,
    ) {
        let tone = if failed {
            StatusTone::Danger
        } else {
            StatusTone::Plain
        };
        match self.peer_mut(session) {
            Some(Some((peer, _))) => peer.set_local_artifact_status(id, status, tone),
            Some(None) => {}
            None => self.set_local_artifact_status(id, status, tone),
        }
    }

    fn set_local_artifact_status(&mut self, artifact_id: &str, status: &str, tone: StatusTone) {
        self.updates
            .put_artifact_status(artifact_id.to_owned(), (status.to_owned(), tone));
        self.changes.push(Change::Updates);
    }

    /// Fetches an artifact's bytes from the Host (a poster, a file to
    /// open); `take_artifact_bytes` hands them over once they arrive.
    pub fn fetch_artifact_bytes(&mut self, artifact_id: &str, purpose: &str, path: &str) {
        on_peer!(self.owner_mut(artifact_id), |engine, _local| engine
            .fetch_artifact_bytes(artifact_id, purpose, path));
        let tag = format!(
            "artifact-bytes:{purpose}:{artifact_id}:{}",
            uuid::Uuid::new_v4().simple()
        );
        self.api.get_bytes(&tag, path);
    }

    pub fn take_artifact_bytes(
        &mut self,
        artifact_id: &str,
        purpose: &str,
    ) -> Option<Result<Vec<u8>, String>> {
        on_peer!(self.owner_mut(artifact_id), |engine, _local| engine
            .take_artifact_bytes(artifact_id, purpose));
        self.updates
            .take_artifact_bytes(&format!("{purpose}:{artifact_id}"))
    }

    /// The endpoint that owns a displayed chat, including a peer's chat.
    pub fn transcript_image_host(&self, session: &str) -> Option<&str> {
        match self.peer_ref(session) {
            Some(peer) => peer.map(|(engine, _)| engine.base_url()),
            None => Some(self.base_url()),
        }
    }

    /// Request bytes using the displayed chat's own connection and token.
    pub fn fetch_transcript_image(
        &mut self,
        session: &str,
        host: &str,
        path: &str,
    ) -> Option<TranscriptImageRequest> {
        on_peer!(self.peer_mut(session), |engine, local| engine
            .fetch_transcript_image(local, host, path));
        if self.base_url() != host {
            return None;
        }
        let tag = format!("transcript-image:{}", uuid::Uuid::new_v4().simple());
        self.updates.transcript_images.insert(tag.clone(), None);
        self.api.get_bytes(&tag, path);
        Some(TranscriptImageRequest {
            host: host.to_owned(),
            tag,
        })
    }

    pub fn take_transcript_image(
        &mut self,
        request: &TranscriptImageRequest,
    ) -> TranscriptImageReply {
        let updates = if self.base_url == request.host {
            &mut self.updates
        } else if let Some(peer) = self
            .peers
            .list
            .iter_mut()
            .find(|peer| peer.url == request.host)
        {
            &mut peer.engine.updates
        } else {
            return TranscriptImageReply::Abandoned;
        };
        match updates.transcript_images.get_mut(&request.tag) {
            Some(reply) => match reply.take() {
                Some(reply) => {
                    updates.transcript_images.remove(&request.tag);
                    TranscriptImageReply::Received(reply)
                }
                None => TranscriptImageReply::Pending,
            },
            None => TranscriptImageReply::Abandoned,
        }
    }

    pub(crate) fn reset_transcript_images(&mut self) {
        if !self.updates.transcript_images.is_empty() {
            self.updates.transcript_images.clear();
            self.changes.push(Change::Updates);
        }
    }
}
