//! Artifact status, media fetches and the owning chat connection.
use super::*;

impl Engine {
    /// How the card's latest answer went: "Sending…", "Answers accepted"
    /// or "Not sent: …" ("" before any, and once a decision's is in).
    pub fn artifact_status(&self, artifact_id: &str) -> &str {
        if only_here(artifact_id) {
            return self.shared_status(artifact_id).0;
        }
        on_peer!(self.artifact_peer_ref(artifact_id), |engine, _local| engine.artifact_status(artifact_id));
        self.updates.artifact_status.get(artifact_id).map_or("", |status| status.text.as_str())
    }

    /// The tone the card draws its status in (the text is in the user's
    /// language, so the card never reads it for this).
    pub fn artifact_status_tone(&self, artifact_id: &str) -> StatusTone {
        if only_here(artifact_id) {
            return self.shared_status(artifact_id).1;
        }
        on_peer!(self.artifact_peer_ref(artifact_id), |engine, _local| engine.artifact_status_tone(artifact_id));
        self.updates.artifact_status.get(artifact_id).map_or(StatusTone::Plain, |status| status.tone)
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
        if only_here(artifact_id) {
            return self.set_shared_status(artifact_id, status, tone);
        }
        on_peer!(self.artifact_peer_mut(artifact_id), |engine, _local| engine.set_artifact_status_in(artifact_id, status, tone));
        self.set_local_artifact_status(artifact_id, status, tone);
    }

    pub fn set_selected_artifact_status(&mut self, session: &str, id: &str, status: &str, failed: bool) {
        if only_here(id) {
            return self.set_artifact_status_in(id, status, if failed { StatusTone::Danger } else { StatusTone::Plain });
        }
        if self.artifact_host(session).is_none() {
            return;
        }
        let tone = if failed { StatusTone::Danger } else { StatusTone::Plain };
        match self.peer_mut(session) {
            Some(Some((peer, _))) => peer.set_local_artifact_status(id, status, tone),
            Some(None) => {},
            None => self.set_local_artifact_status(id, status, tone),
        }
    }

    fn set_local_artifact_status(&mut self, artifact_id: &str, status: &str, tone: StatusTone) {
        self.updates.put_artifact_status(artifact_id.to_owned(), (status.to_owned(), tone));
        self.changes.push(Change::Updates);
    }

    /// Fetches an artifact's bytes from the Host (a poster, a file to
    /// open); `take_artifact_bytes` hands them over once they arrive.
    pub fn fetch_artifact_bytes(&mut self, artifact_id: &str, purpose: &str, path: &str) {
        on_peer!(self.artifact_peer_mut(artifact_id), |engine, _local| engine.fetch_artifact_bytes(artifact_id, purpose, path));
        let tag = format!("artifact-bytes:{purpose}:{artifact_id}:{}", uuid::Uuid::new_v4().simple());
        self.api.get_bytes(&self.updates.artifact_tag(&tag), path);
    }

    pub fn take_artifact_bytes(&mut self, artifact_id: &str, purpose: &str) -> Option<Result<Vec<u8>, String>> {
        on_peer!(self.artifact_peer_mut(artifact_id), |engine, _local| engine.take_artifact_bytes(artifact_id, purpose));
        self.updates.take_artifact_bytes(&format!("{purpose}:{artifact_id}"))
    }

    /// A library file can have no chat. Its unambiguous artifact owner
    /// chooses the connection. A supplied chat must agree with that owner.
    pub fn artifact_preview_source(&self, id: &str) -> Option<(MediaPairing, Option<&str>)> {
        if only_here(id) {
            return Some((self.shared_pairing(id)?, self.shared_scope(id)));
        }
        let (row, owner) = self.artifact_with_owner(id)?;
        let session = match &row["session"] {
            Value::Null => "",
            Value::String(s) => s.as_str(),
            _ => return None,
        };
        let pairing = owner.transcript_image_pairing("")?;
        if owner.artifact_gone(id) || !row["deleted_at"].is_null()
            || (!session.is_empty() && self.transcript_image_pairing(session)? != pairing)
        {
            return None;
        }
        Some((pairing, owner.verified_artifact_scope()))
    }

    /// Keep the consumable tag local to the issuing engine, even for a
    /// sessionless peer. Never retry a missing owner against the primary.
    pub fn fetch_artifact_preview(&mut self, id: &str, pairing: &MediaPairing, path: &str) -> Option<TranscriptImageRequest> {
        if &self.artifact_preview_source(id)?.0 != pairing {
            return None;
        }
        if only_here(id) {
            let origin = self.shared_keeper(id)?.origin().to_owned();
            return self.fetch_transcript_image(id, &origin, path);
        }
        let owner = self.form_owner_mut(id)?;
        let host = owner.base_url().to_owned();
        owner.fetch_transcript_image("", &host, path)
    }

    pub fn take_artifact_preview(&mut self, id: &str, request: &TranscriptImageRequest) -> TranscriptImageReply {
        if only_here(id) {
            return self.take_transcript_image(request);
        }
        if self.artifact_preview_source(id).is_some_and(|(p, _)| p == request.pairing)
            && let Some(owner) = self.form_owner_mut(id)
        {
            return owner.take_transcript_image(request);
        }
        self.abandon_transcript_image(request);
        TranscriptImageReply::Abandoned
    }

    /// The displayed roster already qualifies peer sessions.
    pub fn transcript_image_agent(&self, session: &str) -> &str {
        self.roster().find(session).or_else(|| self.archived().find(session))
            .map_or("", |agent| agent.agent_id.as_str())
    }

    pub(crate) fn note_upload_image_offer(&mut self, info: &Object) {
        self.note_playback_progress_offer(info);
        // Uploading a file predates the endpoint that can preview it.
        // A contract number alone says nothing about optional routes.
        self.uploads_library = info.get("capabilities")
            .and_then(|c| c.get("features")).and_then(Value::as_array)
            .is_some_and(|features| features.iter().any(|f| f == "uploads_library"))
            || info.get("contract").and_then(|c| c.get("host")).and_then(Value::as_u64).is_some_and(|v| v >= 281);
        self.upload_image_offered = info.get("capabilities")
            .and_then(|c| c.get("features"))
            .and_then(Value::as_array)
            .is_some_and(|features| features.iter().any(|f| f == "upload_image"));
    }

    /// None until the owning Host has confirmed its offer on this stream.
    /// A missing peer must never inherit the primary's result.
    pub fn upload_image_offer(&self, session: &str) -> Option<bool> {
        let owner = match self.peer_ref(session) {
            Some(Some((peer, _))) => peer,
            Some(None) => return None,
            None => self,
        };
        (owner.server_info_loaded && !owner.live_features_pending()).then_some(owner.upload_image_offered)
    }

    pub fn uploads_supported(&self, session: &str) -> bool {
        let owner = match self.peer_ref(session) {
            Some(Some((peer, _))) => peer,
            Some(None) => return false,
            None => self,
        };
        owner.server_info_loaded && !owner.live_features_pending() && owner.uploads_library
    }

    /// Cached rows keep the filename while offer confirmation is pending.
    pub fn upload_image_supported(&self, session: &str) -> bool {
        self.upload_image_offer(session) == Some(true)
    }

    /// The endpoint that owns a displayed chat, including a peer's chat.
    pub fn transcript_image_host(&self, session: &str) -> Option<&str> {
        if only_here(session) {
            return self.shared_keeper(session).map(|keeper| keeper.origin());
        }
        match self.peer_ref(session) {
            Some(peer) => peer.map(|(engine, _)| engine.base_url()),
            None => Some(self.base_url()),
        }
    }

    /// A reconnecting chat can still display its pictures. A missing peer,
    /// retired token or rejected sign-in cannot authorize a cache hit.
    pub fn transcript_image_pairing(&self, session: &str) -> Option<MediaPairing> {
        if only_here(session) {
            return self.shared_pairing(session);
        }
        let owner = match self.peer_ref(session) {
            Some(peer) => peer?.0,
            None => self,
        };
        if owner.connection_state() == "unauthorized" {
            return None;
        }
        owner.media_pairing_for("")
    }

    pub fn transcript_image_epoch(&self, session: &str) -> Option<u64> {
        match self.peer_ref(session) {
            Some(peer) => Some(peer?.0.live_epoch),
            None => Some(self.live_epoch),
        }
    }

    /// A completed image can survive a chat switch while its original
    /// engine is still mounted. This does not authorize a display slot.
    pub fn has_transcript_image_pairing(&self, pairing: &MediaPairing) -> bool {
        std::iter::once(self)
            .chain(self.peers.list.iter().map(|peer| peer.engine.as_ref()))
            .any(|owner| owner.transcript_image_pairing("").as_ref() == Some(pairing))
    }

    /// Request bytes using the displayed chat's own connection and token.
    pub fn fetch_transcript_image(&mut self, session: &str, host: &str, path: &str) -> Option<TranscriptImageRequest> {
        self.request_image(session, host, path, false)
    }

    /// Only mounted transcript pictures can settle without rebuilding cards.
    pub fn fetch_inline_picture(&mut self, session: &str, host: &str, path: &str) -> Option<TranscriptImageRequest> {
        self.request_image(session, host, path, true)
    }

    fn request_image(&mut self, session: &str, host: &str, path: &str, inline: bool) -> Option<TranscriptImageRequest> {
        let kind = if inline { "inline:" } else { "" };
        let tag = format!("transcript-image:{kind}{}", uuid::Uuid::new_v4().simple());
        if only_here(session) {
            return if self.transcript_image_host(session) == Some(host) { self.read_shared(session, path, tag) } else { None };
        }
        // Also fence stale inline or viewer requests queued before a reconnect.
        if path.starts_with("/upload-image/") && !self.upload_image_supported(session) {
            return None;
        }
        let pairing = self.transcript_image_pairing(session)?;
        let owner = match self.peer_mut(session) {
            Some(peer) => peer?.0,
            None => self,
        };
        if owner.base_url() != host {
            return None;
        }
        owner.transcript_images.insert(tag.clone(), None);
        owner.api.get_bytes(&tag, path);
        Some(TranscriptImageRequest::new(session, pairing, tag))
    }

    /// Drop the consumer even if the peer was renamed or replaced. A late
    /// reply for this unique tag will no longer accumulate in the engine.
    pub fn abandon_transcript_image(&mut self, request: &TranscriptImageRequest) {
        if only_here(&request.session) {
            return self.abandon_shared(&request.tag);
        }
        if self.transcript_images.remove(&request.tag).is_some() {
            self.api.abandon_bytes(&request.tag);
            return;
        }
        for peer in &mut self.peers.list {
            if peer.engine.transcript_images.remove(&request.tag).is_some() {
                peer.engine.api.abandon_bytes(&request.tag);
                return;
            }
        }
    }

    pub fn take_transcript_image(&mut self, request: &TranscriptImageRequest) -> TranscriptImageReply {
        self.take_transcript_image_status(request).0
    }

    /// A failed upgrade may keep its thumbnail on a transport failure, but
    /// a refusal or deletion must also take the old thumbnail away.
    pub fn take_transcript_image_status(&mut self, request: &TranscriptImageRequest) -> (TranscriptImageReply, Option<u16>) {
        let abandoned = (TranscriptImageReply::Abandoned, None);
        if self.transcript_image_pairing(&request.session).as_ref() != Some(&request.pairing) {
            self.abandon_transcript_image(request);
            return abandoned;
        }
        if only_here(&request.session) {
            return (self.take_shared(&request.tag), None);
        }
        let owner = match self.peer_mut(&request.session) {
            Some(Some((peer, _))) => peer,
            Some(None) => return abandoned,
            None => self,
        };
        let Some(slot) = owner.transcript_images.get_mut(&request.tag) else { return abandoned };
        let Some(result) = slot.take() else { return (TranscriptImageReply::Pending, None) };
        owner.transcript_images.remove(&request.tag);
        match result {
            Ok(bytes) => (TranscriptImageReply::Received(Ok(bytes)), None),
            Err((message, status)) => {
                (TranscriptImageReply::Received(Err(clarp_core::failure_text::plain(&message, status))), Some(status))
            }
        }
    }

    pub(crate) fn reset_transcript_images(&mut self) {
        if !self.transcript_images.is_empty() {
            for (tag, _) in self.transcript_images.drain() {
                self.api.abandon_bytes(&tag);
            }
            self.changes.push(Change::Updates);
        }
    }
}
