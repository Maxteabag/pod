//! A finding while the user is in a call with the agent.
//!
//! In a call the moment matters as much as the words, and only the model can weigh it. So it is
//! told how the call stands ([`Moment`]) and says how the finding is to reach the user ([`When`]).
//! The Host does that and no more. It never plays anything over the user, it waits where the model
//! asked it to, and it counts nothing as said before it was heard: what a clip came to is taken
//! from its receipts, and one that was not heard goes back to the model with that fact.
//!
//! What waits here is kept with the other findings that wait ([`super::held`]), so a restart
//! forgets none of it.

use std::sync::Arc;

use clarp_actor::Way;
use clarp_actor::conversation::Versioned;
use clarp_kernel::conversation::Entry;
use clarp_kernel::spoken::{Aloud, Line, OFFERED_AGAIN_WITHIN_MS, latest_saying};
use serde::{Deserialize, Serialize};

use super::audit::Verdict;
use super::freshness::Worded;
use super::held::{self, Held};
use super::second_thought::{AGAIN_AFTER_MS, ALOUD, SPOKE};
use super::{Delivery, answering, last_turn};
use crate::audio::playback::Receipts;
use crate::calls::InCall;
use crate::calls::floor::Floor;
use crate::edge::App;
use crate::fleet::Member;

/// How a finding is to reach a user who is in a call with the agent, as its model chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum When {
    /// Aloud, in these words, at the first moment the phone can play it.
    Now,
    /// Not yet: its model is asked again at the next pause.
    NextPause,
    /// In the agent's own next answer.
    WithNextReply,
    /// As text in the chat.
    ChatOnly,
}

impl When {
    /// What the model answered; what it did not say is no reason to be heard.
    pub(super) fn read(word: &str) -> Self {
        match word {
            "now" => Self::Now,
            "next_pause" => Self::NextPause,
            "with_next_reply" => Self::WithNextReply,
            _ => Self::ChatOnly,
        }
    }
}

/// The field a call adds to what the model answers with.
pub(super) const DELIVERY: &str = r#"{"type":"string","enum":["now","next_pause","with_next_reply","chat_only"],"description":"how it reaches the user while they are in the call; `chat_only` when silent"}"#;

/// `schema` with [`DELIVERY`] as a field that has to be answered.
pub(super) fn with_delivery(schema: &str) -> String {
    let read = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap_or_default();
    let mut schema = read(schema);
    schema["properties"]["delivery"] = read(DELIVERY);
    if let Some(required) = schema["required"].as_array_mut() {
        required.push("delivery".into());
    }
    schema.to_string()
}

/// How a call stands at one moment. Two that are equal mean that nothing moved in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Moment {
    /// Whether the user talks, and since when; `None` where their app does not say.
    pub floor: Option<Floor>,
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

fn id_of(call: &InCall) -> &str {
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
            voice_speaks: sounding.voice_speaks,
            answering: answering(member).await,
            to_play: 0,
            last_turn: last_turn(member),
            last_sound_ms: sounding.voice_ms,
        };
        let InCall::Clips(call_id) = call else {
            return moment;
        };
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

    fn user_speaks(&self) -> bool {
        self.floor.is_some_and(|floor| floor.user_speaking)
    }

    /// Nobody talks, as far as is known, and nothing is left to be played.
    pub(super) fn pause(&self) -> bool {
        !self.user_speaks() && !self.voice_speaks && self.to_play == 0
    }

    /// The moment as the model is told it.
    pub(super) fn told(&self, now_ms: i64, live: bool) -> Vec<String> {
        let ago = |at_ms: i64| lasted(now_ms - at_ms);
        let user = match self.floor {
            None if live => "The user has not been heard in the call yet.".to_owned(),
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

/// How long something lasted, in words.
fn lasted(ms: i64) -> String {
    let seconds = ms.max(0) / 1_000;
    if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min {} s", seconds / 60, seconds % 60)
    }
}

/// One saying of a finding in a call that was not heard to its end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Try {
    pub at_ms: i64,
    pub heard: Aloud,
    /// Its clips, which the user's next words may bring measurements of.
    #[serde(default)]
    pub clips: Vec<u64>,
}

/// What a finding of a call waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Step {
    /// A pause that was not there when its model was asked last; then it is asked again.
    Pause,
    /// The user's last word: it is said as it stands as soon as they are done.
    Floor,
    /// What becomes of its clips, or of the words the voice was handed.
    Playing,
    /// The agent's next answer, which it was given for.
    Answer,
}

/// How a finding is bound to the call it was judged in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Bound {
    pub call_id: String,
    #[serde(default)]
    pub live: bool,
    pub step: Step,
    /// What its row is told apart by, as it is or would be written.
    pub name: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub wake: bool,
    /// The call as it stood when its model was asked last.
    #[serde(default)]
    pub seen: Moment,
    /// How many times its model put it off to a pause.
    #[serde(default)]
    pub put_off: u32,
    /// When it was said last.
    #[serde(default)]
    pub said_ms: i64,
}

/// What the model is told of the call it judges in: how it stands, and what was tried.
pub(super) fn told(
    now_ms: i64,
    talk: &Talk,
    finding: &Held,
    rows: &[Versioned],
    last_time: bool,
) -> String {
    let live = matches!(talk.call, InCall::Live(_));
    let mut told = talk.moment.told(now_ms, live);
    let messages = || {
        rows.iter().rev().filter_map(|row| match &row.entry {
            Entry::Message(message) if message.origin.is_user_send() => Some(message),
            _ => None,
        })
    };
    if !live && messages().next().is_some_and(|said| said.fluid.is_some()) {
        told.push("They may talk over you, and what plays then stops.".to_owned());
    }
    if finding.found_at_ms > 0 {
        let found = lasted(now_ms - finding.found_at_ms);
        told.push(format!("You found this {found} ago."));
    }
    match finding.bound.as_ref().map_or(0, |bound| bound.put_off) {
        0 => {}
        1 => told.push("You put it off to the next pause once.".to_owned()),
        times => told.push(format!("You put it off to the next pause {times} times.")),
    }
    for tried in &finding.tries {
        let how = match tried.heard {
            Aloud::NotPlayed => "none of it was played, so they have not heard it",
            _ => "it stopped before its end, or never began to play",
        };
        told.push(format!(
            "You had it said aloud at {}, and {how}. It stands as text in the chat since, which \
             they may not have read, and your session is told all this with their next words.",
            super::written(tried.at_ms)
        ));
        let measured = messages()
            .filter_map(|said| said.fluid.as_ref())
            .flat_map(|fluid| &fluid.heard)
            .filter(|clip| clip.clip_id.is_some_and(|id| tried.clips.contains(&id)));
        told.extend(measured.map(clarp_kernel::fluid::Heard::written));
    }
    if last_time {
        told.push(
            "The chat went on each time you were asked. What you answer now is done as you say."
                .to_owned(),
        );
    }
    told.join("\n")
}

/// What became of a finding that was brought to a call.
pub(super) struct Carried {
    pub outcome: &'static str,
    /// The user has it in the chat, or the agent has it to say.
    pub reached: bool,
}

const IN_CHAT: &str = "spoke: in the chat only";
const UNHEARD: &str = "spoke: in the chat, not heard in the call";

/// Does with a finding what its model chose for this call, and keeps what is to be waited for.
pub(super) async fn carry(
    app: &App,
    member: &Member,
    name: &str,
    finding: Held,
    worded: &Worded,
    talk: &Talk,
) -> Carried {
    let dir = &app.config.data_dir;
    let now_ms = app.clock.now_ms();
    let live = matches!(talk.call, InCall::Live(_));
    let written = !finding.tries.is_empty();
    let before = finding.bound.as_ref().map_or(0, |bound| bound.put_off);
    let finding = Held {
        found_at_ms: match finding.found_at_ms {
            0 => now_ms,
            found => found,
        },
        not_before_ms: 0,
        awaits: None,
        bound: None,
        ..finding
    };
    let waits = |step: Step, because: &str, not_before_ms: i64| {
        let bound = Bound {
            call_id: id_of(&talk.call).to_owned(),
            live,
            step,
            name: name.to_owned(),
            language: worded.language.clone(),
            wake: worded.wake,
            seen: talk.moment.clone(),
            put_off: before + u32::from(step == Step::Pause),
            said_ms: now_ms,
        };
        let kept = Held {
            because: because.to_owned(),
            not_before_ms,
            bound: Some(bound),
            ..finding.clone()
        };
        held::keep(dir, kept);
    };
    let done = |outcome, reached| Carried { outcome, reached };
    let way = match worded.when {
        When::NextPause => {
            waits(Step::Pause, "you left it for the next pause of the call", 0);
            return done("held: for the next pause in the call", false);
        }
        // The phone could not play it, and drops what waits once the user is done.
        When::Now if !live && Moment::of(app, member, &talk.call).await.user_speaks() => {
            waits(Step::Floor, "the user was talking", 0);
            return done("held: until the user stops talking", false);
        }
        When::Now => match &talk.call {
            InCall::Live(_) => Way::Voice,
            InCall::Clips(call_id) => Way::Aloud {
                call_id: call_id.clone(),
                again: u32::try_from(finding.tries.len()).unwrap_or(u32::MAX),
            },
        },
        When::ChatOnly if written => {
            held::let_go(dir, &finding);
            return done(IN_CHAT, true);
        }
        When::ChatOnly => Way::Chat,
        When::WithNextReply => Way::NextAnswer,
    };
    let delivered = super::deliver(app, member, &finding, name, worded, (way, Some(&talk.call)));
    match (delivered.await, worded.when) {
        (Delivery::Said, When::Now) => {
            waits(Step::Playing, "it is being said in the call", 0);
            done("held: playing in the call", true)
        }
        // A row that stands is told in the agent's next turn like any other.
        (Delivery::Said, When::WithNextReply) if !written => {
            waits(Step::Answer, "your session was to say it", 0);
            done("passed on: for the agent's next answer", true)
        }
        (Delivery::Said, When::WithNextReply) => {
            held::let_go(dir, &finding);
            done("passed on: for the agent's next answer", true)
        }
        (Delivery::Said, _) => {
            held::let_go(dir, &finding);
            done(IN_CHAT, true)
        }
        (Delivery::Off, _) => {
            held::let_go(dir, &finding);
            done("dropped: turned off", false)
        }
        // The user has it as text, and more cannot be done now.
        (_, _) if written => {
            held::let_go(dir, &finding);
            done(UNHEARD, true)
        }
        (Delivery::Quiet, _) => {
            let because = "quiet hours".to_owned();
            held::keep(dir, Held { because, ..finding });
            done("held: quiet hours", false)
        }
        (Delivery::Failed | Delivery::Answering, _) => {
            let kept = Held {
                because: "the chat could not be written to".to_owned(),
                not_before_ms: now_ms + AGAIN_AFTER_MS,
                ..finding
            };
            held::keep(dir, kept);
            done("held: not written", false)
        }
    }
}

/// Keeps a finding whose model gave no answer in a call: nothing is said that it did not choose.
pub(super) fn not_judged(app: &App, name: &str, finding: Held, talk: &Talk) {
    let now_ms = app.clock.now_ms();
    let bound = finding.bound.clone().unwrap_or(Bound {
        call_id: id_of(&talk.call).to_owned(),
        live: matches!(talk.call, InCall::Live(_)),
        step: Step::Pause,
        name: name.to_owned(),
        language: None,
        wake: false,
        seen: Moment::default(),
        put_off: 0,
        said_ms: 0,
    });
    let kept = Held {
        found_at_ms: match finding.found_at_ms {
            0 => now_ms,
            found => found,
        },
        because: "you were asked and gave no answer".to_owned(),
        not_before_ms: now_ms + AGAIN_AFTER_MS,
        bound: Some(bound),
        ..finding
    };
    held::keep(&app.config.data_dir, kept);
}

/// What is to be done now with a finding that is bound to a call.
pub(super) enum Next {
    /// Nothing yet.
    Wait,
    /// Its model is asked, about the finding as it is kept now.
    Judge(Box<Held>),
    /// It is over, or stands otherwise, and this is what is logged of it. `wake`: the agent is to
    /// act on what was just said under this name.
    Log(Verdict),
    Said(Worded, Carried),
    /// It is over, and that was logged before.
    Gone,
}

/// Looks at a finding that is bound to a call, and moves it on where what it waited for came.
pub(super) async fn next(app: &App, member: &Member, finding: &Held, bound: &Bound) -> Next {
    let dir = &app.config.data_dir;
    let agent_id = &member.record.agent_id;
    let up = app.calls.call_with(app, agent_id).await;
    let up = up.filter(|call| id_of(call) == bound.call_id);
    let log = |outcome: &'static str, more: &str| {
        Next::Log(Verdict {
            outcome,
            note: format!("{}{more}", finding.note),
            message: finding.message.clone(),
            ..Verdict::default()
        })
    };
    let row_id = super::row_id(finding.track(), agent_id, &bound.name);
    // Out of the call it is a finding like any other, unless its row stands already.
    let unbound = |because: &str| {
        if !finding.tries.is_empty() {
            held::let_go(dir, finding);
            return log(UNHEARD, "");
        }
        let kept = Held {
            because: because.to_owned(),
            bound: None,
            ..finding.clone()
        };
        held::keep(dir, kept.clone());
        Next::Judge(Box::new(kept))
    };
    match (bound.step, up) {
        (Step::Playing, up) => {
            let Some(tried) = played(app, member, &row_id, bound, up.is_none()).await else {
                return Next::Wait;
            };
            if tried.heard == Aloud::Heard {
                held::let_go(dir, finding);
                return log(SPOKE, ALOUD);
            }
            if up.is_none() {
                held::let_go(dir, finding);
                return log(UNHEARD, "");
            }
            let mut tries = finding.tries.clone();
            tries.push(tried);
            let bound = Bound {
                step: Step::Pause,
                seen: Moment::default(),
                ..bound.clone()
            };
            let kept = Held {
                because: "it was said in the call, and not heard to its end".to_owned(),
                tries,
                bound: Some(bound),
                ..finding.clone()
            };
            held::keep(dir, kept);
            log("held: not heard in the call", "")
        }
        (Step::Answer, Some(_)) => Next::Wait,
        (Step::Answer, None) => match member.agent.take_back_tap(row_id).await {
            Ok(true) => unbound("the call ended before your session answered again"),
            Ok(false) => {
                held::let_go(dir, finding);
                Next::Gone
            }
            Err(_) => Next::Wait,
        },
        (_, None) => unbound("the call ended first"),
        (Step::Floor, Some(call)) => {
            let moment = Moment::of(app, member, &call).await;
            if moment.user_speaks() {
                return Next::Wait;
            }
            let worded = Worded {
                message: finding.message.clone(),
                language: bound.language.clone(),
                for_agent: finding.for_agent.clone(),
                wake: bound.wake,
                note: String::new(),
                freshness: "",
                when: When::Now,
            };
            let talk = Talk { call, moment };
            let finding = finding.clone();
            let carried = carry(app, member, &bound.name, finding, &worded, &talk).await;
            Next::Said(worded, carried)
        }
        (Step::Pause, Some(call)) => {
            let moment = Moment::of(app, member, &call).await;
            if moment.pause() && moment != bound.seen {
                Next::Judge(Box::new(finding.clone()))
            } else {
                Next::Wait
            }
        }
    }
}

/// What became of the latest saying of a row; `None` while that is not known yet. Where the call
/// is `over`, or no app said anything for so long that it is offered to none again, it was not heard.
async fn played(
    app: &App,
    member: &Member,
    row_id: &str,
    bound: &Bound,
    over: bool,
) -> Option<Try> {
    let tried = |heard, clips| Try {
        at_ms: bound.said_ms,
        heard,
        clips,
    };
    if bound.live {
        if app.calls.voice_said(&bound.call_id, row_id) {
            return Some(tried(Aloud::Heard, Vec::new()));
        }
        return over.then(|| tried(Aloud::NotPlayed, Vec::new()));
    }
    let receipts = app.audio.playback_if_kept(app).await;
    let stands = row_heard(receipts, member, row_id).unwrap_or(Aloud::NotPlayed);
    let gone = over || app.clock.now_ms() - bound.said_ms > OFFERED_AGAIN_WITHIN_MS;
    let stands = match stands {
        Aloud::Waiting if gone => Aloud::Cut,
        Aloud::Waiting => return None,
        known => known,
    };
    let view = member.agent.view();
    let lines: Vec<&Line> = view.speech.of_reply(row_id).collect();
    let latest = latest_saying(&lines).into_iter();
    let clips = latest.filter_map(|line| line.clip_id).collect();
    Some(tried(stands, clips))
}
