//! A finding while the user is in a call with the agent.
//!
//! In a call the moment matters as much as the words, and only the model can weigh it. So it is
//! told how the call stands ([`Moment`]), of all that waits for that call at once
//! ([`super::together`]), and says how it is to reach the user ([`When`]).
//! The Host does that and no more. It never plays anything over the user, it waits where the model
//! asked it to, and it counts nothing as said before it was heard: what a clip came to is taken
//! from its receipts, and one that was not heard goes back to the model with that fact.
//!
//! What waits here is kept with the other findings that wait ([`super::held`]), so a restart
//! forgets none of it.

use clarp_actor::Way;
use clarp_actor::conversation::Versioned;
use clarp_kernel::conversation::Entry;
use clarp_kernel::spoken::{Aloud, Line, OFFERED_AGAIN_WITHIN_MS, latest_saying};
use serde::{Deserialize, Serialize};

use super::Delivery;
use super::audit::Verdict;
use super::freshness::Worded;
use super::held::{self, Held};
pub(super) use super::moment::Talk;
pub(crate) use super::moment::{Moment, row_heard};
use super::moment::{id_of, lasted};
use super::second_thought::{AGAIN_AFTER_MS, ALOUD, SPOKE};
use crate::calls::InCall;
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
    /// Its model has not been asked in this call yet.
    New,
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
    /// How many times its model put it off to a pause. While it waits for one it is judged again
    /// with what else came, which counts once.
    #[serde(default)]
    pub put_off: u32,
    /// When its model was asked last, or it was said.
    #[serde(default)]
    pub said_ms: i64,
}

impl Bound {
    /// Bound to a call it was not judged in yet.
    pub(super) fn new(call: &InCall, name: &str) -> Self {
        Self {
            call_id: id_of(call).to_owned(),
            live: matches!(call, InCall::Live(_)),
            step: Step::New,
            name: name.to_owned(),
            language: None,
            wake: false,
            seen: Moment::default(),
            put_off: 0,
            said_ms: 0,
        }
    }

    pub(super) fn is_of(&self, call: &InCall) -> bool {
        self.call_id == id_of(call)
    }

    /// Whether what is to become of it is still to be judged, or may be judged anew.
    pub(super) fn undecided(&self) -> bool {
        matches!(self.step, Step::New | Step::Pause | Step::Floor)
    }
}

/// Keeps a finding for the call the user is in, where it is judged with all that waits there.
pub(super) fn bring(app: &App, name: &str, finding: Held, call: &InCall) {
    let kept = Held {
        found_at_ms: match finding.found_at_ms {
            0 => app.clock.now_ms(),
            found => found,
        },
        because: "the user is in a call with you".to_owned(),
        not_before_ms: 0,
        awaits: None,
        bound: Some(Bound::new(call, name)),
        ..finding
    };
    held::keep(&app.config.data_dir, kept);
}

/// What the user said, the newest first.
fn messages(rows: &[Versioned]) -> impl Iterator<Item = &clarp_kernel::conversation::Message> {
    rows.iter().rev().filter_map(|row| match &row.entry {
        Entry::Message(message) if message.origin.is_user_send() => Some(message),
        _ => None,
    })
}

/// What the model is told of the call it judges in. `on_its_way` is what was decided before and is
/// not known to have reached the user.
pub(super) fn call_told(
    now_ms: i64,
    talk: &Talk,
    on_its_way: &[Held],
    rows: &[Versioned],
    last_time: bool,
) -> String {
    let live = matches!(talk.call, InCall::Live(_));
    let mut told = talk.moment.told(now_ms, live);
    if !live
        && messages(rows)
            .next()
            .is_some_and(|said| said.fluid.is_some())
    {
        told.push("They may talk over you, and what plays then stops.".to_owned());
    }
    for finding in on_its_way {
        let Some(bound) = &finding.bound else {
            continue;
        };
        let (ago, words) = (lasted(now_ms - bound.said_ms), &finding.message);
        told.push(if bound.step == Step::Answer {
            format!(
                "{ago} ago you gave your session this to say in its next answer. Whether it has, \
                 the chat shows: \"{words}\""
            )
        } else {
            format!("{ago} ago you had this said aloud, and it is not known to be heard yet: \"{words}\"")
        });
    }
    if last_time {
        told.push(
            "The chat went on each time you were asked. What you answer now is done as you say."
                .to_owned(),
        );
    }
    told.join("\n")
}

/// What the model is told of one finding at this moment of the call: how long it waits, and what was
/// tried.
pub(super) fn finding_told(
    now_ms: i64,
    finding: &Held,
    moment: &Moment,
    rows: &[Versioned],
) -> Vec<String> {
    let mut told = Vec::new();
    if finding.found_at_ms > 0 {
        let found = lasted(now_ms - finding.found_at_ms);
        told.push(format!("You found this {found} ago."));
    }
    let left = |bound: &Bound| bound.step == Step::Pause && bound.put_off > 0;
    match finding.bound.as_ref().map_or(0, |bound| bound.put_off) {
        0 => {}
        _ if finding.bound.as_ref().is_some_and(left) && !moment.pause() => told.push(
            "You left it for the next pause of the call, and none is known to have come since."
                .to_owned(),
        ),
        1 => told.push("You put it off to the next pause once.".to_owned()),
        times => told.push(format!("You put it off to the next pause {times} times.")),
    }
    let bound = finding.bound.as_ref();
    if bound.is_some_and(|bound| bound.step == Step::Floor) {
        told.push(
            "You chose to say it as soon as the user is done, in these words. It was not said yet."
                .to_owned(),
        );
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
        let measured = messages(rows)
            .filter_map(|said| said.fluid.as_ref())
            .flat_map(|fluid| &fluid.heard)
            .filter(|clip| clip.clip_id.is_some_and(|id| tried.clips.contains(&id)));
        told.extend(measured.map(clarp_kernel::fluid::Heard::written));
    }
    told
}

/// What became of a finding that was brought to a call.
pub(super) struct Carried {
    pub outcome: &'static str,
    /// The user has it in the chat, or the agent has it to say.
    pub reached: bool,
}

pub(super) const PUT_OFF: &str = "held: for the next pause in the call";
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
    let waits = |step: Step, because: &str| {
        let bound = Bound {
            call_id: id_of(&talk.call).to_owned(),
            live,
            step,
            name: name.to_owned(),
            language: worded.language.clone(),
            wake: worded.wake,
            seen: talk.moment.clone(),
            put_off: before,
            said_ms: now_ms,
        };
        let kept = Held {
            because: because.to_owned(),
            bound: Some(bound),
            ..finding.clone()
        };
        held::keep(dir, kept);
    };
    let done = |outcome, reached| Carried { outcome, reached };
    let way = match worded.when {
        // It was put off before this ([`put_off`]).
        When::NextPause => return done(PUT_OFF, false),
        // The phone could not play it, and drops what waits once the user is done.
        When::Now if !live && Moment::of(app, member, &talk.call).await.user_speaks() => {
            waits(Step::Floor, "the user was talking");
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
            waits(Step::Playing, "it is being said in the call");
            done("held: playing in the call", true)
        }
        // A row that stands is told in the agent's next turn like any other.
        (Delivery::Said, When::WithNextReply) if !written => {
            waits(Step::Answer, "your session was to say it");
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
pub(super) fn not_judged(app: &App, finding: Held) {
    let kept = Held {
        because: "you were asked and gave no answer".to_owned(),
        not_before_ms: app.clock.now_ms() + AGAIN_AFTER_MS,
        ..finding
    };
    held::keep(&app.config.data_dir, kept);
}

/// Puts a finding off to the next pause, as it was found: it is worded for the moment it is said in.
pub(super) fn put_off(app: &App, finding: Held, talk: &Talk) {
    let kept = Held {
        because: "you left it for the next pause of the call".to_owned(),
        not_before_ms: 0,
        bound: finding.bound.clone().map(|bound| Bound {
            step: Step::Pause,
            seen: talk.moment.clone(),
            put_off: match bound.step {
                Step::Pause if !talk.moment.pause() => bound.put_off.max(1),
                _ => bound.put_off + 1,
            },
            said_ms: app.clock.now_ms(),
            ..bound
        }),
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
    /// It is judged with all that waits for this call.
    Undecided(InCall),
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
        (_, Some(call)) => Next::Undecided(call),
    }
}

/// What was chosen to be said at once while the user talked, now that they are done: nobody is asked
/// again.
pub(super) fn as_chosen(finding: &Held) -> Option<(String, Worded)> {
    let bound = finding
        .bound
        .as_ref()
        .filter(|bound| bound.step == Step::Floor)?;
    let worded = Worded {
        message: finding.message.clone(),
        language: bound.language.clone(),
        for_agent: finding.for_agent.clone(),
        wake: bound.wake,
        note: String::new(),
        freshness: "",
        when: When::Now,
    };
    Some((bound.name.clone(), worded))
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
