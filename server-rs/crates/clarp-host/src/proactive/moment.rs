//! How a call the user is in with an agent stands at one moment, as a model is told it.

use std::sync::Arc;

use clarp_kernel::spoken::{Aloud, Line, OFFERED_AGAIN_WITHIN_MS, latest_saying};
use serde::{Deserialize, Serialize};

use super::{answering, last_turn};
use crate::audio::playback::Receipts;
use crate::calls::InCall;
use crate::calls::floor::Floor;
use crate::calls::stream::{Over, Stream};
use crate::edge::App;
use crate::fleet::Member;

/// How a call stands at one moment. Two that are equal mean that nothing moved in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Moment {
    /// Whether the user talks, and since when; `None` where their app does not say.
    pub floor: Option<Floor>,
    /// Where it does not say: the live audio stream it opened, which is a sign that they talk.
    pub stream: Option<Stream>,
    /// The voice that holds a live call is talking.
    pub voice_speaks: bool,
    /// The agent is at work on an answer to the user.
    pub answering: bool,
    /// How many of the agent's clips are still to be played, or are playing.
    pub to_play: usize,
    /// The turn that ended last.
    pub last_turn: Option<u64>,
    /// When the agent was last heard, or cut off.
    pub last_sound_ms: Option<i64>,
}

/// The call a finding is judged in, and how it stood then.
#[derive(Debug, Clone)]
pub(super) struct Talk {
    pub call: InCall,
    pub moment: Moment,
}

pub(super) fn id_of(call: &InCall) -> &str {
    match call {
        InCall::Clips(call_id) | InCall::Live(call_id) => call_id,
    }
}

/// How far a line reached the ear, by its receipts.
fn heard(receipts: Option<&Arc<Receipts>>, agent_id: &str, line: &Line) -> Aloud {
    receipts.map_or_else(
        || Aloud::of(line),
        |receipts| Aloud::of(&receipts.shown(agent_id, line)),
    )
}

/// How far the row `row_id` was heard when it was last said aloud; `None` where it never was to be.
pub(crate) fn row_heard(
    receipts: Option<&Arc<Receipts>>,
    member: &Member,
    row_id: &str,
) -> Option<Aloud> {
    let view = member.agent.view();
    let lines: Vec<&Line> = view.speech.of_reply(row_id).collect();
    let agent_id = &member.record.agent_id;
    let latest = latest_saying(&lines).into_iter();
    Aloud::of_all(latest.map(|line| heard(receipts, agent_id, line)))
}

impl Moment {
    pub(super) async fn of(app: &App, member: &Member, call: &InCall) -> Self {
        let now_ms = app.clock.now_ms();
        let sounding = app.calls.sounding(call, now_ms);
        let mut moment = Self {
            floor: sounding.floor,
            stream: None,
            voice_speaks: sounding.voice_speaks,
            answering: answering(member).await,
            to_play: 0,
            last_turn: last_turn(member),
            last_sound_ms: sounding.voice_ms,
        };
        let InCall::Clips(call_id) = call else {
            return moment;
        };
        if moment.floor.is_none() {
            moment.stream = app.calls.stream_in(app, call_id).await;
        }
        let receipts = app.audio.playback_if_kept(app).await;
        let (view, agent_id) = (member.agent.view(), &member.record.agent_id);
        for line in view.speech.lines() {
            let of_call = line.call_id.as_ref().is_none_or(|id| id == call_id);
            // One no app said anything of for so long is offered to none again: it is gone.
            let made_ms = line.claimed_at_ms.unwrap_or(line.queued_at_ms);
            if !of_call || now_ms - made_ms > OFFERED_AGAIN_WITHIN_MS {
                continue;
            }
            if heard(receipts, agent_id, line) == Aloud::Waiting {
                moment.to_play += 1;
            } else if let Some(at_ms) = receipts.and_then(|all| all.told_at(agent_id, line)) {
                moment.last_sound_ms = moment.last_sound_ms.max(Some(at_ms));
            }
        }
        moment
    }

    /// The user talks: their app says so.
    pub(super) fn user_speaks(&self) -> bool {
        self.floor.is_some_and(|floor| floor.user_speaking)
    }

    /// Nobody is known to talk, and nothing is left to be played.
    fn quiet(&self) -> bool {
        !self.user_speaks() && !self.voice_speaks && self.to_play == 0
    }

    /// Nobody talks, as far as there is any sign, and nothing is left to be played.
    pub(super) fn pause(&self) -> bool {
        self.quiet() && self.stream.is_none()
    }

    /// It is only a sign that keeps this from being a pause, and the sign may be wrong.
    pub(super) fn maybe_a_pause(&self) -> bool {
        self.quiet() && self.stream.is_some()
    }

    /// The moment as the model is told it.
    pub(super) fn told(&self, now_ms: i64, live: bool) -> Vec<String> {
        let ago = |at_ms: i64| lasted(now_ms - at_ms);
        let user = match self.floor {
            None if live => "The user has not been heard in the call yet.".to_owned(),
            None if self.stream.is_some() => self.stream_told(now_ms),
            None => "Whether the user is talking right now is not known: their app does not say."
                .to_owned(),
            Some(floor) if live && floor.user_speaking => {
                "The user is talking, or was a moment ago.".to_owned()
            }
            Some(floor) if live => format!("The user was last heard {} ago.", ago(floor.since_ms)),
            Some(floor) if floor.user_speaking => format!(
                "The user is talking right now, and has been for {}. What they say is not known \
                 before they are done.",
                ago(floor.since_ms)
            ),
            Some(floor) => format!(
                "The user is not talking, and has not been for {}.",
                ago(floor.since_ms)
            ),
        };
        let work = if self.answering {
            "Your session is at work on an answer to them, which they get when it is done. What it \
             will say is not known yet, and it cannot be told of this, or of what you say now."
        } else {
            "Your session is not at work on an answer to them."
        };
        let mut told = vec![user, work.to_owned()];
        told.push(match (live, self.to_play) {
            (true, _) if self.voice_speaks => {
                "The voice that speaks for you is talking.".to_owned()
            }
            (true, _) => "The voice that speaks for you is not talking.".to_owned(),
            (false, 0) => "Nothing your session said aloud is left to be played.".to_owned(),
            (false, count) => format!(
                "Of what your session said aloud, {count} clip{} still to be played or playing.",
                if count == 1 { " is" } else { "s are" }
            ),
        });
        if let Some(at_ms) = self.last_sound_ms.filter(|_| self.to_play == 0) {
            told.push(format!(
                "You were last heard, or cut off, {} ago.",
                ago(at_ms)
            ));
        }
        told
    }
}

impl Moment {
    /// What a live audio stream of the phone's says of its user, with how sure that is.
    fn stream_told(&self, now_ms: i64) -> String {
        let Some(stream) = self.stream else {
            return String::new();
        };
        let ago = |at_ms: i64| lasted(now_ms - at_ms);
        let mut told = format!(
            "Their app does not say whether the user is talking, but it opened a live audio stream \
             {} ago, as it does when it hears them begin",
            ago(stream.opened_ms)
        );
        if stream.first_ms < stream.opened_ms {
            let first = ago(stream.first_ms);
            told.push_str(&format!(", and one {first} ago that broke off"));
        }
        told.push_str(". ");
        let unheard = " What you say now is sent at once: where they do talk, their phone throws it \
                       away unheard, and only its text is left in the chat.";
        told.push_str(&match stream.over {
            None => "It is still open, and no words of theirs have come since: they are most \
                     likely talking, which may take them many minutes, and what they say is not known \
                     before they are done. Now and \
                     then a stream opens on background noise alone."
                .to_owned()
                + unheard,
            Some((Over::BrokeOff, at_ms)) => format!(
                "It broke off on this side {} ago, as many do after a minute however long they talk, \
                 and no words of theirs have come since: they may well be talking still, which may \
                 take them many minutes, and what they say is not known before they are done. Now and then a stream opens on background noise \
                 alone.{unheard}",
                ago(at_ms)
            ),
            Some((Over::Ended, at_ms)) => format!(
                "It ended {} ago, as it does when they are done, and their words are on the way.",
                ago(at_ms)
            ),
        });
        told
    }
}

/// How long something lasted, in words.
pub(super) fn lasted(ms: i64) -> String {
    let seconds = ms.max(0) / 1_000;
    if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min {} s", seconds / 60, seconds % 60)
    }
}
