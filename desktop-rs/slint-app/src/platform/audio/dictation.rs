//! One slot per recording, from Talk through the last UI turn. A response
//! can supply the transcript, never a new destination for it.

use clarp_core::{all_hosts, audio::Transcriptions};
use clarp_engine::{Change, Engine, MediaPairing};

use super::{Audio, Notice};

#[cfg(test)]
mod tests;

/// The primary transcribes even when the destination is a peer. These
/// scopes include the server ID and a digest of the address and credential.
/// A client generation alone changes even on an ordinary reconnect.
struct Route {
    primary: Option<String>,
    // Without a server ID the address and credential can only be trusted
    // on the connection that actually answered /server-info.
    unnamed: Option<MediaPairing>,
    peer: Option<Peer>,
    agent: String,
}

struct Peer {
    base: String,
    scope: Option<String>,
    pairing: MediaPairing,
    live_epoch: u64,
}

impl Route {
    fn read(engine: &Engine, session: &str) -> Option<Self> {
        let connection = engine.transcript_image_pairing("")?;
        let peer = if all_hosts::is_peer_session(session) {
            Some(Peer {
                base: engine.transcript_image_host(session)?.to_owned(),
                scope: engine.artifact_host_scope(session),
                pairing: engine.transcript_image_pairing(session)?,
                live_epoch: engine.transcript_image_epoch(session)?,
            })
        } else {
            None
        };
        let primary = engine.verified_artifact_scope();
        Some(Self {
            primary: primary.map(str::to_owned),
            unnamed: engine.server_id().trim().is_empty().then_some(connection),
            peer,
            agent: engine.transcript_image_agent(session).to_owned(),
        })
    }

    fn verified(&self) -> bool {
        self.primary.is_some() && self.peer.as_ref().is_none_or(|p| p.scope.is_some())
    }

    fn check(&mut self, now: Option<Self>, changes: &[Change]) -> Decision {
        let Some(now) = now else { return Decision::Retire };
        if now.primary.is_some() && (self.primary != now.primary || self.unnamed != now.unnamed) {
            return Decision::Retire;
        }
        let verified = now.verified();
        match (&mut self.peer, now.peer) {
            (None, None) => {}
            (Some(peer), Some(current)) if peer.base == current.base => {
                if changes.iter().any(|c| matches!(c, Change::PeerRepaired(old) if old == &peer.base))
                    || current.scope.is_some() && peer.scope != current.scope
                {
                    return Decision::Retire;
                }
                if peer.pairing != current.pairing {
                    // A replacement can repeat every name and credential.
                    // Only follow an observed reconnect of a previously live
                    // peer. A fresh peer starts at epoch zero. The original
                    // scope must still be verified before anything leaves.
                    if current.scope.is_some() || current.live_epoch == 0 || current.live_epoch != peer.live_epoch {
                        return Decision::Retire;
                    }
                    if changes.contains(&Change::Roster) {
                        peer.pairing = current.pairing;
                    }
                }
                peer.live_epoch = current.live_epoch;
            }
            _ => return Decision::Retire,
        }
        if !verified {
            Decision::Wait
        } else if self.agent != now.agent {
            Decision::Retire
        } else {
            Decision::Current
        }
    }
}

enum Decision {
    Wait,
    Retire,
    Current,
}

pub(crate) struct Transcript {
    pub text: String,
    pub trace: String,
    pub transcription: String,
    pub hands_free: bool,
}

pub(super) enum Stage {
    Recording,
    Upload { wav: Vec<u8>, id: String },
    Posted(String),
    Ready(Transcript),
}

struct Pending {
    tag: String,
    target: String,
    route: Route,
    stage: Stage,
    waiting: bool,
}

#[derive(Default)]
pub(super) struct Dictations {
    pub requests: Transcriptions,
    pub recording: String,
    // At most the active recording and one slot per outstanding request.
    // An identity change can suspend a slot, but never creates one.
    pending: Vec<Pending>,
}

impl Dictations {
    pub fn start(&mut self, session: &str) -> bool {
        self.recording = format!("transcribe:{}", uuid::Uuid::new_v4());
        let route = crate::app().and_then(|app| Route::read(&app.engine.borrow(), session));
        self.capture(session, route);
        self.capturing()
    }

    fn capturing(&self) -> bool {
        self.pending.iter().any(|p| p.tag == self.recording && matches!(p.stage, Stage::Recording))
    }

    fn capture(&mut self, session: &str, route: Option<Route>) {
        if session.is_empty() { return; }
        let Some(route) = route.filter(Route::verified) else { return };
        self.pending.push(Pending {
            tag: self.recording.clone(),
            target: session.to_owned(),
            route,
            stage: Stage::Recording,
            waiting: false,
        });
    }

    pub fn posted(&self, tag: &str) -> Option<(String, String)> {
        let p = self.pending.iter().find(|p| p.tag == tag)?;
        let Stage::Posted(id) = &p.stage else { return None };
        Some((p.target.clone(), id.clone()))
    }

    pub fn cancel(&mut self, tag: &str) {
        self.pending.retain(|p| p.tag != tag);
        self.requests.finish(tag);
    }

    pub fn cancel_session(&mut self, session: &str) -> bool {
        self.pending.retain(|p| p.target != session
            || p.tag == self.recording && matches!(p.stage, Stage::Recording));
        self.requests.cancel_session(session)
    }

    pub fn clear(&mut self) -> bool {
        self.pending.clear();
        self.requests.cancel_all()
    }

    // Live final, live fallback and direct batch all carry the original
    // client tag. Only a posted batch can complete a second transition.
    pub fn stage(&mut self, tag: &str, target: &str, stage: Stage, notices: &mut Vec<Notice>) {
        let Some(index) = self.pending.iter().position(|p| p.tag == tag && p.target == target) else { return };
        match (&self.pending[index].stage, &stage) {
            (Stage::Recording, Stage::Upload { .. } | Stage::Ready(_)) => self.requests.start(tag, target),
            (Stage::Posted(_), Stage::Ready(_)) => {}
            _ => return,
        }
        // Resume suspended results in arrival order, using their existing
        // request slots. No recording begun without a verified route can join.
        let mut pending = self.pending.remove(index);
        pending.stage = stage;
        self.pending.push(pending);
        notices.push(Notice::Dictation(tag.to_owned()));
    }

    // Observe replacement even between capture and the reply, or between
    // two UI turns. A later switch back cannot restore a retired recording.
    fn observe(&mut self, current: impl Fn(&str) -> Option<Route>, changes: &[Change], notices: &mut Vec<Notice>) {
        let mut changed = false;
        self.pending.retain_mut(|p| match p.route.check(current(&p.target), changes) {
            Decision::Retire => {
                changed |= self.requests.finish(&p.tag).is_some();
                false
            }
            Decision::Wait => true,
            Decision::Current => {
                if std::mem::take(&mut p.waiting) {
                    notices.push(Notice::Dictation(p.tag.clone()));
                    changed = true;
                }
                true
            }
        });
        if changed {
            notices.push(Notice::Changed);
        }
    }

    fn take(
        &mut self, tag: &str, current: impl FnOnce(&str) -> Option<Route>,
        upload: impl FnOnce(Vec<u8>, &str),
    ) -> Option<(String, Transcript)> {
        let index = self.pending.iter().position(|p| p.tag == tag)?;
        let p = &mut self.pending[index];
        if matches!(p.stage, Stage::Recording | Stage::Posted(_)) { return None; }
        match p.route.check(current(&p.target), &[]) {
            Decision::Wait => {
                p.waiting = true;
                return None;
            }
            Decision::Retire => {
                self.cancel(tag);
                return None;
            }
            Decision::Current => p.waiting = false,
        }
        if let Stage::Upload { wav, id } = &mut p.stage {
            upload(std::mem::take(wav), id);
            p.stage = Stage::Posted(std::mem::take(id));
            return None;
        }
        let pending = self.pending.remove(index);
        let session = self.requests.finish(tag)?;
        let Stage::Ready(transcript) = pending.stage else { return None };
        (session == pending.target).then_some((session, transcript))
    }
}

impl Audio {
    pub(crate) fn recheck_dictations(&mut self, engine: &Engine, changes: &[Change]) {
        self.dictations.observe(|s| Route::read(engine, s), changes, &mut self.notices);
        if self.recording && !self.dictations.capturing() {
            // The original destination disappeared. Do not keep a microphone
            // lease or stream audio that can no longer be delivered there.
            self.cancel_recording();
            // i18n: the original chat lost its verified connection during dictation
            self.notices.push(Notice::Error(clarp_core::tr!("Could not send. Check the connection and try again.")));
        }
    }

    /// The caller keeps the same engine borrow through the send.
    pub(crate) fn take_dictation(&mut self, engine: &Engine, tag: &str) -> Option<(String, Transcript)> {
        self.dictations.take(tag, |s| Route::read(engine, s), |wav, id| {
            self.api.post_bytes(tag, "/transcribe", wav, "audio/wav", &[("X-Hands-Free", "0"), ("X-Transcription-ID", id)]);
        })
    }
}
