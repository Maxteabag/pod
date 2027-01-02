//! One slot per recording, from Talk through the last UI turn. A response
//! can supply the transcript, never a new destination for it.

use clarp_core::{all_hosts, audio::Transcriptions, chat_key::names_teammate};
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
    /// None when it is for a teammate. The computer that writes it down has
    /// no part in that, and is not told.
    agent: Option<DictationAgent>,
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
        let teammate = names_teammate(session);
        // An agent waits for its computer to be back. A teammate does not.
        let primary = engine.verified_artifact_scope().filter(|_| !teammate || engine.connected());
        Some(Self {
            primary: primary.map(str::to_owned),
            connection,
            unnamed: engine.server_id().trim().is_empty(),
            peer,
            agent: if teammate { None } else { Some(engine.dictation_agent(session)?) },
        })
    }

    fn verified(&self) -> bool {
        self.primary.is_some() && self.peer.as_ref().is_none_or(|p| p.scope.is_some())
            && self.agent != Some(DictationAgent::Pending)
    }

    fn check(&self, now: Option<Self>, changes: &[Change]) -> Decision {
        let Some(now) = now else { return Decision::Retire };
        if !self.connection.same_client(&now.connection)
            || self.unnamed && self.connection != now.connection
            || now.primary.is_some() && self.primary != now.primary
            || now.agent != Some(DictationAgent::Pending) && self.agent != now.agent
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
}

pub(crate) enum Said {
    Words(Transcript),
    /// Nobody wrote it down. Only a teammate can listen to it.
    Sound(Vec<u8>),
}

/// What was said, and to whom.
pub(crate) struct Delivery {
    /// The chat, as the window names it.
    pub target: String,
    pub what: Said,
    /// The end is missing, or words were expected and none came: whoever said
    /// it decides what becomes of it.
    pub to_draft: bool,
    /// An agent had the app send it.
    pub agents: bool,
}

pub(super) enum Stage {
    Recording,
    Upload { wav: Vec<u8>, id: String },
    /// `wav` is what a teammate gets when no words come of it, and empty for
    /// an agent.
    Posted { id: String, wav: Vec<u8> },
    Ready(Transcript),
    Sound(Vec<u8>),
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
    /// None when no computer writes it down, and a teammate gets the
    /// recording itself.
    route: Option<Route>,
    stage: Stage,
    waiting: bool,
    to_draft: bool,
    /// An agent had the app send it: whoever ends it sends it, and where it
    /// ends by itself, whoever began it.
    agents: bool,
}

impl Pending {
    fn for_teammate(&self) -> bool {
        names_teammate(&self.target)
    }

    /// Nobody writes it down any more. Words that are there stay words. True
    /// when they were still expected, and the recording can be delivered.
    fn as_it_was_said(&mut self) -> bool {
        self.route = None;
        let (stage, expected) = match std::mem::replace(&mut self.stage, Stage::Recording) {
            Stage::Upload { wav, .. } => (Stage::Sound(wav), true),
            Stage::Posted { wav, .. } => {
                self.to_draft = true;
                (Stage::Sound(wav), true)
            }
            stage => (stage, false),
        };
        self.stage = stage;
        expected
    }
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

    /// Whether a computer writes down what is being recorded.
    pub fn written_down(&self) -> bool {
        self.pending.iter().any(|p| p.tag == self.recording && p.route.is_some())
    }

    fn capture(&mut self, session: &str, route: Option<Route>) {
        let route = route.filter(Route::verified);
        // An agent can only read what it is told.
        if session.is_empty() || route.is_none() && !names_teammate(session) { return; }
        self.pending.push(Pending {
            tag: self.recording.clone(),
            target: session.to_owned(),
            route,
            stage: Stage::Recording,
            waiting: false,
            to_draft: false,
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
            p.to_draft = true;
        }
    }

    pub fn posted(&self, tag: &str) -> Option<(String, String)> {
        let p = self.pending.iter().find(|p| p.tag == tag)?;
        let Stage::Posted { id, .. } = &p.stage else { return None };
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

    /// What was said to agents and is written down, but not delivered yet.
    pub fn words(&self) -> String {
        self.pending.iter().filter(|p| !p.for_teammate()).filter_map(|p| p.stage.words()).collect::<Vec<_>>().join("\n")
    }

    /// No words come of it. True when a teammate can have the recording.
    pub fn failed(&mut self, tag: &str) -> bool {
        self.pending.iter_mut().find(|p| p.tag == tag && p.for_teammate()).is_some_and(Pending::as_it_was_said)
    }

    /// The recording `tag` was being written down as it was spoken, and its
    /// last words don't come any more. A teammate can have it all the same.
    pub fn given_up(&mut self, tag: &str, wav: Vec<u8>) {
        if let Some(p) = self.pending.iter_mut().find(|p| p.tag == tag && p.for_teammate()) {
            p.stage = Stage::Posted { id: String::new(), wav };
        }
    }

    /// The computer is another one now. What was said to agents went with it:
    /// true when there was any.
    pub fn clear(&mut self, notices: &mut Vec<Notice>) -> bool {
        let (mut dropped, recording) = (false, &self.recording);
        self.pending.retain_mut(|p| {
            // A recording that ended, and whose sound nobody gave back.
            let gone = !p.for_teammate() || p.tag != *recording && matches!(p.stage, Stage::Recording);
            if gone {
                dropped |= self.requests.finish(&p.tag).is_some();
            } else if p.as_it_was_said() {
                notices.push(Notice::Dictation(p.tag.clone()));
            }
            !gone
        });
        dropped
    }

    // Live final, live fallback and direct batch all carry the original
    // client tag. Only a posted batch can complete a second transition.
    pub fn stage(&mut self, tag: &str, target: &str, stage: Stage, notices: &mut Vec<Notice>) {
        let Some(index) = self.pending.iter().position(|p| p.tag == tag && p.target == target) else { return };
        match (&self.pending[index].stage, &stage) {
            (Stage::Recording, Stage::Upload { .. } | Stage::Ready(_)) => self.requests.start(tag, target),
            (Stage::Posted { .. }, Stage::Ready(_)) => {}
            _ => return,
        }
        // Resume suspended results in arrival order, using their existing
        // request slots. No recording begun without a verified route can join.
        let mut pending = self.pending.remove(index);
        pending.stage = stage;
        if pending.route.is_none() {
            pending.as_it_was_said();
        }
        self.pending.push(pending);
        notices.push(Notice::Dictation(tag.to_owned()));
    }

    // Observe replacement even between capture and the reply, or between
    // two UI turns. A later switch back cannot restore a retired recording.
    fn observe(&mut self, current: impl Fn(&str) -> Option<Route>, changes: &[Change], notices: &mut Vec<Notice>) {
        let (mut changed, mut lost) = (false, false);
        let mut words = Vec::new();
        self.pending.retain_mut(|p| match p.route.as_ref().map_or(Decision::Current, |route| route.check(current(&p.target), changes)) {
            Decision::Retire if p.for_teammate() => {
                if p.as_it_was_said() {
                    notices.push(Notice::Dictation(p.tag.clone()));
                    changed = true;
                }
                true
            }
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
    ) -> Option<Delivery> {
        let index = self.pending.iter().position(|p| p.tag == tag)?;
        let p = &mut self.pending[index];
        if matches!(p.stage, Stage::Recording | Stage::Posted { .. }) { return None; }
        match p.route.as_ref().map_or(Decision::Current, |route| route.check(current(&p.target), &[])) {
            Decision::Wait | Decision::Retire if p.for_teammate() => {
                p.as_it_was_said();
            }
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
        let teammate = p.for_teammate();
        if let Stage::Upload { wav, id } = &mut p.stage {
            let kept = if teammate { wav.clone() } else { Vec::new() };
            upload(std::mem::take(wav), id);
            p.stage = Stage::Posted { id: std::mem::take(id), wav: kept };
            return None;
        }
        let pending = self.pending.remove(index);
        let session = self.requests.finish(tag)?;
        let what = match pending.stage {
            Stage::Ready(transcript) => Said::Words(transcript),
            Stage::Sound(wav) => Said::Sound(wav),
            _ => return None,
        };
        (session == pending.target).then_some(Delivery { target: session, what, to_draft: pending.to_draft, agents: pending.agents })
    }
}

impl Audio {
    pub(crate) fn recheck_dictations(&mut self, engine: &Engine, changes: &[Change]) {
        self.dictations.observe(|s| Route::read(engine, s), changes, &mut self.notices);
        if self.recording && !self.dictations.written_down() {
            // It goes on for a teammate, and nobody writes it down.
            self.live.cancel_recording();
        }
        if self.recording && !self.dictations.capturing() {
            // The original destination disappeared. Do not keep a microphone
            // lease or stream audio that can no longer be delivered there.
            self.cancel_recording();
            // i18n: the original chat lost its verified connection during dictation
            self.notices.push(Notice::Error(clarp_core::tr!("Could not send. Check the connection and try again.")));
        }
    }

    /// The caller keeps the same engine borrow through the send.
    pub(crate) fn take_dictation(&mut self, engine: &Engine, tag: &str) -> Option<Delivery> {
        let taken = self.dictations.take(tag, |s| Route::read(engine, s), |wav, id| {
            self.api.post_bytes(tag, "/transcribe", wav, "audio/wav", &[("X-Hands-Free", "0"), ("X-Transcription-ID", id)]);
        });
        if let Some(words) = self.dictations.undelivered.take() {
            self.notices.extend([Notice::Undelivered(words), Notice::Changed]);
        }
        taken
    }
}
