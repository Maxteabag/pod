//! ElevenLabs Scribe v3 Live (`elevenlabs:scribe_v3_live`) on `/transcribe/live`.
//!
//! Scribe takes the words it listens for in the address of its socket, so the connection and
//! TLS are made while the chat's words are compiled, and the upgrade goes once they are. The
//! key goes in `xi-api-key`. Audio goes as `input_audio_chunk` messages; Scribe commits a
//! segment at each pause it hears (`commit_strategy=vad`) and the client's `end` becomes an
//! empty chunk with `commit: true`. The messages themselves are [`clarp_speech::scribe_live`]'s.

use clarp_heard::SCRIBE_V3_LIVE;
use clarp_speech::scribe_live::{self, Event, Transcript, Update};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::dial::{reach, request, upgrade};
use super::{
    Early, Engine, LiveHooks, Next, Open, Opening, StartFrame, Step, UPSTREAM_CLOSE_TIMEOUT,
    Unopened, key_for, wait_open,
};
use crate::fleet::Directory;
use crate::heard::Ears;
use crate::line::Line;

/// The words Scribe listens for: the chat's list as the curator compiled it for this engine
/// first, then the agent names and the glossary in what room is left, within the hundred words
/// and thousand characters its address takes.
pub(super) fn vocabulary(directory: &Directory, compiled: &str) -> Vec<String> {
    let mut words = clarp_speech::gemini_transcribe::parse_custom_vocabulary(compiled);
    words.extend(Ears::gemini_custom_vocabulary(directory, ""));
    scribe_live::keyterms(&words)
}

/// Opens Scribe for a stream: the connection and the chat's words at once, then the socket
/// with the words in its address, then its `session_started`.
pub(super) async fn open(
    line: &mut Line,
    hooks: &LiveHooks,
    start: &StartFrame,
    trace_id: &str,
    early: &mut Early,
) -> Result<Open<Scribe>, Unopened> {
    let rate = start.sample_rate;
    if !scribe_live::takes_rate(rate) {
        let why = format!("{} does not take {rate} Hz audio", Scribe::NAME);
        return Err(Unopened::Failed("unsupported_sample_rate", why));
    }
    let key = key_for(hooks, "elevenlabs", "ElevenLabs API key is not configured")?;
    let failed = |why| Unopened::Failed("upstream_connect_failed", why);
    let (reached, listening) = tokio::join!(
        reach(&hooks.scribe_url, hooks.handshake_timeout),
        (hooks.vocabulary)(
            SCRIBE_V3_LIVE,
            start.session.clone(),
            trace_id.to_string(),
            start.hands_free
        ),
    );
    let stream = reached.map_err(failed)?;
    let terms = scribe_live::keyterms(&listening.terms);
    let address = scribe_live::address(&hooks.scribe_url, rate, &terms);
    let asked = request(&address, "xi-api-key", &key).map_err(failed)?;
    let socket = upgrade(stream, asked, hooks.handshake_timeout)
        .await
        .map_err(failed)?;
    let (mut up, mut down) = socket.split();
    let opened = wait_open(
        line,
        &mut down,
        hooks.handshake_timeout,
        early,
        Scribe::NAME,
        |said| match scribe_live::read(said) {
            Event::Started => Opening::Open,
            Event::Failed(kind) => Opening::Refused(kind),
            _ => Opening::Wait,
        },
    )
    .await;
    if let Err(why) = opened {
        let _ = tokio::time::timeout(UPSTREAM_CLOSE_TIMEOUT, up.close()).await;
        return Err(why);
    }
    let engine = Scribe {
        rate,
        heard: Transcript::default(),
    };
    Ok(Open {
        up,
        down,
        engine,
        listening,
    })
}

/// Scribe's side of a stream: the audio's rate and what it heard.
pub(super) struct Scribe {
    rate: u32,
    heard: Transcript,
}

impl Engine for Scribe {
    const ID: &'static str = SCRIBE_V3_LIVE;
    const NAME: &'static str = "ElevenLabs Scribe Live";

    fn audio(&self, pcm: &[u8]) -> WsMessage {
        WsMessage::Text(scribe_live::audio_chunk(pcm, self.rate).into())
    }

    fn end(&self) -> WsMessage {
        WsMessage::Text(scribe_live::commit(self.rate).into())
    }

    fn read(&mut self, message: &Value, ended: bool) -> Step {
        let event = scribe_live::read(message);
        match &event {
            // Once the audio is over, a refusal ends the stream with what was committed: a
            // commit of nothing is refused for too little audio.
            Event::Failed(_) | Event::Note(_) if ended => {
                return Step {
                    tell: Vec::new(),
                    next: Next::Done,
                };
            }
            Event::Failed(kind) => {
                let why = format!("{} returned {kind}", Self::NAME);
                return Step::failed("upstream_error", why);
            }
            _ => {}
        }
        let tell = match self.heard.take(&event) {
            Update::Interim { text, delta } => {
                vec![json!({ "type": "interim", "text": text, "delta": delta })]
            }
            Update::Segment { text, full_text } => vec![json!({
                "type": "segment",
                "text": text,
                "full_text": full_text,
                "language": self.heard.language,
            })],
            Update::Nothing => Vec::new(),
        };
        // The commit that answers the client's `end` is the last; one Scribe made at a pause
        // just before may come first, so what comes right after it is still taken.
        let next = if ended && matches!(event, Event::Committed(_)) {
            Next::Settle
        } else {
            Next::Go
        };
        Step { tell, next }
    }

    fn heard(&self) -> (String, String) {
        (self.heard.committed.clone(), self.heard.language.clone())
    }
}
