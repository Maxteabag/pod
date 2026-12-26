//! Track provider obligations separately from the Host's wall clock.
use super::{Effect, Response, Session, Speech, Words};

/// Socket-local identity of one blocked transition. The Host owns its clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProviderWait(Transition, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Transition {
    Clear,
    Commit,
    Transcript,
    Creation,
    Cancellation,
}

impl Session {
    /// The Host times blocked transitions separately from output progress.
    pub fn awaiting_provider(&self) -> bool {
        self.provider_waits().next().is_some()
    }

    /// A live response owns the conversation until its matching terminal.
    /// The Host bounds gaps in output, never the length of an active reply.
    pub fn streaming(&self) -> bool {
        self.ready() && matches!(self.response, Response::Streaming(_))
    }

    /// The Host's clock expired before the next event was admitted. A late
    /// transcript or acknowledgement cannot complete this socket's work.
    pub fn timed_out(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.handshaking() || self.awaiting_provider() || self.streaming() {
            self.fail("provider_error", &mut effects);
        }
        effects
    }

    /// Nobody was heard for long, and the provider neither ended the onset nor
    /// took it as input: a noise, or a microphone that went off in the middle.
    /// What waits to be read out goes on. The buffer stays, so words that are
    /// committed after all are heard as any are. A stop or a Done has its own
    /// deadline and is not let go.
    pub fn abandon_input(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.ready() && self.listening() && !self.input.awaiting_commit() {
            self.let_go = true;
            self.reply(&mut effects);
        }
        effects
    }

    /// Independent waits can overlap. A cancellation before creation still
    /// needs the original creation receipt. Only its arrival starts the
    /// response-ID-specific cancellation wait.
    pub fn provider_waits(&self) -> impl Iterator<Item = ProviderWait> + '_ {
        let response = match self.response {
            Response::Requested(_) | Response::CancellingRequest(_) => Some(Transition::Creation),
            Response::Cancelling(_) => Some(Transition::Cancellation),
            Response::Idle | Response::Streaming(_) => None,
        };
        // A direct transcript is still due while an unrelated Host readout
        // streams. Output progress cannot extend the transcript deadline.
        let input = if self.input.awaiting_commit() {
            Some(Transition::Commit)
        } else if matches!(&self.speech, Speech::Committed(turn)
            if matches!(turn.words, Words::ToolWaiting { .. })
                || (self.direct && matches!(turn.words, Words::Pending)))
        {
            Some(Transition::Transcript)
        } else {
            None
        };
        self.input
            .outstanding_clears()
            .map(|index| ProviderWait(Transition::Clear, index))
            .chain(input.map(|kind| ProviderWait(kind, self.utterance)))
            .chain(response.map(|kind| ProviderWait(kind, self.generation)))
            .filter(move |_| self.ready())
    }
}
