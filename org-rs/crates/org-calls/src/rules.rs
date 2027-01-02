//! The rules of a call, without a clock, a database or a network: what it is now, what somebody
//! does or what is seen, and what it is then.
use crate::consent::{words, Consent, Rule, Source, Terms};

/// How long it rings.
pub const RING_MS: i64 = 45_000;
/// How long the two have to be in it once it is answered.
pub const CONNECT_MS: i64 = 20_000;
/// How long somebody who was cut off has to come back.
pub const AWAY_MS: i64 = 30_000;
/// How long an app has to say that it shows the sign.
pub const SIGN_MS: i64 = 10_000;

words! {
    Media { Audio = "audio", Video = "video" }
}

words! {
    State {
        Ringing = "ringing",
        Connecting = "connecting",
        Active = "active",
        Ended = "ended",
        Declined = "declined",
        Cancelled = "cancelled",
        Missed = "missed",
        Failed = "failed",
    }
}

impl State {
    pub fn is_over(self) -> bool {
        !matches!(self, Self::Ringing | Self::Connecting | Self::Active)
    }

    /// Whether it was answered and is not over.
    pub fn is_on(self) -> bool {
        matches!(self, Self::Connecting | Self::Active)
    }
}

words! {
    /// Why it ended, where its state does not say so.
    Reason {
        Hangup = "hangup",
        /// Somebody was cut off and did not come back in time.
        ConnectionLost = "connection_lost",
        /// It was answered, and they never got through to each other.
        NoMedia = "no_media",
        /// Somebody was in it who does not belong there.
        Security = "security",
        /// One of them left the organization, or their device was signed out.
        PersonRemoved = "person_removed",
        /// The media server went away and they did not find each other again.
        ServerLost = "server_lost",
    }
}

words! {
    TranscriptState {
        /// Nothing is recorded, or was.
        Off = "off",
        /// Both agreed, and nothing is recorded yet.
        Waiting = "waiting",
        Recording = "recording",
        /// The call is over. It was recorded, and nobody has written down what was said.
        NoText = "none",
        /// One of the two has, or an agent of theirs.
        Ready = "ready",
        /// One of the two has deleted that.
        Deleted = "deleted",
    }
}

words! {
    /// Why it is what it is.
    Detail {
        Declined = "declined",
        Withdrawn = "withdrawn",
        /// An app does not show that the call is recorded, so it is not.
        SignNotShown = "sign_not_shown",
        WaitingForSign = "waiting_for_sign",
        WaitingForScribe = "waiting_for_scribe",
        /// There is no room to keep what they say, so it is not recorded.
        NoRoom = "no_room",
        /// It was turned off, here or in the whole organization, or the recorder does not work.
        Unavailable = "unavailable",
    }
}

words! {
    /// Why the recording stopped.
    Pause {
        Ended = "ended",
        Paused = "paused",
        TranscriberRestarted = "transcriber_restarted",
        NoRoom = "no_room",
    }
}

/// Why something that somebody asks for is not done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Over,
    /// Another device of theirs is in the call.
    Elsewhere,
    /// The one who calls does not answer.
    OwnCall,
    NotAnswered,
    /// They have not been told that calls are recorded.
    ConsentUnanswered,
    /// They have not been shown the text that holds now.
    ConsentOutdated,
    /// They said that they never want it.
    TranscriptionOff,
    TranscriptionUnavailable,
}

/// One of the two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub user_id: String,
    /// The one device of theirs that is in the call.
    pub device_id: Option<String>,
    pub joined_at: Option<i64>,
    pub left_at: Option<i64>,
    pub consent: Consent,
    pub consent_at: Option<i64>,
    pub sign_shown: bool,
}

impl Person {
    fn new(user_id: &str, device_id: Option<&str>) -> Self {
        Self {
            user_id: user_id.to_string(),
            device_id: device_id.map(str::to_string),
            joined_at: None,
            left_at: None,
            consent: Consent::Unasked,
            consent_at: None,
            sign_shown: false,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.joined_at.is_some() && self.left_at.is_none()
    }

    fn say(&mut self, consent: Consent, now: i64) {
        if self.consent != consent {
            self.consent = consent;
            self.consent_at = Some(now);
        }
    }
}

/// A time in which the call was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub start_ms: i64,
    pub end: Option<(i64, Pause)>,
}

/// A time in which somebody was cut off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Absence {
    pub user_id: String,
    pub start_ms: i64,
    pub end_ms: Option<i64>,
}

/// Whether the call is recorded, and after it whether there is a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transcript {
    pub state: TranscriptState,
    pub detail: Option<Detail>,
    /// When it became this.
    pub since: i64,
}

/// What a call hangs on that is not in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Around {
    /// What the caller and the callee said beforehand.
    pub rules: [Rule; 2],
    /// The terms under which calls are recorded now. `None`: they are not.
    pub terms: Option<Terms>,
    pub scribe: Scribe,
    pub keeps: Keeps,
}

/// Whether what is said can be kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keeps {
    All,
    /// Only of calls of which something is recorded already. Otherwise a recording would begin and
    /// stop all the time where there is just about enough room.
    Begun,
    /// There is no room for more.
    Nothing,
    /// The recorder cannot write it down, and not for want of room.
    Broken,
}

/// Where the recorder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scribe {
    /// Not in the call. If it was, this is until when it may have recorded.
    Away(Option<i64>),
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub id: String,
    pub room_id: String,
    pub media: Media,
    pub state: State,
    pub reason: Option<Reason>,
    /// The caller and the callee.
    pub people: [Person; 2],
    /// The callee does not want to be rung in this conversation.
    pub silent: bool,
    pub created_at: i64,
    pub expires_at: i64,
    pub answered_at: Option<i64>,
    pub active_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub transcript: Transcript,
    pub windows: Vec<Window>,
    pub absences: Vec<Absence>,
    /// Since when the media server has no room for it, though it is not over.
    pub lost_at: Option<i64>,
}

const CALLER: usize = 0;
const CALLEE: usize = 1;

impl Call {
    pub fn new(
        id: &str,
        room_id: &str,
        media: Media,
        caller: (&str, &str),
        callee: &str,
        now: i64,
    ) -> Self {
        let (user_id, device_id) = caller;
        Self {
            id: id.to_string(),
            room_id: room_id.to_string(),
            media,
            state: State::Ringing,
            reason: None,
            people: [
                Person::new(user_id, Some(device_id)),
                Person::new(callee, None),
            ],
            silent: false,
            created_at: now,
            expires_at: now + RING_MS,
            answered_at: None,
            active_at: None,
            ended_at: None,
            transcript: Transcript {
                state: TranscriptState::Off,
                detail: None,
                since: now,
            },
            windows: Vec::new(),
            absences: Vec::new(),
            lost_at: None,
        }
    }

    pub fn caller(&self) -> &Person {
        &self.people[CALLER]
    }

    pub fn callee(&self) -> &Person {
        &self.people[CALLEE]
    }

    fn place(&self, user_id: &str) -> usize {
        if self.caller().user_id == user_id {
            CALLER
        } else {
            CALLEE
        }
    }

    pub fn person(&self, user_id: &str) -> &Person {
        &self.people[self.place(user_id)]
    }

    pub fn is_of(&self, user_id: &str) -> bool {
        self.people.iter().any(|person| person.user_id == user_id)
    }

    /// Whether this person cannot take another call: whoever calls, and whoever answered. To be
    /// rung is not yet to be in a call.
    pub fn holds(&self, user_id: &str) -> bool {
        self.state.is_on() || (self.state == State::Ringing && self.caller().user_id == user_id)
    }

    fn finish(&mut self, state: State, reason: Option<Reason>, at: i64) {
        self.state = state;
        self.reason = reason;
        self.ended_at = Some(at);
        for person in &mut self.people {
            if person.is_connected() {
                person.left_at = Some(at);
            }
        }
        for absence in &mut self.absences {
            absence.end_ms = absence.end_ms.or(Some(at));
        }
        let after = match (self.windows.is_empty(), self.transcript.detail) {
            (false, _) => (TranscriptState::NoText, None),
            (true, detail) => {
                let why = detail.map(|detail| match detail {
                    Detail::WaitingForSign => Detail::SignNotShown,
                    Detail::WaitingForScribe => Detail::Unavailable,
                    other => other,
                });
                (TranscriptState::Off, why)
            }
        };
        self.become_recorded(after, Pause::Ended, at, at);
    }

    /// What time alone brings about. Each end is dated by its limit and not by when somebody
    /// looked, so a server that was stopped finds the same as one that was not.
    pub fn tick(&mut self, now: i64) {
        match self.state {
            State::Ringing if now >= self.expires_at => {
                self.finish(State::Missed, None, self.expires_at);
            }
            State::Connecting => {
                let limit = self.answered_at.unwrap_or(self.created_at) + CONNECT_MS;
                if now >= limit {
                    self.finish(State::Failed, Some(Reason::NoMedia), limit);
                }
            }
            State::Active => {
                let left = self.people.iter().filter_map(|person| person.left_at).min();
                let limit = left.map(|at| at + AWAY_MS);
                // Whoever was found missing long after they went does not end it in the past.
                let limit = limit.map(|at| at.max(self.active_at.unwrap_or(at)));
                match limit {
                    Some(limit) if now >= limit && self.lost_at.is_some() => {
                        self.finish(State::Failed, Some(Reason::ServerLost), limit);
                    }
                    Some(limit) if now >= limit => {
                        self.finish(State::Ended, Some(Reason::ConnectionLost), limit);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Refuses a device that is not the one of this person in the call.
    fn check_device(&self, place: usize, device_id: &str) -> Result<(), Refusal> {
        match self.people[place].device_id.as_deref() {
            Some(own) if own == device_id => Ok(()),
            Some(_) => Err(Refusal::Elsewhere),
            None => Err(Refusal::NotAnswered),
        }
    }

    /// The first device wins. The same one may ask again, for its answer may have got lost.
    pub fn answer(&mut self, user_id: &str, device_id: &str, now: i64) -> Result<(), Refusal> {
        if self.state.is_over() {
            return Err(Refusal::Over);
        }
        let place = self.place(user_id);
        if place == CALLER {
            return Err(Refusal::OwnCall);
        }
        if self.state.is_on() {
            return self.check_device(place, device_id);
        }
        self.people[CALLEE].device_id = Some(device_id.to_string());
        self.state = State::Connecting;
        self.answered_at = Some(now);
        Ok(())
    }

    /// Somebody does not want it, or not any more. What that makes of it depends on who says so
    /// and when, and not on which button they had before them: the other one may have been faster.
    pub fn leave(&mut self, user_id: &str, device_id: &str, now: i64) -> Result<(), Refusal> {
        let place = self.place(user_id);
        match (self.state, place) {
            (State::Ringing, CALLER) => self.finish(State::Cancelled, None, now),
            (State::Ringing, _) => self.finish(State::Declined, None, now),
            (state, _) if state.is_on() => {
                self.check_device(place, device_id)?;
                self.finish(State::Ended, Some(Reason::Hangup), now);
            }
            _ => {}
        }
        Ok(())
    }

    /// Ends it for a reason that none of the two chose.
    pub fn stop(&mut self, reason: Reason, now: i64) {
        if !self.state.is_over() {
            self.finish(State::Ended, Some(reason), now);
        }
    }

    /// Somebody else came into the call with the way in of this device, which says so.
    pub fn replaced(&mut self, user_id: &str, device_id: &str, now: i64) -> Result<(), Refusal> {
        if !self.state.is_over() {
            self.check_device(self.place(user_id), device_id)?;
            self.stop(Reason::Security, now);
        }
        Ok(())
    }

    /// The device of this person asks for a new way in. An app that starts anew has to say again
    /// that it shows the sign.
    pub fn rejoin(&mut self, user_id: &str, device_id: &str) -> Result<(), Refusal> {
        if self.state.is_over() {
            return Err(Refusal::Over);
        }
        let place = self.place(user_id);
        self.check_device(place, device_id)?;
        self.people[place].sign_shown = false;
        Ok(())
    }

    /// Who is in it, as the media server sees it.
    pub fn seen(&mut self, present: &[&str], now: i64) {
        if self.state.is_over() {
            return;
        }
        for person in &mut self.people {
            let here = present.contains(&person.user_id.as_str());
            if here && !person.is_connected() {
                person.joined_at = person.joined_at.or(Some(now));
                person.left_at = None;
                let user_id = &person.user_id;
                for absence in &mut self.absences {
                    if absence.user_id == *user_id {
                        absence.end_ms = absence.end_ms.or(Some(now));
                    }
                }
            } else if !here && person.is_connected() {
                person.left_at = Some(now);
                self.absences.push(Absence {
                    user_id: person.user_id.clone(),
                    start_ms: now,
                    end_ms: None,
                });
            }
        }
        if self.people.iter().all(Person::is_connected) {
            self.lost_at = None;
            if self.state == State::Connecting {
                self.state = State::Active;
                self.active_at = Some(now);
            }
        }
    }

    /// The line of somebody who is not in it any more was dead since then. That is known only
    /// after it was seen that they are gone.
    pub fn cut_off(&mut self, user_id: &str, since: i64) {
        let place = self.place(user_id);
        let person = &mut self.people[place];
        let (Some(joined_at), Some(left_at)) = (person.joined_at, person.left_at) else {
            return;
        };
        if self.state.is_over() || left_at <= since {
            return;
        }
        let own = |absence: &&Absence| absence.user_id == user_id;
        let back_at = self.absences.iter().filter(own);
        let back_at = back_at.filter_map(|absence| absence.end_ms).max();
        let since = since.max(back_at.unwrap_or(joined_at));
        person.left_at = Some(since);
        for absence in &mut self.absences {
            if absence.user_id == user_id && absence.end_ms.is_none() {
                absence.start_ms = since;
            }
        }
    }

    /// The media server has no room for it any more, so nobody is in it.
    pub fn lost(&mut self, now: i64) {
        if !self.state.is_over() {
            self.seen(&[], now);
            self.lost_at = self.lost_at.or(Some(now));
        }
    }

    /// Agrees to being recorded. Only the device that is in the call says so, since it is the one
    /// that shows what is asked.
    pub fn agree(
        &mut self,
        user_id: &str,
        device_id: &str,
        around: &Around,
        now: i64,
    ) -> Result<(), Refusal> {
        if self.state.is_over() {
            return Err(Refusal::Over);
        }
        let place = self.place(user_id);
        self.check_device(place, device_id)?;
        let terms = around.terms.ok_or(Refusal::TranscriptionUnavailable)?;
        match around.rules[place] {
            Rule::Unanswered => return Err(Refusal::ConsentUnanswered),
            Rule::Outdated => return Err(Refusal::ConsentOutdated),
            Rule::Never => return Err(Refusal::TranscriptionOff),
            Rule::Ask | Rule::Agreed(_) => {}
        }
        let source = Source::Call;
        self.people[place].say(Consent::Yes { source, terms }, now);
        Ok(())
    }

    /// Does not agree, or not any more. Any app of theirs may say so.
    pub fn object(&mut self, user_id: &str, consent: Consent, now: i64) -> Result<(), Refusal> {
        if self.state.is_over() {
            return Err(Refusal::Over);
        }
        let place = self.place(user_id);
        self.people[place].say(consent, now);
        Ok(())
    }

    /// Whether the app of this person shows that the call is recorded.
    pub fn sign(
        &mut self,
        user_id: &str,
        device_id: &str,
        shown: bool,
        now: i64,
    ) -> Result<(), Refusal> {
        if self.state.is_over() {
            return Err(Refusal::Over);
        }
        let place = self.place(user_id);
        self.check_device(place, device_id)?;
        self.people[place].sign_shown = shown;
        // Where it is off for another reason, there is nothing to show.
        let is_wanted = matches!(
            self.transcript.state,
            TranscriptState::Waiting | TranscriptState::Recording
        );
        if !shown && is_wanted {
            let off = (TranscriptState::Off, Some(Detail::SignNotShown));
            self.become_recorded(off, Pause::Paused, now, now);
        }
        Ok(())
    }

    /// Whether both have said yes, and nobody has taken it back.
    pub fn agreed(&self) -> bool {
        self.people.iter().all(|person| person.consent.is_yes())
    }

    /// Whether the recorder may be in the call at this moment.
    pub fn admits_scribe(&self) -> bool {
        self.state.is_on()
            && self.agreed()
            && matches!(
                self.transcript.state,
                TranscriptState::Waiting | TranscriptState::Recording
            )
    }

    /// Brings the recording in line with everything it hangs on. It runs after each change, and it
    /// alone starts one.
    pub fn settle(&mut self, around: &Around, now: i64) {
        if self.state.is_over() {
            return;
        }
        if let Some(terms) = around.terms.filter(|_| self.state.is_on()) {
            for (person, rule) in self.people.iter_mut().zip(around.rules) {
                let consent = person.consent.under(rule, terms);
                person.say(consent, now);
            }
        }
        let next = self.wanted(around, now);
        let (pause, at) = match (next.1, around.scribe) {
            (Some(Detail::WaitingForScribe), Scribe::Away(seen)) => {
                (Pause::TranscriberRestarted, seen.unwrap_or(now).min(now))
            }
            (Some(Detail::NoRoom), _) => (Pause::NoRoom, now),
            (Some(Detail::Unavailable), _) if around.keeps == Keeps::Broken => {
                (Pause::TranscriberRestarted, now)
            }
            _ => (Pause::Paused, now),
        };
        if next.0 == TranscriptState::Off && next.1 != Some(Detail::SignNotShown) {
            for person in &mut self.people {
                person.sign_shown = false;
            }
        }
        self.become_recorded(next, pause, at, now);
    }

    fn wanted(&self, around: &Around, now: i64) -> (TranscriptState, Option<Detail>) {
        let off = |detail| (TranscriptState::Off, detail);
        let waiting = |detail| (TranscriptState::Waiting, Some(detail));
        let said = |consent| self.people.iter().any(|person| person.consent == consent);
        if around.terms.is_none() {
            let was_wanted = self.agreed() || !self.windows.is_empty();
            return off(was_wanted.then_some(Detail::Unavailable));
        }
        if said(Consent::Withdrawn) {
            return off(Some(Detail::Withdrawn));
        }
        if said(Consent::No) {
            return off(Some(Detail::Declined));
        }
        if !self.state.is_on() || !self.agreed() {
            return off(None);
        }
        let now_is = (self.transcript.state, self.transcript.detail);
        // Nobody is asked to show a sign for what is not going to be recorded.
        let begun = !self.windows.is_empty() && now_is.1 != Some(Detail::NoRoom);
        match around.keeps {
            Keeps::All => {}
            Keeps::Begun if begun => {}
            Keeps::Begun | Keeps::Nothing => return off(Some(Detail::NoRoom)),
            Keeps::Broken => return off(Some(Detail::Unavailable)),
        }
        if !self.people.iter().all(|person| person.sign_shown) {
            let refused = off(Some(Detail::SignNotShown));
            let waited =
                now_is == waiting(Detail::WaitingForSign) && now >= self.transcript.since + SIGN_MS;
            return if waited || now_is == refused {
                refused
            } else {
                waiting(Detail::WaitingForSign)
            };
        }
        // Before both are there, there is nothing to hear.
        if self.state != State::Active || around.scribe != Scribe::Ready {
            return waiting(Detail::WaitingForScribe);
        }
        (TranscriptState::Recording, None)
    }

    /// `at` is when a recording that this ends had its last word.
    fn become_recorded(
        &mut self,
        next: (TranscriptState, Option<Detail>),
        pause: Pause,
        at: i64,
        now: i64,
    ) {
        if (self.transcript.state, self.transcript.detail) == next {
            return;
        }
        let was = self.transcript.state;
        if was == TranscriptState::Recording && next.0 != TranscriptState::Recording {
            if let Some(window) = self.windows.last_mut() {
                window.end = Some((at.max(window.start_ms), pause));
            }
        }
        if next.0 == TranscriptState::Recording && was != TranscriptState::Recording {
            // Two windows never begin at the same moment, for that is what tells them apart.
            let after = self.windows.last().map_or(now, |last| {
                last.end.map_or(now, |(end, _)| end.max(last.start_ms + 1))
            });
            self.windows.push(Window {
                start_ms: now.max(after),
                end: None,
            });
        }
        self.transcript = Transcript {
            state: next.0,
            detail: next.1,
            since: now,
        };
    }

    /// Somebody has written down what was said, or deleted that.
    pub fn written_down(&mut self, state: TranscriptState, now: i64) {
        self.transcript = Transcript {
            state,
            detail: None,
            since: now,
        };
    }

    /// Whether time alone has made something else of it than what is written down.
    pub fn is_due(&self, now: i64) -> bool {
        let mut later = self.clone();
        later.tick(now);
        later.state != self.state
    }
}
