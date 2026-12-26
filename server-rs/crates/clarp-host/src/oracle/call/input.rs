//! Inputs which were already waiting when an Oracle route became actionable.
//! Only the call task reads either stream. New arrivals cannot keep extending
//! the prefix that has to be checked before one routing step.

use std::collections::VecDeque;

use futures_util::{FutureExt, Stream, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::super::managed::Input as ManagedInput;
use super::{Duration, Heard, Line, line, phone};

#[derive(Default)]
pub(super) struct PendingInput {
    voice: VecDeque<Message>,
    phone: usize,
    // Budget the entire drain, including work caused by our own writes.
    spent: usize,
    deadline: Option<tokio::time::Instant>,
    // A fresh microphone packet must not revive a provider frame already
    // buffered on the interrupted side of the cut.
    retiring: bool,
}

impl PendingInput {
    pub(super) fn snapshot<E>(
        line: &Line,
        voice: &mut (impl Stream<Item = Result<Message, E>> + Unpin),
    ) -> Result<Self, Disconnected> {
        let mut batch = Self {
            phone: line.waiting(),
            ..Self::default()
        };
        batch.extend(voice)?;
        Ok(batch)
    }

    pub(super) fn available<E>(
        voice: &mut (impl Stream<Item = Result<Message, E>> + Unpin),
    ) -> Result<VecDeque<Message>, Disconnected> {
        let mut ready = Self::default();
        ready.extend(voice)?;
        Ok(ready.voice)
    }

    pub(super) fn deadline(&self) -> Option<tokio::time::Instant> {
        self.deadline
    }

    fn extend<E>(
        &mut self,
        voice: &mut (impl Stream<Item = Result<Message, E>> + Unpin),
    ) -> Result<(), Disconnected> {
        let now = tokio::time::Instant::now();
        let deadline = *self.deadline.get_or_insert(now + Duration::from_secs(20));
        if now >= deadline {
            return Err(Disconnected::Provider);
        }
        if matches!(self.voice.back(), Some(Message::Close(_))) {
            return Ok(());
        }
        // The provider socket has no message-count query. Take only its
        // immediately readable prefix. Tokio's cooperative yield is not an
        // empty socket. Bound the snapshot by the same byte budget as a line,
        // including per-message overhead, and refuse to act on a partial one.
        while let Some(next) = tokio::task::unconstrained(voice.next()).now_or_never() {
            // Keep terminal input in order. A resumable provider can
            // handle it on the normal connection-loss path.
            let message = match next {
                Some(Ok(value)) => value,
                _ => Message::Close(None),
            };
            let terminal = matches!(message, Message::Close(_));
            self.spent = self
                .spent
                .saturating_add(message.len().saturating_add(line::WEIGHS_BESIDE));
            if self.spent > line::WAITING_MOST {
                return Err(Disconnected::Provider);
            }
            self.voice.push_back(message);
            if terminal {
                break;
            }
        }
        Ok(())
    }

    /// Stage pre-cut provider traffic before the next phone PCM or text
    /// can restore the right to supply words. Usage and output stay ordered.
    pub(super) fn retire<E>(
        batch: &mut Option<Self>,
        voice: &mut (impl Stream<Item = Result<Message, E>> + Unpin),
    ) -> Result<(), Disconnected> {
        let existing = batch.is_some();
        let ready = batch.get_or_insert_with(Self::default);
        ready.extend(voice)?;
        ready.retiring = ready.has_voice();
        if !existing && ready.finished() {
            *batch = None;
        }
        Ok(())
    }

    /// A write during this batch can elicit another provider onset or
    /// cancellation. The phone can also revoke the request while we wait.
    /// Inspect the carrier synchronously before launching, but do not grant
    /// a continuous stream of PCM an unlimited extension of the batch.
    pub(super) fn refresh<E>(
        &mut self,
        line: &mut Line,
        voice: &mut (impl Stream<Item = Result<Message, E>> + Unpin),
    ) -> Result<bool, Disconnected> {
        debug_assert!(self.finished());
        self.extend(voice)?;
        self.phone = Self::controls(line);
        if self.has_voice() && self.phone == 0 {
            // If another provider batch is going to run, also service
            // the microphone prefix waiting now. A control still wins
            // at its own position, before newer audio.
            self.phone = line.waiting();
        }
        Ok(!self.finished())
    }

    /// Reuse the existing snapshot, including provider frames which were
    /// already taken out of the socket. PCM without a control behind it
    /// does not keep a queued readout waiting.
    pub(super) fn before_readout<E>(
        batch: &mut Option<Self>,
        line: &mut Line,
        voice: &mut (impl Stream<Item = Result<Message, E>> + Unpin),
    ) -> Result<bool, Disconnected> {
        let existing = batch.is_some();
        let ready = batch.get_or_insert_with(Self::default);
        if !ready.has_voice() {
            ready.extend(voice)?;
        }
        ready.phone = ready.phone.max(Self::controls(line));
        if !ready.finished() {
            return Ok(true);
        }
        if !existing {
            *batch = None;
        }
        Ok(false)
    }

    fn controls(line: &mut Line) -> usize {
        line.through_pending(|message| {
            let Heard::Text(text) = message else {
                return false;
            };
            // Ordinary PCM never needs a second base64 decode. JSON escapes
            // can represent any part of a method name, so check those too.
            if (text.contains("input_text") || text.contains("audio.end") || text.contains('\\'))
                && ManagedInput::phone(text).is_some()
            {
                return true;
            }
            (text.contains("interrupt")
                || text.contains("close")
                || text.contains("input_ended")
                || text.contains('\\'))
                && phone::event(text).is_some_and(|event| {
                    matches!(
                        event["type"].as_str(),
                        Some("session.close" | "oracle_v2.interrupt" | "oracle_v2.input_ended")
                    )
                })
        })
    }

    /// Drain a readable cancellation before honoring a goAway. Do not
    /// replace any already counted phone prefix while the socket drains.
    pub(super) fn before_departure<E>(
        batch: &mut Option<Self>,
        voice: &mut (impl Stream<Item = Result<Message, E>> + Unpin),
    ) -> Result<bool, Disconnected> {
        if batch.as_ref().is_some_and(Self::has_voice) {
            return Ok(false);
        }
        let existing = batch.is_some();
        let ready = batch.get_or_insert_with(Self::default);
        ready.extend(voice)?;
        let clear = !ready.has_voice();
        if !existing && clear {
            *batch = None;
        }
        Ok(clear)
    }

    /// Include any correction that arrived during a blocked provider
    /// write. Repeated extensions share the same absolute deadline.
    pub(super) fn remaining_microphone(&mut self, line: &Line) -> bool {
        self.phone = line.waiting();
        self.phone != 0
    }

    pub(super) fn has_voice(&self) -> bool {
        !self.voice.is_empty()
    }

    pub(super) fn has_phone(&self) -> bool {
        self.phone != 0 && !self.retiring
    }

    pub(super) fn into_voice(self) -> VecDeque<Message> {
        self.voice
    }

    pub(super) fn take_voice(&mut self) -> Option<Message> {
        let packet = self.voice.pop_front();
        self.retiring &= !self.voice.is_empty();
        packet
    }

    pub(super) fn took_phone(&mut self) {
        self.phone -= 1;
    }

    pub(super) fn finished(&self) -> bool {
        !self.has_voice() && self.phone == 0
    }
}

/// A provider clear only covers audio already written upstream. The phone's
/// FIFO may still contain PCM or a Done from before the handoff. Follow
/// the desk's marker, preserving all controls and everything after it.
#[derive(Default)]
pub(super) struct RetiredInput(Option<line::InputPrefix>);

impl RetiredInput {
    pub(super) fn through(&mut self, boundary: Option<line::InputBoundary>) {
        self.0 = boundary.map(line::InputBoundary::applied);
    }

    pub(super) fn discard(&mut self, heard: &Heard) -> bool {
        let Some(prefix) = &self.0 else {
            return false;
        };
        if prefix.finished() {
            self.0 = None;
            return false;
        }
        let text = match heard {
            Heard::Text(text) => text,
            // Retire negotiated PCM at the same handoff and setup boundary
            // as JSON audio. An unnegotiated binary frame is always ignored.
            Heard::Bytes(bytes) => return super::pcm::valid(bytes),
        };
        ManagedInput::phone(text).is_some()
            || phone::event(text).is_some_and(|frame| {
                matches!(
                    frame["type"].as_str(),
                    Some("session.input_audio.append" | "oracle_v2.input_ended")
                )
            })
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Disconnected {
    /// The phone left while something was being written: how much of it went out is not known.
    Phone,
    /// The phone had left before the write began: nothing of it went out, so the voice can
    /// still be told that its call is over.
    PhoneBefore,
    Replaced,
    Provider,
}

/// A blocked personal write would prevent the call task from observing its
/// own provider and takeover deadlines. Abandon the socket on an uncertain
/// write. Dropping a write future is never permission to retry its payload.
pub(super) async fn connected<T>(
    line: &Line,
    stopped: &mut mpsc::UnboundedReceiver<()>,
    transfer: impl Future<Output = Result<T, ()>>,
) -> Result<T, Disconnected> {
    transfer_until(line, stopped, transfer, Duration::from_secs(20)).await
}

/// A phone write cannot keep a pending provider transition alive.
/// A completed but late transfer is never permission to retry the write.
pub(super) async fn connected_by<T>(
    line: &Line,
    stopped: &mut mpsc::UnboundedReceiver<()>,
    deadline: Option<tokio::time::Instant>,
    transfer: impl Future<Output = Result<T, ()>>,
) -> Result<T, Disconnected> {
    let Some(at) = deadline else {
        return connected(line, stopped, transfer).await;
    };
    let remaining = at.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        return Err(Disconnected::Provider);
    }
    let done = transfer_until(
        line,
        stopped,
        transfer,
        remaining.min(Duration::from_secs(20)),
    )
    .await?;
    if tokio::time::Instant::now() >= at {
        return Err(Disconnected::Provider);
    }
    Ok(done)
}

async fn transfer_until<T>(
    line: &Line,
    stopped: &mut mpsc::UnboundedReceiver<()>,
    transfer: impl Future<Output = Result<T, ()>>,
    limit: Duration,
) -> Result<T, Disconnected> {
    if stopped.try_recv().is_ok() {
        return Err(Disconnected::Replaced);
    }
    if line.disconnected() {
        return Err(Disconnected::PhoneBefore);
    }
    tokio::select! {
        biased;
        Some(()) = stopped.recv() => Err(Disconnected::Replaced),
        _ = line.gone() => Err(Disconnected::Phone),
        result = tokio::time::timeout(limit, transfer) =>
            result.ok().and_then(Result::ok).ok_or(Disconnected::Provider),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
