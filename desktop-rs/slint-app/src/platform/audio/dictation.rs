//! One slot per recording, from Talk through the last UI turn. A response
//! can supply the transcript, never a new destination for it.

use clarp_core::{all_hosts, audio::Transcriptions};
use clarp_engine::{Change, DictationAgent, Engine, MediaPairing};
use clarp_net::by_agent;

use super::{Audio, Notice};

#[cfg(test)]
mod tests;

/// The primary transcribes even when the destination is a peer. These
/// scopes include the server ID and a digest of the address and credential.
/// A client generation alone changes even on an ordinary reconnect.
struct Route {
    primary: Option<String>,
    connection: MediaPairing,
    // Without a server ID the address and credential can only be trusted
    // on the connection that actually answered /server-info.
    unnamed: bool,
    peer: Option<Peer>,
    agent: DictationAgent,
}

struct Peer {
    base: String,
    scope: Option<String>,
    pairing: MediaPairing,
}

impl Route {
    fn read(engine: &Engine, session: &str) -> Option<Self> {
        let connection = engine.transcript_image_pairing("")?;
        let peer = if all_hosts::is_peer_session(session) {
            Some(Peer {
                base: engine.transcript_image_host(session)?.to_owned(),
                scope: engine.artifact_host_scope(session),
                pairing: engine.transcript_image_pairing(session)?,
            })
        } else {
            None
        };
        let primary = engine.verified_artifact_scope();
        Some(Self {
            primary: primary.map(str::to_owned),
            connection,
            unnamed: engine.server_id().trim().is_empty(),
            peer,
            agent: engine.dictation_agent(session)?,
        })
    }

    fn verified(&self) -> bool {
        self.primary.is_some() && self.peer.as_ref().is_none_or(|p| p.scope.is_some())
            && self.agent != DictationAgent::Pending
    }

    fn check(&self, now: Option<Self>, changes: &[Change]) -> Decision {
        let Some(now) = now else { return Decision::Retire };
        if !self.connection.same_client(&now.connection)
            || self.unnamed && self.connection != now.connection
            || now.primary.is_some() && self.primary != now.primary
            || now.agent != DictationAgent::Pending && self.agent != now.agent
        {
            return Decision::Retire;
        }
        match (&self.peer, &now.peer) {
            (None, None) => {}
            (Some(peer), Some(current)) if peer.base == current.base => {
                // A retry may reinstall and reverify before a single UI turn.
                // A rebuilt client cannot inherit even an identical scope.
                if !peer.pairing.same_client(&current.pairing)
                    || changes.iter().any(|c| matches!(c, Change::PeerRepaired(old) if old == &peer.base))
                    || current.scope.is_some() && peer.scope != current.scope
                {
                    return Decision::Retire;
                }
            }
            _ => return Decision::Retire,
        }
        if now.verified() { Decision::Current } else { Decision::Wait }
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
    /// The microphone went away while it was spoken: the end is missing.
    pub cut_short: bool,
    /// An agent had the app send it.
    pub agents: bool,
}

pub(super) enum Stage {
    Recording,
    Upload { wav: Vec<u8>, id: String },
    Posted(String),
    Ready(Transcript),
}

impl Stage {
    fn words(&self) -> Option<&str> {
        match self {
            Self::Ready(said) => Some(said.text.trim()).filter(|text| !text.is_empty()),
            _ => None,
        }
    }
}

struct Pending {
    tag: String,
    target: String,
    route: Route,
    stage: Stage,
    waiting: bool,
    cut_short: bool,
    /// An agent had the app send it: whoever ends it sends it, and where it
    /// ends by itself, whoever began it.
    agents: bool,
}

#[derive(Default)]
pub(super) struct Dictations {
    pub requests: Transcriptions,
    pub recording: String,
    // At most the active recording and one slot per outstanding request.
    // An identity change can suspend a slot, but never creates one.
    pending: Vec<Pending>,
    /// One was dropped in `take`, and nobody was told yet: its words.
    undelivered: Option<String>,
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
            cut_short: false,
            agents: by_agent::acts(),
        });
    }

    /// Somebody ends the recording under way, and so sends it.
    pub fn end(&mut self) {
        let Self { pending, recording, .. } = self;
        if let Some(p) = pending.iter_mut().find(|p| p.tag == *recording) {
            p.agents = by_agent::acts();
        }
    }

    /// The recording `tag` ended without its speaker ending it.
    pub fn cut_short(&mut self, tag: &str) {
        if let Some(p) = self.pending.iter_mut().find(|p| p.tag == tag) {
            p.cut_short = true;
        }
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

    /// What was said and is written down, but not delivered yet.
    pub fn words(&self) -> String {
        self.pending.iter().filter_map(|p| p.stage.words()).collect::<Vec<_>>().join("\n")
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
        let (mut changed, mut lost) = (false, false);
        let mut words = Vec::new();
        self.pending.retain_mut(|p| match p.route.check(current(&p.target), changes) {
            Decision::Retire => {
                // The recording in progress has no request yet; its end is
                // reported with the microphone's.
                lost |= self.requests.finish(&p.tag).is_some();
                words.extend(p.stage.words().map(str::to_owned));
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
        if lost {
            notices.push(Notice::Undelivered(words.join("\n")));
        }
        if changed || lost {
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
                self.undelivered = Some(p.stage.words().unwrap_or_default().to_owned());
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
        let Stage::Ready(mut transcript) = pending.stage else { return None };
        transcript.cut_short = pending.cut_short;
        transcript.agents = pending.agents;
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
        let taken = self.dictations.take(tag, |s| Route::read(engine, s), |wav, id| {
            self.api.post_bytes(tag, "/transcribe", wav, "audio/wav", &[("X-Hands-Free", "0"), ("X-Transcription-ID", id)]);
        });
        if let Some(words) = self.dictations.undelivered.take() {
            self.notices.extend([Notice::Undelivered(words), Notice::Changed]);
        }
        taken
    }
}
