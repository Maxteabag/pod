//! The end of a live call whose user was heard: what they were saying when they hung up.
//!
//! A voice says what it understood of the user a moment after the sound of it, piece by piece,
//! and never says that a piece was the last. So when the user hangs up, the voice is given what
//! sound is left and then silence, as after any sentence, and is listened to until it has said
//! nothing more of the user for a while. Only then is it told that the call is over. All of this
//! is within a time of its own: a voice that says nothing holds up no hangup.
//!
//! Nobody hears the voice any more: what it says itself, or asks for, is passed over.

use std::time::Duration;

use clarp_kernel::{live_session as rules, python};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{Error, Message};

/// How long the end of a call waits for the user's words.
#[derive(Debug, Clone, Copy)]
pub(super) struct Within {
    /// The voice said nothing more of the user for this long: there is no more to come.
    pub quiet: Duration,
    /// However much is still coming.
    pub most: Duration,
    /// How long it may then take to end, in which it may still say what it had left.
    pub ends: Duration,
}

/// The phone waits five seconds for the word that its call is over: all of it is well within
/// that.
pub(super) const WITHIN: Within = Within {
    quiet: Duration::from_millis(1200),
    most: Duration::from_millis(2500),
    ends: super::VOICE_ENDS_WITHIN,
};
/// Silence goes to the voice as sound would: a tenth of a second at a time.
const BEAT: Duration = Duration::from_millis(100);

/// What the voice said, as far as it matters to a call that is over.
enum Last {
    /// Some more of what the user said.
    Words(String),
    Other,
    Over,
}

fn last(said: Option<Result<Message, Error>>) -> Last {
    let text = match said {
        Some(Ok(Message::Text(text))) => text,
        Some(Ok(Message::Close(_)) | Err(_)) | None => return Last::Over,
        Some(Ok(_)) => return Last::Other,
    };
    // Its sound is most of what it says, and is not read.
    if text.as_str().contains("\"session.output_audio.delta\"") {
        return Last::Other;
    }
    let event = serde_json::from_str::<Value>(text.as_str()).unwrap_or_default();
    match (event["type"].as_str(), event["delta"].as_str()) {
        (Some("session.closed"), _) => Last::Over,
        (Some("session.input_transcript.delta"), Some(words))
            if !python::strip(words).is_empty() =>
        {
            Last::Words(words.to_string())
        }
        _ => Last::Other,
    }
}

/// Lets the voice finish what it is hearing, and ends it. `left`: the sound of the user that
/// had come and was not handed on, as it is written to the voice. `heard` is given each piece
/// of the user's words that still comes, once.
pub(super) async fn drain<V>(
    voice: &mut V,
    left: Vec<String>,
    within: Within,
    mut heard: impl FnMut(&str),
) where
    V: Stream<Item = Result<Message, Error>> + Sink<Message, Error = Error> + Unpin,
{
    let most = Instant::now() + within.most;
    let mut quiet = (Instant::now() + within.quiet).min(most);
    let silence = json!({ "type": "session.input_audio.append", "audio": rules::silence() });
    let silence = python::dumps_ascii(&silence);
    let mut beat = tokio::time::interval(BEAT);
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let listening = async {
        for sound in left {
            if voice.send(Message::Text(sound.into())).await.is_err() {
                return false;
            }
        }
        loop {
            tokio::select! {
                biased;
                () = tokio::time::sleep_until(quiet) => return true,
                _ = beat.tick() => {
                    if voice.send(Message::Text(silence.as_str().into())).await.is_err() {
                        return false;
                    }
                }
                said = voice.next() => match last(said) {
                    Last::Words(words) => {
                        heard(&words);
                        quiet = (Instant::now() + within.quiet).min(most);
                    }
                    Last::Other => {}
                    Last::Over => return false,
                }
            }
        }
    };
    let there = tokio::time::timeout_at(most, listening).await;
    if there == Ok(false) {
        return;
    }
    let ending = async {
        let bye = Message::Text(r#"{"type": "session.close"}"#.into());
        if voice.send(bye).await.is_err() {
            return;
        }
        loop {
            match last(voice.next().await) {
                Last::Words(words) => heard(&words),
                Last::Other => {}
                Last::Over => break,
            }
        }
        let _ = voice.close().await;
    };
    let _ = tokio::time::timeout(within.ends, ending).await;
}

#[cfg(test)]
#[path = "drain_tests.rs"]
mod tests;
