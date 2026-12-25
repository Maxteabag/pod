//! Voice replies and dictation (the Qt app's `AudioController`): plays
//! announced clips and sends recordings to `/transcribe`. The queue, sources
//! and acknowledgements are `clarp_core::audio::Player`; this runs its
//! effects over its own Host client and an `AudioOutput`, on the UI thread.
//! What the window must act on comes out as `Notice`s.

use std::cell::RefCell;
use std::time::Duration;

use clarp_core::audio::{Effect, Output, PENDING_PLAYBACK_MS, PLAYBACK_RATE, Playback, Player, RecordingLease};
use clarp_core::json::{self, Object};
use clarp_net::{ApiClient, ApiReply};
use serde_json::Value;
use url::Url;

use super::audio_coordinator::{self, Coordinator};
use super::audio_output::{self, AudioOutput, OutputEvent};
use super::live_dictation::{FINAL_TIMEOUT, FinishOutcome, LiveDictation, LiveOutcome};

mod dictation;
use dictation::{Dictations, Stage, Transcript};

/// What the audio asks of the window.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// The shared journal (another window, or MPRIS) changed mute.
    Muted(bool),
    Error(String),
    /// Recheck the destination before uploading or delivering a dictation.
    Dictation(String),
    /// Recording, transcribing or playback changed: redraw and publish.
    Changed,
}

pub struct Audio {
    speech_rate: f64,
    auto_play: bool,
    player: Player,
    /// Elects one player across windows.
    coordinator: Option<Coordinator>,
    /// The owner's state, shown while another window plays.
    remote: clarp_core::audio_journal::State,
    output: Box<dyn AudioOutput>,
    /// Bumped whenever the output is stopped, so a stopped clip's late
    /// events are ignored.
    output_generation: u64,
    api: ApiClient,
    base: Option<Url>,
    token: String,
    /// The download the player waits for.
    download_tag: String,
    next_tag: u64,
    dictations: Dictations,
    lease: RecordingLease,
    capture: Option<super::audio_input::Recording>,
    recording: bool,
    recording_session: String,
    /// Host WebSocket path when live streaming transcription is active.
    live_path: Option<String>,
    live: LiveDictation,
    notices: Vec<Notice>,
    /// An artifact's audio the user plays (a card's Play), beside the
    /// voice queue, which waits while it plays.
    media: Option<Media>,
    /// The artifact whose audio last played to its end, until audio is played again.
    ended: Option<String>,
}

/// How an artifact's audio is going.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaState {
    Preparing,
    Playing,
    Paused,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct Media {
    pub artifact: String,
    pub state: MediaState,
    /// Played before the current stretch, and when that began.
    pub played: Duration,
    pause_on_start: bool,
    rate: f64,
    pub since: Option<std::time::Instant>,
    tag: String,
    pub(crate) generation: u64,
}

impl Media {
    /// Seconds played so far.
    pub fn position(&self) -> Duration {
        self.played.saturating_add(self.since.map(|s| Duration::try_from_secs_f64(s.elapsed().as_secs_f64() * self.rate).unwrap_or(Duration::MAX)).unwrap_or_default())
    }
}

thread_local! {
    static AUDIO: RefCell<Option<Audio>> = const { RefCell::new(None) };
}

/// Runs `act` on the audio, then hands its notices to the window on the
/// next turn of the event loop: `with` is called from inside a refresh
/// (the key hints read the audio's state), and the window taking a notice
/// in at once would refresh again inside it (#830).
pub fn with<R>(act: impl FnOnce(&mut Audio) -> R) -> Option<R> {
    let (result, notices) = AUDIO.with(|audio| {
        let mut audio = audio.borrow_mut();
        let audio = audio.as_mut()?;
        let result = act(audio);
        let notices = (!audio.notices.is_empty()).then(|| (audio.api.reply_scope(), std::mem::take(&mut audio.notices)));
        Some((result, notices))
    })?;
    if let Some((scope, mut notices)) = notices {
        slint::Timer::single_shot(Duration::ZERO, move || {
            // A transcription can become a send on this second UI turn.
            // Only global preferences and redraws survive an endpoint change.
            let current = AUDIO.with(|slot| slot.borrow().as_ref().is_some_and(|audio| scope == audio.api.reply_scope()));
            if !current {
                notices.retain(|notice| matches!(notice, Notice::Muted(_) | Notice::Changed));
            }
            if !notices.is_empty() {
                crate::audio_notices(notices);
            }
        });
    }
    Some(result)
}

/// Queues `act` onto the UI thread (from the runtime or a device thread).
fn later(act: impl FnOnce(&mut Audio) + Send + 'static) {
    if let Err(error) = slint::invoke_from_event_loop(move || {
        with(act);
    }) {
        eprintln!("clarp-slint audio: dropped an event: {error}");
    }
}

/// Creates the audio for this window (once, on the UI thread).
pub fn start(muted: bool) {
    let api = ApiClient::new_scoped(super::runtime::handle(), |scope, reply| {
        later(move |audio| {
            if scope == audio.api.reply_scope() {
                audio.handle_reply(reply);
            }
        });
    });
    let coordinator = Coordinator::new(std::sync::Arc::new(move |event| later(move |audio| audio.coordinator_event(event))));
    let mut audio = Audio {
        speech_rate: PLAYBACK_RATE,
        auto_play: true,
        player: Player::default(),
        coordinator: Some(coordinator),
        remote: clarp_core::audio_journal::State::default(),
        output: audio_output::select(),
        output_generation: 0,
        api,
        base: None,
        token: String::new(),
        download_tag: String::new(),
        next_tag: 0,
        dictations: Dictations::default(),
        lease: RecordingLease::new(None),
        capture: None,
        recording: false,
        recording_session: String::new(),
        live_path: None,
        live: LiveDictation::default(),
        notices: Vec::new(),
        media: None,
        ended: None,
    };
    audio.set_muted(muted);
    AUDIO.with(|slot| *slot.borrow_mut() = Some(audio));
    pending_playback_after();
}

/// Stops everything as the window closes.
pub fn stop() {
    AUDIO.with(|slot| {
        if let Some(mut audio) = slot.borrow_mut().take() {
            if let Some(coordinator) = audio.coordinator.take() {
                coordinator.stop();
            }
            audio.output.stop();
            audio.live.cancel_all();
            if let Some(capture) = audio.capture.take() {
                capture.cancel();
            }
            audio.lease.release();
        }
    });
}

/// Queued clips retry on a timer: a recording may have ended meanwhile.
fn pending_playback_after() {
    super::runtime::after(Duration::from_millis(PENDING_PLAYBACK_MS), || {
        later(|audio| {
            let hold = audio.hold();
            let coordinator = audio.coordinator.clone();
            let mut begin = |event: &Object| coordinator.as_ref().is_some_and(|c| c.begin(event));
            let effects = audio.player.start_next(hold, &mut begin);
            audio.apply(effects);
            pending_playback_after();
        });
    });
}

impl Audio {
    pub fn recording(&self) -> bool {
        self.recording
    }
    /// Dictations still being transcribed, for any chat.
    pub fn transcriptions_in_flight(&self) -> i32 {
        self.dictations.requests.in_flight()
    }

    /// The chat the recording in progress is for.
    pub fn recording_target(&self) -> String {
        self.recording_session.clone()
    }
    /// Real-time live transcript preview for `session` while recording, if active.
    pub fn live_transcript_for_session(&self, session: &str) -> String {
        self.live.preview_for_session(session)
    }
    /// Enables or disables live WebSocket dictation (`WS /transcribe/live`) for
    /// future recordings on the active Host.
    pub fn set_live_transcription_path(&mut self, path: Option<String>) {
        self.live_path = path;
    }
    pub fn transcriptions_for_session(&self, session: &str) -> i32 {
        self.dictations.requests.for_session(session)
    }
    /// Another window owns playback: show what it plays.
    fn remote_view(&self) -> bool {
        self.coordinator.as_ref().is_some_and(|c| c.configured() && !c.owner())
    }
    pub fn playing(&self) -> bool {
        if self.remote_view() { self.remote.playing } else { self.player.output() == Output::Playing }
    }
    pub fn paused(&self) -> bool {
        if self.remote_view() { self.remote.paused } else { self.player.output() == Output::Paused }
    }
    /// Number of announced voice clips waiting in the audio queue.
    pub fn queued_clips(&self) -> usize {
        if self.remote_view() { 0 } else { self.player.queued() }
    }
    /// Playing, paused, and whether there is a clip to control, as MPRIS
    /// shows them.
    #[cfg(target_os = "linux")]
    pub fn playback_state(&self) -> super::mpris::Status {
        let available = if self.remote_view() { self.remote.available } else { self.player.has_current() };
        super::mpris::Status { playing: self.playing(), paused: self.paused(), available }
    }

    /// Clips wait while the microphone is in use, another window plays, or
    /// an artifact's audio plays here.
    fn hold(&self) -> bool {
        let media = self.media.as_ref().is_some_and(|m| matches!(m.state, MediaState::Preparing | MediaState::Playing | MediaState::Paused));
        media || self.lease.busy() || !self.coordinator.as_ref().is_some_and(Coordinator::owner)
    }

    /// The artifact audio playing, paused or failed, if any.
    pub fn media(&self) -> Option<&Media> {
        self.media.as_ref()
    }

    /// Whether this artifact's audio played to its end, and was not stopped before it.
    pub fn media_ended(&self, artifact: &str) -> bool {
        self.ended.as_deref() == Some(artifact)
    }

    /// A card's Play/Pause: pauses or resumes its audio, or (again after
    /// a failure) fetches it from the Host and plays it, stopping speech.
    pub fn toggle_media(&mut self, artifact: &str, path: &str) {
        if let Some(media) = self.media.as_mut().filter(|m| m.artifact == artifact) {
            match media.state {
                MediaState::Playing => {
                    media.played = media.position();
                    media.since = None;
                    media.state = MediaState::Paused;
                    self.output.pause();
                    self.notices.push(Notice::Changed);
                    return;
                }
                MediaState::Paused => {
                    media.since = Some(std::time::Instant::now());
                    media.state = MediaState::Playing;
                    self.output.resume();
                    self.notices.push(Notice::Changed);
                    return;
                }
                MediaState::Preparing => return,
                MediaState::Failed(_) => {}
            }
        }
        let effects = self.player.silence();
        self.apply(effects);
        self.output_generation += 1;
        self.output.stop();
        self.ended = None;
        let tag = self.tag("media-download");
        self.api.get_bytes(&tag, path);
        self.media = Some(Media {
            artifact: artifact.to_owned(),
            state: MediaState::Preparing,
            played: Duration::ZERO,
            pause_on_start: false,
            rate: 1.0,
            since: None,
            tag,
            generation: self.output_generation,
        });
        self.notices.push(Notice::Changed);
    }

    pub(crate) fn pause_while_loading(&mut self, key: &str, paused: bool) -> bool {
        let Some(media) = self.media.as_mut().filter(|m| m.artifact == key
            && m.generation == self.output_generation && matches!(m.state, MediaState::Preparing)) else { return false };
        media.pause_on_start = paused;
        if media.tag.is_empty() {
            if paused { self.output.pause() } else { self.output.resume() }
        }
        true
    }

    pub fn set_media_rate(&mut self, artifact: &str, rate: f64) {
        let Some(media) = self.media.as_mut().filter(|m| m.artifact == artifact && m.generation == self.output_generation) else { return };
        if media.rate == rate || !rate.is_finite() || rate <= 0.0 || rate > f32::MAX as f64 { return; }
        media.played = media.position();
        media.since = media.since.map(|_| std::time::Instant::now());
        media.rate = rate;
        if matches!(media.state, MediaState::Playing | MediaState::Paused) || media.tag.is_empty() && matches!(media.state, MediaState::Preparing) {
            self.output.set_rate(rate);
        }
    }

    pub fn seek_media_to(&mut self, artifact: &str, to: Duration) {
        let Some(media) = self.media.as_mut().filter(|m| m.artifact == artifact && m.generation == self.output_generation && !matches!(m.state, MediaState::Failed(_))) else { return };
        media.played = to;
        if media.since.is_some() {
            media.since = Some(std::time::Instant::now());
        }
        if media.tag.is_empty() { self.output.seek(to); }
        self.notices.push(Notice::Changed);
    }

    /// S on a card: stops its clip (playing, paused or preparing).
    pub fn stop_media(&mut self, artifact: &str) {
        if !self.media.as_ref().is_some_and(|m| m.artifact == artifact) {
            return;
        }
        self.media = None;
        self.output_generation += 1;
        self.output.stop();
        self.notices.push(Notice::Changed);
    }

    fn media_event(&mut self, generation: u64, event: OutputEvent) {
        let Some(media) = self.media.as_mut().filter(|m| m.generation == generation && generation == self.output_generation) else { return };
        match event {
            OutputEvent::Started => {
                if media.pause_on_start {
                    media.state = MediaState::Paused;
                } else {
                    media.state = MediaState::Playing;
                    media.since = Some(std::time::Instant::now());
                }
            }
            OutputEvent::Ended { result: Ok(()), .. } => {
                self.ended = self.media.take().map(|media| media.artifact);
                self.output_generation += 1;
            }
            OutputEvent::Ended { result: Err(error), .. } => {
                eprintln!("clarp-slint audio: an artifact's audio failed: {error}");
                // i18n: audio card and voice replies: the audio could not be played
                media.state = MediaState::Failed(clarp_core::tr!("Couldn't play audio"));
                media.since = None;
                self.output_generation += 1;
            }
        }
        self.notices.push(Notice::Changed);
    }

    fn tag(&mut self, kind: &str) -> String {
        self.next_tag += 1;
        format!("{kind}:{}", self.next_tag)
    }

    /// The Host this plays from and transcribes with; None stops everything.
    /// A different Host or account drops pending dictations.
    pub fn set_endpoint(&mut self, base: Option<Url>, token: &str) {
        if self.base != base || self.token != token {
            self.cancel_recording();
            self.live.cancel_all();
            self.live_path = None;
            if self.dictations.clear() {
                self.notices.push(Notice::Changed);
            }
            let effects = self.player.reset();
            self.apply(effects);
            // An unchanged Host keeps pending dictations and downloads.
            // Reinstalling its client would discard their replies.
            if let Some(url) = base.clone() {
                self.api.set_endpoint(url, token);
            } else {
                self.api.retire_media();
            }
        }
        let effects = self.player.set_base(base.clone());
        self.apply(effects);
        let scope = base.as_ref().filter(|_| !token.is_empty()).map(|url| {
            let mut url = url.clone();
            if !url.path().ends_with('/') {
                let path = format!("{}/", url.path());
                url.set_path(&path);
            }
            url.set_query(None);
            url.set_fragment(None);
            format!("{url}\0{token}")
        });
        let muted = self.player.muted();
        if let Some(coordinator) = self.coordinator.as_ref() {
            match scope {
                Some(scope) => coordinator.configure(&scope, muted),
                None => coordinator.stop(),
            }
        }
        self.base = base;
        self.token = token.to_owned();
    }

    /// Mute belongs to the shared journal once coordinated.
    pub fn set_muted(&mut self, muted: bool) {
        if let Some(coordinator) = self.coordinator.as_ref().filter(|c| c.configured()) {
            coordinator.command("mute", muted, false);
            return;
        }
        let changed = self.player.muted() != muted;
        let effects = self.player.set_muted(muted);
        self.apply(effects);
        if changed {
            self.notices.push(Notice::Muted(muted));
        }
    }

    pub fn speech_preferences(&mut self, rate: f64, auto: bool) {
        if self.speech_rate != rate && self.media.is_none() { self.output.set_rate(rate); }
        self.speech_rate = rate;
        self.auto_play = auto;
    }

    pub fn enqueue_clip(&mut self, event: Object) {
        if !self.auto_play { return; }
        let clip = clarp_core::protocol::AudioClip::from_json(&event);
        if clip.preferred_source().is_empty() {
            return;
        }
        if let Some(coordinator) = self.coordinator.as_ref() {
            coordinator.submit(event);
        }
    }

    /// A clip the journal gave this window, as owner.
    fn enqueue_owned(&mut self, event: Object) {
        if !self.coordinator.as_ref().is_some_and(Coordinator::owner) {
            return;
        }
        let hold = self.hold();
        let coordinator = self.coordinator.clone();
        let mut begin = |event: &Object| coordinator.as_ref().is_some_and(|c| c.begin(event));
        let effects = self.player.enqueue(event, hold, &mut begin);
        self.apply(effects);
    }

    fn coordinator_event(&mut self, event: audio_coordinator::Event) {
        use audio_coordinator::Event;
        match event {
            Event::ClipReady(event) => self.enqueue_owned(event),
            Event::Command(action) => {
                let effects = self.player_command(&action);
                self.apply(effects);
            }
            Event::State(state) => {
                if self.player.muted() != state.muted {
                    let owner = self.coordinator.as_ref().is_some_and(Coordinator::owner);
                    let effects = self.player.set_muted(state.muted);
                    if owner {
                        self.apply(effects);
                    }
                    self.notices.push(Notice::Muted(state.muted));
                }
                let owner = self.coordinator.as_ref().is_some_and(Coordinator::owner);
                let shown = clarp_core::audio_journal::State { muted: false, ..state };
                if !owner && self.remote != shown {
                    self.remote = shown;
                    self.notices.push(Notice::Changed);
                }
            }
            Event::Ownership(owner) => {
                if !owner {
                    let effects = self.player.reset();
                    self.apply(effects);
                    self.remote = clarp_core::audio_journal::State::default();
                }
                self.notices.push(Notice::Changed);
            }
            Event::Error(message) => self.notices.push(Notice::Error(message)),
        }
    }

    fn player_command(&mut self, action: &str) -> Vec<Effect> {
        match action {
            "stop" => self.player.silence(),
            "pause" => self.player.pause(),
            "resume" => self.player.resume(),
            "toggle" => self.player.toggle(),
            other => {
                eprintln!("clarp-slint audio: unknown playback command {other}");
                Vec::new()
            }
        }
    }

    fn apply(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Ack(body) => {
                    let tag = self.tag("clip-ack");
                    self.api.post_json(&tag, "/clips/ack", Value::Object(body), None);
                }
                Effect::Download(url) => {
                    let tag = self.tag("clip-download");
                    self.download_tag = tag.clone();
                    self.api.get_bytes(&tag, url.as_str());
                }
                Effect::Play(playback) => {
                    let generation = self.output_generation;
                    let events = std::sync::Arc::new(move |event: OutputEvent| later(move |audio| audio.output_event(generation, event)));
                    self.output.play(playback, self.speech_rate, events);
                }
                Effect::StopOutput => {
                    self.output_generation += 1;
                    self.download_tag.clear();
                    self.output.stop();
                }
                Effect::PauseOutput => self.output.pause(),
                Effect::ResumeOutput => self.output.resume(),
                Effect::Finished(event) => {
                    if let Some(coordinator) = self.coordinator.as_ref() {
                        coordinator.finish(&event);
                    }
                }
                Effect::Changed => {
                    let (playing, paused, available) = (self.playing(), self.paused(), self.player.has_current());
                    if let Some(coordinator) = self.coordinator.as_ref() {
                        coordinator.publish(playing, paused, available);
                    }
                    self.notices.push(Notice::Changed);
                }
                Effect::Error(message) => self.notices.push(Notice::Error(message)),
            }
        }
    }

    fn output_event(&mut self, generation: u64, event: OutputEvent) {
        if generation != self.output_generation {
            return;
        }
        let hold = self.hold();
        let coordinator = self.coordinator.clone();
        let mut begin = |event: &Object| coordinator.as_ref().is_some_and(|c| c.begin(event));
        let effects = match event {
            OutputEvent::Started => self.player.started(),
            OutputEvent::Ended { result, missing_backend } => {
                self.output_generation += 1;
                self.player.ended(result, missing_backend, hold, &mut begin)
            }
        };
        self.apply(effects);
    }

    fn handle_reply(&mut self, reply: ApiReply) {
        let media_tag = self.media.as_ref().map(|m| m.tag.clone()).unwrap_or_default();
        match reply {
            ApiReply::Bytes { tag, bytes, .. } if !media_tag.is_empty() && tag == media_tag => {
                let generation = self.output_generation;
                if let Some(media) = self.media.as_mut() {
                    media.tag.clear();
                    media.generation = generation;
                    crate::playback::audio_downloaded(&media.artifact, generation, &bytes);
                }
                let events = std::sync::Arc::new(move |event: OutputEvent| later(move |audio| audio.media_event(generation, event)));
                let rate = self.media.as_ref().map_or(1.0, |m| m.rate);
                self.output.play(Playback::Media { bytes }, rate, events);
                if let Some(media) = &self.media {
                    if !media.played.is_zero() { self.output.seek(media.played); }
                    if media.pause_on_start { self.output.pause(); }
                }
            }
            ApiReply::Failed { tag, message, status } if !media_tag.is_empty() && tag == media_tag => {
                eprintln!("clarp-slint audio: an artifact's audio could not be fetched: {message} ({status})");
                if let Some(media) = self.media.as_mut() {
                    media.tag.clear();
                    // i18n: audio card: the audio could not be loaded
                    media.state = MediaState::Failed(clarp_core::tr!("Couldn't prepare audio"));
                }
                self.notices.push(Notice::Changed);
            }
            ApiReply::Bytes { tag, bytes, .. } if tag == self.download_tag => {
                self.download_tag.clear();
                let effects = self.player.downloaded(Ok(bytes));
                self.apply(effects);
            }
            ApiReply::Failed { tag, message, status } if tag == self.download_tag => {
                self.download_tag.clear();
                eprintln!("clarp-slint audio: {tag} failed ({status}): {message}");
                let error = clarp_core::failure_text::plain(&message, status);
                let effects = self.player.downloaded(Err(error));
                self.apply(effects);
            }
            ApiReply::Json { tag, object } if tag.starts_with("transcribe:") => self.transcribed(&tag, Ok(&object)),
            ApiReply::Failed { tag, message, status } if tag.starts_with("transcribe:") => {
                eprintln!("clarp-slint audio: {tag} failed ({status}): {message}");
                let error = clarp_core::failure_text::plain(&message, status);
                self.transcribed(&tag, Err(error));
            }
            ApiReply::Failed { tag, message, .. } if tag.starts_with("clip-ack:") => {
                eprintln!("clarp-slint audio: {tag} failed: {message}");
            }
            // Acks, and downloads of clips that were stopped meanwhile.
            _ => {}
        }
    }

    // ---- dictation -----------------------------------------------------------

    fn transcribe_recording(&mut self, tag: &str, wav: Vec<u8>, target_session: &str, existing_id: Option<String>) {
        let id = existing_id.filter(|id| !id.is_empty()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        self.dictations.stage(tag, target_session, Stage::Upload { wav, id }, &mut self.notices);
        self.notices.push(Notice::Changed);
    }

    fn apply_live_outcome(&mut self, tag: &str, outcome: LiveOutcome) {
        match outcome {
            LiveOutcome::None => {}
            LiveOutcome::Changed => self.notices.push(Notice::Changed),
            LiveOutcome::Committed { result, target_session } => {
                // A final can precede Stop. Its stream has already closed.
                // End only that capture before advancing its delivery slot.
                if self.recording && self.dictations.recording == tag {
                    let (_, target) = self.release_microphone();
                    if target != target_session {
                        self.dictations.cancel(tag);
                        self.notices.push(Notice::Changed);
                        return;
                    }
                }
                let text = result.text.trim().to_owned();
                if !text.is_empty() {
                    self.dictations.stage(tag, &target_session, Stage::Ready(Transcript {
                        text,
                        trace: result.trace_id,
                        transcription: result.transcription_id,
                        hands_free: false,
                    }), &mut self.notices);
                } else {
                    self.dictations.cancel(tag);
                }
                self.notices.push(Notice::Changed);
            }
            LiveOutcome::FallbackToBatch { wav, target_session, transcription_id } => {
                self.transcribe_recording(tag, wav, &target_session, Some(transcription_id));
            }
        }
    }

    fn handle_live_event(&mut self, tag: &str, event: clarp_net::live_transcribe::LiveEvent) {
        let outcome = self.live.handle_event(tag, event, &mut self.dictations.requests);
        self.apply_live_outcome(tag, outcome);
    }

    fn handle_live_timeout(&mut self, tag: &str) {
        let outcome = self.live.handle_timeout(tag, &mut self.dictations.requests);
        self.apply_live_outcome(tag, outcome);
    }

    fn transcribed(&mut self, tag: &str, result: Result<&Object, String>) {
        let Some((target, id)) = self.dictations.posted(tag) else { return };
        match result {
            Err(error) => {
                self.dictations.cancel(tag);
                self.notices.push(Notice::Error(error));
            }
            Ok(object) => {
                let text = json::string(object, "text").trim().to_owned();
                if text.is_empty() {
                    self.dictations.cancel(tag);
                } else {
                    let returned = json::string(object, "transcription_id");
                    self.dictations.stage(tag, &target, Stage::Ready(Transcript {
                        text,
                        trace: json::string(object, "trace_id"),
                        transcription: if returned.is_empty() { id } else { returned },
                        hands_free: object.get("hands_free").and_then(Value::as_bool).unwrap_or(false),
                    }), &mut self.notices);
                }
            }
        }
        self.notices.push(Notice::Changed);
    }

    pub fn cancel_transcriptions_for_session(&mut self, session: &str) {
        self.live.cancel_session(session);
        if self.dictations.cancel_session(session) {
            self.notices.push(Notice::Changed);
        }
    }

    // ---- recording -----------------------------------------------------------

    /// Talk (Ctrl+Shift+Space): starts recording for `session`, or stops
    /// and sends a recording in progress.
    pub fn toggle_recording_for_session(&mut self, session: &str) {
        if self.recording {
            self.stop_recording();
            return;
        }
        if session.is_empty() {
            return;
        }
        self.recording_session = session.to_owned();
        self.start_recording();
    }

    fn start_recording(&mut self) {
        if self.recording {
            return;
        }
        let session = self.recording_session.clone();
        if !self.lease.acquire(&session) {
            self.recording_session.clear();
            // i18n: dictation error: another window records already
            self.notices.push(Notice::Error(clarp_core::tr!("Another Pod window is recording. Stop that recording before starting here.")));
            return;
        }
        if !self.dictations.start(&session) {
            // Report a missing route before taking any audio or stopping speech.
            self.cancel_recording();
            // i18n: the selected chat has no verified connection for dictation
            self.notices.push(Notice::Error(clarp_core::tr!("Could not send. Check the connection and try again.")));
            return;
        }
        self.quiet();
        let live_pipe = match (self.base.clone(), self.live_path.clone()) {
            (Some(base), Some(path)) if !self.token.is_empty() => Some(self.live.start(
                base,
                self.token.clone(),
                path,
                session.clone(),
                self.dictations.recording.clone(),
                move |tag, event| later(move |audio| audio.handle_live_event(&tag, event)),
            )),
            _ => None,
        };
        match super::audio_input::start(live_pipe) {
            Ok(capture) => {
                self.capture = Some(capture);
                self.recording = true;
                self.notices.push(Notice::Changed);
            }
            Err(message) => {
                self.cancel_recording();
                self.notices.push(Notice::Error(message));
            }
        }
    }

    /// Stops recording and sends the audio to the chat it was recorded for.
    fn stop_recording(&mut self) {
        if !self.recording {
            return;
        }
        let Some(capture) = self.capture.take() else { return };
        let (pcm, format) = capture.finish();
        let (recording, target) = self.release_microphone();
        self.notices.push(Notice::Changed);
        let wav = clarp_core::audio::encode_wav(&pcm, format);
        if wav.len() <= clarp_core::audio::MIN_WAV_BYTES {
            self.dictations.cancel(&recording);
            self.live.cancel_recording();
            // i18n: dictation error: the recording was too short to send
            self.notices.push(Notice::Error(clarp_core::tr!("Recording was too short")));
            return;
        }
        match self.live.finish_recording(wav, &target, &mut self.dictations.requests, |tag| {
            super::runtime::after(FINAL_TIMEOUT, move || {
                later(move |audio| audio.handle_live_timeout(&tag));
            });
        }) {
            FinishOutcome::WaitingForFinal => {
                self.notices.push(Notice::Changed);
            }
            FinishOutcome::UseBatch { wav, target_session, transcription_id } => {
                self.transcribe_recording(&recording, wav, &target_session, transcription_id);
            }
            FinishOutcome::AlreadyDone => self.dictations.cancel(&recording),
        }
    }

    fn release_microphone(&mut self) -> (String, String) {
        if let Some(capture) = self.capture.take() {
            capture.cancel();
        }
        self.recording = false;
        self.recording_session.clear();
        (std::mem::take(&mut self.dictations.recording), self.lease.release())
    }

    pub fn cancel_recording(&mut self) {
        let was = self.recording;
        self.live.cancel_recording();
        let (recording, _) = self.release_microphone();
        self.dictations.cancel(&recording);
        if was {
            self.notices.push(Notice::Changed);
        }
    }

    /// The reader's Stop voice: stops speech in whichever window plays it.
    pub fn silence(&mut self) {
        self.playback_command("stop");
    }

    /// Stops speech because something else began (a recording or video
    /// started); never reports a failed hand-over, since the reader pressed
    /// no playback control.
    pub fn quiet(&mut self) {
        self.control("stop", false);
    }

    /// "stop", "pause", "resume" or "toggle", in whichever window plays,
    /// pressed by the reader.
    pub fn playback_command(&mut self, action: &str) {
        self.control(action, true);
    }

    fn control(&mut self, action: &str, asked: bool) {
        if let Some(coordinator) = self.coordinator.as_ref().filter(|c| c.configured()) {
            coordinator.command(action, false, asked);
            return;
        }
        let effects = self.player_command(action);
        self.apply(effects);
    }
}
