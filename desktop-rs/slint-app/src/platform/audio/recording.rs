//! The microphone: who holds it, and what becomes of a recording when it is let go.
use super::*;

impl Audio {
    pub(super) fn start_recording(&mut self) {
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
        if let Some(app) = crate::app() {
            app.engine.borrow().warm_on_intent(&clarp_core::chat_key::Session::new(&session));
        }
        self.quiet();
        let live_pipe = match (self.base.clone(), self.live_path.clone()) {
            (Some(base), Some(path)) if !self.token.is_empty() && self.dictations.written_down() => Some(self.live.start(
                base,
                self.token.clone(),
                path,
                session.clone(),
                self.dictations.recording.clone(),
                move |tag, event| later(move |audio| audio.handle_live_event(&tag, event)),
            )),
            _ => None,
        };
        let tag = self.dictations.recording.clone();
        match super::super::audio_input::start(live_pipe, move || later(move |audio| audio.microphone_lost(&tag))) {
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
    pub(super) fn stop_recording(&mut self) {
        if !self.recording {
            return;
        }
        let Some(capture) = self.capture.take() else { return };
        let (pcm, format) = capture.finish();
        let (recording, target) = self.release_microphone();
        self.notices.push(Notice::Changed);
        // A teammate may get the recording itself.
        let encode = if names_teammate(&target) { clarp_core::audio::speech_wav } else { clarp_core::audio::encode_wav };
        let wav = encode(&pcm, format);
        if wav.len() <= clarp_core::audio::MIN_WAV_BYTES {
            self.dictations.cancel(&recording);
            self.live.cancel_recording();
            // i18n: dictation error: the recording was too short to send
            self.notices.push(Notice::Error(clarp_core::tr!("Recording was too short")));
            return;
        }
        match self.live.finish_recording(wav, &target, &mut self.dictations.requests, |tag| {
            super::super::runtime::after(FINAL_TIMEOUT, move || {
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

    /// The sound ended while the speaker was still talking. What was heard is
    /// transcribed, but they decide whether half of it is worth sending.
    pub(super) fn microphone_lost(&mut self, tag: &str) {
        if !self.recording || self.dictations.recording != tag {
            return;
        }
        self.dictations.cut_short(tag);
        self.stop_recording();
        // i18n: Recordings, error when the microphone went away while recording
        self.notices.push(Notice::Error(clarp_core::tr!("Microphone disconnected")));
    }

    pub(super) fn release_microphone(&mut self) -> (String, String) {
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
}
