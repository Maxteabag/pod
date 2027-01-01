//! Whether a call may be written down: what the person said beforehand and in
//! it, and what the organization is told of it.
//!
//! A call asks nothing of its own. Whoever joined has read what becomes of
//! calls, and somebody from before reads it where their organization is. Until
//! then it is a no. Only who wants to be asked each time is asked here.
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

/// What is said where nothing is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    NotTranscribed,
    /// The person has not read yet what it means.
    Undecided,
    /// Both agreed, and the other app does not show the sign.
    UntilTheirSign,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Telling {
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
}

pub struct Transcribing {
    me: UserId,
    call: Option<Call>,
    standing: Option<StandingAnswer>,
    chat: Transcribe,

    // What the person did.
    /// They can see the sign, and heard that the call is written down.
    seen: bool,
    /// A yes to this call that is not sent yet.
    yes: bool,
    /// They do not want this call to be written down.
    objects: bool,

    // What became of that.
    /// A yes is on its way.
    answering: bool,
    /// It did not arrive, so the question is there again.
    lost: bool,
    /// What they said beforehand has changed, and the call as it is known is
    /// from before that.
    unsure: bool,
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
            yes: false,
            objects: false,
            answering: false,
            lost: false,
            unsure: false,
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
        self.unsure |= self.standing.is_some_and(|before| before.answer != standing.answer);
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
        let answer = self.standing?.answer;
        let unasked = self.is_on() && self.mine().is_some_and(|mine| mine.consent == CallConsent::Unasked);
        Some(match (self.chat, answer) {
            (Transcribe::Never, _) | (Transcribe::Default, Some(Standing::Off)) => Rule::Never,
            (_, None) => Rule::Unanswered,
            (Transcribe::Ask, _) | (Transcribe::Default, Some(Standing::Ask)) => Rule::Ask,
            // It was chosen for another text, and so the organization does
            // not take it for a yes.
            (Transcribe::Always, _) if unasked && !self.unsure => Rule::Ask,
            (Transcribe::Always, _) | (Transcribe::Default, Some(Standing::Always)) => Rule::Agreed,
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

    /// Whether they are asked about this call. One that rings is answered first.
    pub fn asks(&self) -> bool {
        let unasked = self.is_on() && self.mine().is_some_and(|mine| mine.consent == CallConsent::Unasked);
        let answered = self.objects || self.yes || self.answering;
        unasked && !answered && self.call.as_ref().is_some_and(|call| call.transcript.available) && self.rule() == Some(Rule::Ask)
    }

    /// The last answer did not arrive.
    pub fn is_lost(&self) -> bool {
        self.lost && self.asks()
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
        if self.asks() {
            return None;
        }
        if self.sign() {
            let waits = mine.sign_shown && !theirs.sign_shown && call.transcript.why == Some(TranscriptWhy::SignNotShown);
            return waits.then_some(Note::UntilTheirSign);
        }
        match self.rule() {
            _ if self.objects => Some(Note::NotTranscribed),
            // Another text is current than the one that this app can show.
            Some(Rule::Unanswered) => Some(if self.standing?.text == CALL_TEXT { Note::Undecided } else { Note::NotTranscribed }),
            Some(Rule::Never) => Some(Note::NotTranscribed),
            _ => (mine.consent != CallConsent::Unasked).then_some(Note::NotTranscribed),
        }
    }

    // ---- what the person does

    /// Whether they can see the sign now, and were told aloud.
    pub fn see(&mut self, seen: bool) {
        self.seen = seen;
    }

    pub fn answer(&mut self, yes: bool) {
        if !yes {
            self.object();
        } else if self.asks() {
            (self.yes, self.lost) = (true, false);
        }
    }

    /// Not this call, or not any more.
    pub fn object(&mut self) {
        if self.is_over() {
            return;
        }
        (self.objects, self.objection_heard, self.yes, self.lost) = (true, false, false, false);
        self.rests.object = Rest::default();
    }

    // ---- what is to be sent

    fn due(&self) -> Vec<Telling> {
        let mut due = Vec::new();
        if self.is_over() {
            return due;
        }
        let (up, shown) = (self.sign() && self.seen, self.mine().is_some_and(|mine| mine.sign_shown));
        if !up && !self.hiding && (shown || self.showing && !self.taken_back) {
            due.push(Telling::Sign(false));
        }
        let agreed = self.mine().is_some_and(|mine| mine.consent == CallConsent::Yes);
        // A yes from before the no may arrive after it.
        if self.objects && !self.objecting && (agreed || !self.objection_heard) {
            due.push(Telling::ThisCall(if agreed { InCall::Withdrawn } else { InCall::No }));
        }
        if self.yes && self.is_on() {
            due.push(Telling::ThisCall(InCall::Yes));
        }
        if up && !shown && !self.showing && !self.hiding {
            due.push(Telling::Sign(true));
        }
        due
    }

    fn rest(&mut self, telling: Telling) -> Option<&mut Rest> {
        match telling {
            Telling::Sign(true) => Some(&mut self.rests.show),
            Telling::Sign(false) => Some(&mut self.rests.hide),
            Telling::ThisCall(InCall::No | InCall::Withdrawn) => Some(&mut self.rests.object),
            // A yes is sent once.
            Telling::ThisCall(InCall::Yes) => None,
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
            Telling::ThisCall(InCall::Yes) => {
                self.answering = false;
                // A no that came after it has the last word.
                self.lost = answer.is_err() && !self.objects;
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
