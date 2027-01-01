//! Whether a call may be written down: what the person is asked, what they
//! said, and what the organization is told of it.
//!
//! It is a plain value, which is told what happens and says what is to be
//! sent. Two things never happen, whatever comes in between: a yes that the
//! person did not give, and word that they see the sign while they cannot. So
//! a yes goes out once for each time they give it, a no is repeated until the
//! organization has it, and that the sign is gone is said without waiting for
//! anything else.

use std::time::{Duration, Instant};

use crate::chat_key::UserId;
use crate::org_client::{
    Call, CallConsent, CallPerson, CallState, InCall, Standing, StandingAnswer, Transcribe, TranscriptState, TranscriptWhy,
};

/// The text about transcription that this app shows. An organization says
/// which one is current.
pub const CALL_TEXT: i64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    /// For every call in the organization, with the text that says what it
    /// means.
    EveryCall,
    /// For this one alone: the person wants to be asked each time.
    ThisCall,
}

/// What is said where nothing is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    NotTranscribed,
    /// Both agreed, and the other app does not show the sign.
    UntilTheirSign,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Telling {
    EveryCall(Standing),
    ThisCall(InCall),
    /// Whether the person can see the sign.
    Sign(bool),
}

/// Why something that was sent did not work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// Nobody knows whether it arrived.
    Lost,
    Refused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToSend {
    Now(Telling),
    Later(Duration),
    Nothing,
}

/// What the person said beforehand comes to in this call.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    Unanswered,
    Never,
    Ask,
    Agreed,
}

/// Something that did not work rests before it is tried again: 1, 2, 4 and 8
/// seconds, and then 10.
#[derive(Default)]
struct Rest {
    failures: u32,
    until: Option<Instant>,
}

impl Rest {
    fn failed(&mut self, now: Instant) {
        self.until = Some(now + Duration::from_secs(1 << self.failures.min(4)).min(Duration::from_secs(10)));
        self.failures += 1;
    }

    fn left(&self, now: Instant) -> Option<Duration> {
        self.until.map(|until| until.saturating_duration_since(now)).filter(|left| !left.is_zero())
    }
}

#[derive(Default)]
struct Rests {
    show: Rest,
    hide: Rest,
    object: Rest,
    refuse: Rest,
}

pub struct Transcribing {
    me: UserId,
    call: Option<Call>,
    standing: Option<StandingAnswer>,
    chat: Transcribe,

    // What the person did.
    /// They can see the sign, and heard that the call is written down.
    seen: bool,
    /// An answer for every call that is not sent yet.
    every: Option<Standing>,
    /// A yes to this call that is not sent yet.
    yes: bool,
    /// They do not want this call to be written down.
    objects: bool,

    // What became of that.
    /// A yes is on its way.
    answering: bool,
    /// It did not arrive, so the question is there again.
    lost: bool,
    /// Whether this call is still to be asked about hangs on how it is next.
    unsure: bool,
    refusing: bool,
    objecting: bool,
    objection_heard: bool,
    showing: bool,
    /// The sign that is being told of was taken back already.
    taken_back: bool,
    hiding: bool,
    rests: Rests,
}

impl Transcribing {
    pub fn new(me: UserId) -> Self {
        Self {
            me,
            call: None,
            standing: None,
            chat: Transcribe::Default,
            seen: false,
            every: None,
            yes: false,
            objects: false,
            answering: false,
            lost: false,
            unsure: false,
            refusing: false,
            objecting: false,
            objection_heard: false,
            showing: false,
            taken_back: false,
            hiding: false,
            rests: Rests::default(),
        }
    }

    // ---- what is known

    pub fn take(&mut self, call: &Call) {
        if self.call.as_ref().is_none_or(|known| known.revision <= call.revision) {
            self.call = Some(call.clone());
            self.unsure = false;
        }
    }

    /// What the person answered once for all calls.
    pub fn know(&mut self, standing: StandingAnswer) {
        self.standing = Some(standing);
    }

    /// What is chosen for the chat.
    pub fn chat(&mut self, setting: Transcribe) {
        self.chat = setting;
    }

    fn is_over(&self) -> bool {
        self.call.as_ref().is_none_or(|call| call.state.is_over())
    }

    fn is_on(&self) -> bool {
        self.call.as_ref().is_some_and(|call| matches!(call.state, CallState::Connecting | CallState::Active))
    }

    fn mine(&self) -> Option<&CallPerson> {
        self.call.as_ref()?.person(&self.me)
    }

    fn theirs(&self) -> Option<&CallPerson> {
        self.call.as_ref()?.people.iter().find(|one| one.user != self.me)
    }

    fn rule(&self) -> Option<Rule> {
        let Some(answer) = self.standing?.answer else { return Some(Rule::Unanswered) };
        let unasked = self.is_on() && self.mine().is_some_and(|mine| mine.consent == CallConsent::Unasked);
        Some(match (self.chat, answer) {
            (Transcribe::Never, _) | (Transcribe::Default, Standing::Off) => Rule::Never,
            (Transcribe::Ask, _) | (Transcribe::Default, Standing::Ask) => Rule::Ask,
            // It was chosen for another text, and so the organization does
            // not take it for a yes.
            (Transcribe::Always, _) if unasked && !self.unsure => Rule::Ask,
            (Transcribe::Always, _) | (Transcribe::Default, Standing::Always) => Rule::Agreed,
        })
    }

    /// Both agreed, and nothing but the sign can be missing.
    fn is_due(&self) -> bool {
        let Some(call) = self.call.as_ref().filter(|_| self.is_on() && !self.objects) else { return false };
        let agreed = call.people.len() == 2 && call.people.iter().all(|one| one.consent == CallConsent::Yes);
        agreed && call.transcript.available && match call.transcript.state {
            TranscriptState::Off => call.transcript.why == Some(TranscriptWhy::SignNotShown),
            state => state.wants_sign(),
        }
    }

    // ---- what the person sees

    pub fn question(&self) -> Option<Question> {
        let call = self.call.as_ref().filter(|call| !call.state.is_over() && call.transcript.available)?;
        if self.objects || self.every.is_some() || self.yes || self.answering || self.refusing {
            return None;
        }
        // One that rings here is answered first.
        let outgoing = call.caller == self.me;
        match self.rule()? {
            Rule::Unanswered if self.standing?.text == CALL_TEXT && (outgoing || self.is_on()) => Some(Question::EveryCall),
            Rule::Ask if self.is_on() && self.mine()?.consent == CallConsent::Unasked => Some(Question::ThisCall),
            _ => None,
        }
    }

    /// The last answer did not arrive.
    pub fn is_lost(&self) -> bool {
        self.lost && self.question().is_some()
    }

    /// Whether the sign has to be there. That follows the organization and
    /// never a button: as long as something is recorded, and before that,
    /// because it waits for the sign.
    pub fn sign(&self) -> bool {
        let recorded = self.call.as_ref().is_some_and(|call| !call.state.is_over() && call.transcript.state == TranscriptState::Recording);
        recorded || self.is_due()
    }

    pub fn note(&self) -> Option<Note> {
        let call = self.call.as_ref().filter(|call| self.is_on() && call.transcript.available)?;
        let (mine, theirs) = (self.mine()?, self.theirs()?);
        if self.question().is_some() {
            return None;
        }
        if self.sign() {
            let waits = mine.sign_shown && !theirs.sign_shown && call.transcript.why == Some(TranscriptWhy::SignNotShown);
            return waits.then_some(Note::UntilTheirSign);
        }
        let refused = self.objects || self.rule() == Some(Rule::Never);
        (refused || mine.consent != CallConsent::Unasked).then_some(Note::NotTranscribed)
    }

    // ---- what the person does

    /// Whether they can see the sign now, and were told aloud.
    pub fn see(&mut self, seen: bool) {
        self.seen = seen;
    }

    pub fn answer_every_call(&mut self, yes: bool) {
        let asked = self.question() == Some(Question::EveryCall);
        if !yes {
            self.object();
        }
        if asked {
            self.every = Some(if yes { Standing::Always } else { Standing::Off });
            self.lost = false;
        }
    }

    pub fn answer_this_call(&mut self, yes: bool) {
        if !yes {
            self.object();
        } else if self.question() == Some(Question::ThisCall) {
            (self.yes, self.lost) = (true, false);
        }
    }

    /// Not this call, or not any more.
    pub fn object(&mut self) {
        if self.is_over() {
            return;
        }
        (self.objects, self.objection_heard, self.yes, self.lost) = (true, false, false, false);
        self.every = self.every.filter(|answer| *answer == Standing::Off);
        self.rests.object = Rest::default();
    }

    // ---- what is to be sent

    fn due(&self) -> Vec<Telling> {
        let mut due = Vec::new();
        let over = self.is_over();
        let (up, shown) = (self.sign() && self.seen, self.mine().is_some_and(|mine| mine.sign_shown));
        if !over {
            if !up && !self.hiding && (shown || self.showing && !self.taken_back) {
                due.push(Telling::Sign(false));
            }
            let agreed = self.mine().is_some_and(|mine| mine.consent == CallConsent::Yes);
            // A yes from before the no may arrive after it.
            if self.objects && !self.objecting && (agreed || !self.objection_heard) {
                due.push(Telling::ThisCall(if agreed { InCall::Withdrawn } else { InCall::No }));
            }
        }
        // That it is never to be is for the next calls too.
        if let Some(answer) = self.every.filter(|answer| !over || *answer == Standing::Off) {
            due.push(Telling::EveryCall(answer));
        }
        if !over {
            if self.yes && self.is_on() {
                due.push(Telling::ThisCall(InCall::Yes));
            }
            if up && !shown && !self.showing && !self.hiding {
                due.push(Telling::Sign(true));
            }
        }
        due
    }

    fn rest(&mut self, telling: Telling) -> Option<&mut Rest> {
        match telling {
            Telling::Sign(true) => Some(&mut self.rests.show),
            Telling::Sign(false) => Some(&mut self.rests.hide),
            Telling::ThisCall(InCall::No | InCall::Withdrawn) => Some(&mut self.rests.object),
            Telling::EveryCall(Standing::Off) => Some(&mut self.rests.refuse),
            // A yes is sent once.
            Telling::ThisCall(InCall::Yes) | Telling::EveryCall(_) => None,
        }
    }

    /// What is to be sent next. It is on its way from now on.
    pub fn next(&mut self, now: Instant) -> ToSend {
        let mut wait: Option<Duration> = None;
        for telling in self.due() {
            if let Some(left) = self.rest(telling).and_then(|rest| rest.left(now)) {
                wait = Some(wait.map_or(left, |wait| wait.min(left)));
                continue;
            }
            match telling {
                Telling::EveryCall(Standing::Off) => (self.every, self.refusing) = (None, true),
                Telling::EveryCall(_) => (self.every, self.answering) = (None, true),
                Telling::ThisCall(InCall::Yes) => (self.yes, self.answering) = (false, true),
                Telling::ThisCall(_) => self.objecting = true,
                Telling::Sign(true) => (self.showing, self.taken_back) = (true, false),
                Telling::Sign(false) => (self.hiding, self.taken_back) = (true, true),
            }
            return ToSend::Now(telling);
        }
        wait.map_or(ToSend::Nothing, ToSend::Later)
    }

    /// What became of it. What the organization said with it is taken before.
    pub fn done(&mut self, telling: Telling, answer: Result<(), Asked>, now: Instant) {
        let shown = self.mine().is_some_and(|mine| mine.sign_shown);
        let agreed = self.mine().is_some_and(|mine| mine.consent == CallConsent::Yes);
        let worked = match telling {
            Telling::EveryCall(Standing::Off) => {
                self.refusing = false;
                if answer == Err(Asked::Lost) {
                    self.every = Some(Standing::Off);
                }
                answer.is_ok()
            }
            Telling::EveryCall(_) | Telling::ThisCall(InCall::Yes) => {
                self.answering = false;
                // A no that came after it has the last word.
                self.lost = answer.is_err() && !self.objects;
                self.unsure |= answer.is_ok() && matches!(telling, Telling::EveryCall(_));
                true
            }
            Telling::ThisCall(_) => {
                self.objecting = false;
                // What is refused now would be refused again.
                self.objection_heard = answer != Err(Asked::Lost);
                answer.is_ok() && !agreed
            }
            Telling::Sign(true) => {
                self.showing = false;
                answer.is_ok() && (shown || !self.is_due())
            }
            Telling::Sign(false) => {
                self.hiding = false;
                answer.is_ok() && !shown
            }
        };
        if let Some(rest) = self.rest(telling) {
            if worked { *rest = Rest::default() } else { rest.failed(now) }
        }
    }
}
