//! Having a call written down: [`Transcribing`] says what is to be asked and
//! sent, and what is here sends it. What the person answered once for all
//! calls is the organization's to keep.

use std::time::{Duration, Instant};

use clarp_core::org_client::{CallId, InCall, OrgFailure, OrgKey, Standing, StandingAnswer};
use clarp_core::people::{Asked, CALL_TEXT, Note, Telling, ToSend, Transcribing};

use super::super::reading::Reading;
use super::super::{AGAIN, People, PeopleChange, Remote};
use super::LiveCall;

/// What the person answered once for all calls in an organization.
#[derive(Default)]
pub(in crate::people) struct Agreed {
    asking: Reading,
    said: Option<StandingAnswer>,
    /// What they decided last and who did it for them, until it can go.
    next: Option<(Standing, Option<Remote>)>,
    telling: bool,
    /// Why the last answer was not kept.
    problem: Option<String>,
}

fn became<T>(answer: &Result<T, OrgFailure>) -> Result<(), Asked> {
    match answer {
        Ok(_) => Ok(()),
        Err(failure) if failure.passes() => Err(Asked::Lost),
        Err(_) => Err(Asked::Refused),
    }
}

impl LiveCall {
    /// Whether the person is asked about writing it down, as they want to be
    /// each time.
    pub fn asks(&self) -> bool {
        self.over.is_none() && self.text.asks()
    }

    /// Their last answer did not arrive.
    pub fn is_answer_lost(&self) -> bool {
        self.text.is_lost()
    }

    /// Whether the sign has to be there.
    pub fn sign(&self) -> bool {
        self.over.is_none() && self.text.sign()
    }

    pub fn note(&self) -> Option<Note> {
        self.over.is_none().then(|| self.text.note()).flatten()
    }
}

impl People {
    // ---- in a call

    pub fn answer_in_call(&mut self, yes: bool) {
        self.answer_about_text(|text| text.answer(yes));
    }

    /// The person does not want this call to be written down any more.
    pub fn stop_transcribing(&mut self) {
        self.answer_about_text(Transcribing::object);
    }

    /// It may be sent later, or more than once, and a yes is theirs who gave
    /// it.
    fn answer_about_text(&mut self, answer: impl FnOnce(&mut Transcribing)) {
        let by = self.acting.clone();
        self.about_text(|live| {
            live.answered_by = by;
            answer(&mut live.text);
        });
    }

    /// Whether the person can see the sign at this moment, and heard that the
    /// call is written down. Only the window knows.
    pub fn sign_seen(&mut self, seen: bool) {
        self.about_text(|live| live.text.see(seen));
    }

    fn about_text(&mut self, what: impl FnOnce(&mut LiveCall)) {
        let Some(live) = self.calls.live.as_mut().filter(|live| live.over.is_none()) else { return };
        what(live);
        self.tell(PeopleChange::Call);
        self.settle_calls();
    }

    /// Sends what there is to be sent.
    pub(super) fn settle_text(&mut self) {
        let Some((number, run)) = self.calls.live.as_ref().filter(|live| live.over.is_none()).map(|live| (live.number, live.run)) else { return };
        let Some(at) = self.place_of(run) else { return };
        let org = &self.orgs[at];
        let Some(live) = self.calls.live.as_mut() else { return };
        if let Some(said) = org.agreed.said {
            live.text.know(said);
        }
        if let Some(known) = org.chats.get(&live.user) {
            live.text.chat(known.chat.settings.transcribe);
        }
        let Some(id) = live.call.as_ref().map(|call| call.id.clone()) else { return };
        loop {
            let Some(live) = self.calls.live(number) else { return };
            match live.text.next(Instant::now()) {
                ToSend::Now(telling) => self.send_telling(at, number, &id, telling),
                ToSend::Later(wait) => {
                    if !std::mem::replace(&mut live.rests, true) {
                        self.after(at, wait.max(Duration::from_millis(20)), move |people, _| {
                            if let Some(live) = people.calls.live(number) {
                                live.rests = false;
                            }
                        });
                    }
                    return;
                }
                ToSend::Nothing => return,
            }
        }
    }

    fn send_telling(&mut self, at: usize, number: u64, id: &CallId, telling: Telling) {
        let call = id.clone();
        let sent = match telling {
            Telling::ThisCall(answer) => {
                // Whoever says no needs nobody's leave for it, and is not named.
                let by = self.calls.live(number).and_then(|live| live.answered_by.clone()).filter(|_| answer == InCall::Yes);
                let before = self.acts_for(by);
                let sent = self.ask(at, move |client| async move { client.consent(&call, answer).await }, move |people, at, answer| {
                    let became = became(&answer);
                    if let Ok(call) = answer {
                        people.take_call(at, call);
                    }
                    people.text_told(number, telling, became);
                });
                self.acts_for(before);
                sent
            }
            Telling::Sign(shown) => {
                self.ask_itself(at, move |client| async move { client.show_sign(&call, shown).await }, move |people, at, answer| {
                    let became = became(&answer);
                    if let Ok(call) = answer {
                        people.take_call(at, call);
                    }
                    people.text_told(number, telling, became);
                })
            }
        };
        if !sent {
            self.text_told(number, telling, Err(Asked::Lost));
        }
    }

    fn text_told(&mut self, number: u64, telling: Telling, became: Result<(), Asked>) {
        if let Some(live) = self.calls.live(number) {
            live.text.done(telling, became, Instant::now());
            self.tell(PeopleChange::Call);
        }
    }

    // ---- once for all calls

    /// What the person answered, as the organization has it. Nothing where it
    /// does not write calls down, has not said yet, or asks them nothing.
    pub fn standing(&self, org: &OrgKey) -> Option<StandingAnswer> {
        self.organization(org)?.agreed.said.filter(|said| !said.guest)
    }

    pub fn standing_problem(&self, org: &OrgKey) -> Option<&str> {
        self.organization(org)?.agreed.problem.as_deref()
    }

    pub(in crate::people) fn read_standing(&mut self, at: usize) {
        if !self.orgs[at].abilities.transcripts {
            return;
        }
        let Some(turn) = self.orgs[at].agreed.asking.begin() else { return };
        let asked = self.ask(at, |client| async move { client.standing().await }, move |people, at, answer| {
            let org = &mut people.orgs[at];
            if !org.agreed.asking.waits_for(turn) {
                return;
            }
            let again = org.agreed.asking.end();
            match answer {
                Ok(said) => {
                    // What they decided arrived after all, or they did it elsewhere.
                    if org.agreed.said.is_some_and(|before| before.answer != said.answer) {
                        org.agreed.problem = None;
                    }
                    org.agreed.said = Some(said);
                    people.tell(PeopleChange::Account);
                }
                Err(failure) if failure.passes() && org.listening => people.after(at, AGAIN, Self::read_standing),
                Err(_) => {}
            }
            if again {
                people.read_standing(at);
            }
        });
        if !asked {
            self.orgs[at].agreed.asking.drop_answer();
        }
    }

    /// The person decides for all calls from now on, with the text before
    /// them. What they decide last is what holds.
    pub fn answer_standing(&mut self, org: &OrgKey, answer: Standing) {
        let Some(at) = self.at(org) else { return };
        let by = self.acting.clone();
        let agreed = &mut self.orgs[at].agreed;
        (agreed.problem, agreed.next) = (None, Some((answer, by)));
        self.tell_standing(at);
        self.tell(PeopleChange::Account);
    }

    /// Two on their way could arrive in the other order, and then a yes
    /// would outlive the no after it.
    fn tell_standing(&mut self, at: usize) {
        if self.orgs[at].agreed.telling {
            return;
        }
        let Some((answer, by)) = self.orgs[at].agreed.next.take() else { return };
        let before = self.acts_for(by);
        let sent = self.ask(at, move |client| async move { client.answer_standing(answer, CALL_TEXT).await }, |people, at, answer| {
            let agreed = &mut people.orgs[at].agreed;
            (agreed.telling, agreed.problem) = (false, answer.as_ref().err().map(OrgFailure::sentence));
            people.take_standing(at, answer);
            // It counts for the call that is on, too, and that shows in it.
            let run = people.orgs[at].run;
            let on = people.calls.live.as_ref().filter(|live| live.over.is_none() && live.run == run);
            if let Some(call) = on.and_then(|live| live.call.as_ref()).map(|call| call.id.clone()) {
                people.read_call(at, call);
            }
            people.tell_standing(at);
        });
        self.acts_for(before);
        let agreed = &mut self.orgs[at].agreed;
        agreed.telling = sent;
        if !sent {
            agreed.problem = Some(OrgFailure::SignedOut.sentence());
        }
    }

    fn take_standing(&mut self, at: usize, answer: Result<StandingAnswer, OrgFailure>) {
        match answer {
            Ok(said) => {
                let agreed = &mut self.orgs[at].agreed;
                agreed.said = Some(said);
                // What is on its way may be from before that.
                if agreed.asking.drop_answer() {
                    self.read_standing(at);
                }
            }
            // The text was another one by now, or it arrived and nobody here
            // heard so.
            Err(_) => self.read_standing(at),
        }
        self.tell(PeopleChange::Account);
    }
}
