//! Having a call written down: [`Transcribing`] says what is to be asked and
//! sent, and what is here sends it. What the person answered once for all
//! calls is the organization's to keep.

use std::time::{Duration, Instant};

use clarp_core::org_client::{CallId, OrgFailure, OrgKey, Standing, StandingAnswer};
use clarp_core::people::{Asked, CALL_TEXT, Note, Question, Telling, ToSend};

use super::super::reading::Once;
use super::super::{AGAIN, People, PeopleChange};
use super::LiveCall;

/// What the person answered once for all calls in an organization.
#[derive(Default)]
pub(in crate::people) struct Agreed {
    asking: Once,
    said: Option<StandingAnswer>,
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
    /// What the person is asked about writing it down.
    pub fn question(&self) -> Option<Question> {
        self.over.is_none().then(|| self.text.question()).flatten()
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

    pub fn answer_every_call(&mut self, yes: bool) {
        self.about_text(|live| live.text.answer_every_call(yes));
    }

    pub fn answer_this_call(&mut self, yes: bool) {
        self.about_text(|live| live.text.answer_this_call(yes));
    }

    /// The person does not want this call to be written down any more.
    pub fn stop_transcribing(&mut self) {
        self.about_text(|live| live.text.object());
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
            Telling::EveryCall(answer) => self.ask(at, move |client| async move { client.answer_standing(answer, CALL_TEXT).await }, move |people, at, answer| {
                let became = became(&answer);
                people.take_standing(at, answer);
                people.text_told(number, telling, became);
                // It counts for this call too, and that shows in it.
                if people.calls.live(number).is_some() {
                    people.read_call(at, call);
                }
            }),
            Telling::ThisCall(answer) => {
                let call = call.clone();
                self.ask(at, move |client| async move { client.consent(&call, answer).await }, move |people, at, answer| {
                    let became = became(&answer);
                    if let Ok(call) = answer {
                        people.take_call(at, call);
                    }
                    people.text_told(number, telling, became);
                })
            }
            Telling::Sign(shown) => {
                let call = call.clone();
                self.ask(at, move |client| async move { client.show_sign(&call, shown).await }, move |people, at, answer| {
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
    /// does not write calls down, or has not said yet.
    pub fn standing(&self, org: &OrgKey) -> Option<StandingAnswer> {
        self.organization(org)?.agreed.said
    }

    pub fn standing_problem(&self, org: &OrgKey) -> Option<&str> {
        self.organization(org)?.agreed.problem.as_deref()
    }

    pub(in crate::people) fn read_standing(&mut self, at: usize) {
        let org = &mut self.orgs[at];
        if !org.abilities.transcripts || !org.agreed.asking.begin() {
            return;
        }
        self.ask(at, |client| async move { client.standing().await }, |people, at, answer| {
            let org = &mut people.orgs[at];
            let again = org.agreed.asking.end();
            match answer {
                Ok(said) => {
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
    }

    /// The person decides for all calls from now on, with the text before
    /// them.
    pub fn answer_standing(&mut self, org: &OrgKey, answer: Standing) {
        let Some(at) = self.at(org) else { return };
        self.orgs[at].agreed.problem = None;
        let sent = self.ask(at, move |client| async move { client.answer_standing(answer, CALL_TEXT).await }, |people, at, answer| {
            people.orgs[at].agreed.problem = answer.as_ref().err().map(OrgFailure::sentence);
            people.take_standing(at, answer);
        });
        if !sent {
            self.orgs[at].agreed.problem = Some(OrgFailure::SignedOut.sentence());
        }
        self.tell(PeopleChange::Account);
    }

    fn take_standing(&mut self, at: usize, answer: Result<StandingAnswer, OrgFailure>) {
        match answer {
            Ok(said) => self.orgs[at].agreed.said = Some(said),
            // The text was another one by now, or something else changed.
            Err(failure) if !failure.passes() => self.read_standing(at),
            Err(_) => {}
        }
        self.tell(PeopleChange::Account);
    }
}
