//! Calls with teammates: one at a time, whichever organization it is in.
//!
//! The organization says what becomes of a call, and an engine of its own
//! carries the sound and the pictures ([`CallEngine`]). What is here keeps the
//! two in step: a call goes on only as long as both of them say so.

mod follow;
mod lines;
mod ticks;
mod written;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use clarp_calls::{Ask, Begin, CallEngine, Picture, Them, Trouble, WayIn, Whose};
use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::{Call, CallId, CallState, OrgFailure, RoomId};
use clarp_core::people::Transcribing;

use super::{OnTheLine, Organization, People, PeopleChange, Remote};

pub(super) use lines::Lines;
use ticks::Ticks;
pub(super) use written::Agreed;

/// How long somebody who was cut off has to come back, by the organization's
/// rules.
const BACK: Duration = Duration::from_secs(30);
/// Before something that did not arrive is said again.
const AGAIN: Duration = Duration::from_secs(1);
/// How often a call is asked for before it is given up.
const TRIES: u32 = 3;
/// How often a good-bye is said. The organization ends a call by itself when
/// nobody is in it any more.
const GOODBYES: u32 = 12;
/// Before a call is asked for once more that came there before the good-bye
/// to the one before it.
const SOON: Duration = Duration::from_millis(250);
/// How long after it was given up a call can still turn up.
const TURNS_UP: Duration = Duration::from_secs(60);
/// How far the organization's clock may be from the one of this computer.
const CLOCKS: Duration = Duration::from_secs(2);
/// What an organization says to somebody who it takes to be in a call.
const IN_A_CALL: &str = "already_in_call";

/// How a call stands, for the one who looks at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallStage {
    /// The organization was asked for it.
    Asking,
    /// At the other person.
    Ringing,
    Connecting,
    Talking,
    /// One of the two is cut off, and comes back by themselves or not.
    Reconnecting(Whose),
    Over(CallOver),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOver {
    HungUp,
    Declined,
    NotAnswered,
    /// Another device of this person took it.
    Elsewhere,
    /// Somebody was cut off and did not come back.
    Lost,
    /// Nobody heard anybody.
    NotConnected,
    /// Somebody came in under the name of one of the two.
    Security,
    /// One of the two is not in the organization any more.
    Removed,
    /// This person has to sign in again.
    SignedOut,
    /// There is nothing on this computer that carries calls.
    NoEngine,
    /// It did not begin, for this reason.
    Refused(String),
}

/// Somebody calls this person.
pub struct Ring {
    pub chat: ChatKey,
    /// With pictures.
    pub video: bool,
    run: u64,
    since: Instant,
    call: Call,
}

impl Ring {
    /// The agent of whoever calls that asked for it.
    pub fn asked_by(&self) -> Option<&str> {
        self.call.asked_by()
    }

    /// When it stops by itself.
    fn until(&self) -> Instant {
        self.since + rings_for(&self.call)
    }
}

/// The two clocks may differ, so only how long it rings is taken from the
/// organization's.
fn rings_for(call: &Call) -> Duration {
    let ms = (call.expires_ms - call.created_ms).clamp(1_000, 60_000);
    Duration::from_millis(ms.unsigned_abs())
}

/// Where this computer is with the sound of a call.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    /// It has no way in yet.
    Outside,
    /// It goes in for the first time.
    Entering,
    In,
    /// Its connection is gone since then.
    Away(Instant),
    /// The room was closed. What that means is the organization's to say.
    Closed(Instant),
}

/// The call this person is in, or is making.
pub struct LiveCall {
    pub chat: ChatKey,
    /// This person began it.
    pub outgoing: bool,
    /// It began as a call with pictures.
    pub video: bool,
    pub muted: bool,
    /// This person hears the other one.
    pub speaker: bool,
    pub camera: bool,
    /// What the other person does, while they are in it.
    pub them: Option<Them>,
    /// How loud this person is, and the other one, from 0 to 1.
    pub levels: (f32, f32),
    /// Something is missing on this computer, and it goes on without it.
    pub trouble: Option<Trouble>,
    /// Since when they talk.
    pub since: Option<Instant>,

    begun: Instant,
    run: u64,
    user: UserId,
    /// Who had this app call, where it was not the person themselves.
    by: Option<Remote>,
    /// The same for the last answer about writing it down.
    answered_by: Option<Remote>,
    /// Tells its answers from those of a call before it.
    number: u64,
    call: Option<Call>,
    media: Option<Box<dyn CallEngine>>,
    line: Line,
    over: Option<CallOver>,
    text: Transcribing,
    /// The last way in did not open.
    failed: bool,
    /// Since when it has the sound, unless that broke off.
    entered: Option<Instant>,
    /// It has gone in again without a rest before.
    hurried: bool,
    /// How it was when somebody last looked, and since when.
    stood: (CallStage, Instant),
    /// Something about writing it down is said again in a while.
    rests: bool,
}

impl LiveCall {
    pub fn stage(&self) -> CallStage {
        if let Some(over) = &self.over {
            return CallStage::Over(over.clone());
        }
        let talked = self.since.is_some();
        let state = self.call.as_ref().map(|call| call.state);
        match (self.line, self.them) {
            (Line::Away(_), _) if talked => CallStage::Reconnecting(Whose::Mine),
            (Line::In, Some(them)) if talked && them.lost => CallStage::Reconnecting(Whose::Theirs),
            (Line::In | Line::Closed(_), Some(_)) => CallStage::Talking,
            (Line::In, None) if talked => CallStage::Reconnecting(Whose::Theirs),
            _ if self.outgoing && state.is_none() => CallStage::Asking,
            _ if self.outgoing && state == Some(CallState::Ringing) => CallStage::Ringing,
            _ => CallStage::Connecting,
        }
    }

    /// Tells it from the calls before it.
    pub fn id(&self) -> u64 {
        self.number
    }

    /// As the organization has it, once it has.
    pub fn call(&self) -> Option<&Call> {
        self.call.as_ref()
    }

    /// The agent of whoever called that asked for it.
    pub fn asked_by(&self) -> Option<&str> {
        match &self.call {
            Some(call) => call.asked_by(),
            None => self.by.as_ref()?.agent(),
        }
    }

    pub fn is_over(&self) -> bool {
        self.over.is_some()
    }
}

/// How a call is left.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Goodbye {
    Cancel,
    Decline,
    End,
    /// Somebody else came in under this person's name.
    Replaced,
}

/// A call that was asked for, and given up before the organization had said
/// which one it is. It may be there all the same.
struct GivenUp {
    run: u64,
    room: RoomId,
    since: Instant,
    /// How long it had been asked for by then.
    asked: Duration,
}

impl GivenUp {
    fn is_in(&self, run: u64, room: &RoomId) -> bool {
        self.run == run && self.room == *room && self.since.elapsed() < TURNS_UP
    }

    /// Whether it is the call that began then, by the organization's clock.
    /// Whoever could not call from here may have taken their phone since.
    fn began_at(&self, created_ms: i64) -> bool {
        let age = Duration::from_millis(u64::try_from(chrono::Utc::now().timestamp_millis() - created_ms).unwrap_or_default());
        let given_up = self.since.elapsed();
        age + CLOCKS >= given_up && age <= given_up + self.asked + CLOCKS
    }
}

#[derive(Default)]
pub(super) struct Calls {
    /// What carries them. Without it there are none.
    begin: Option<Begin>,
    live: Option<LiveCall>,
    rings: Vec<Ring>,
    number: u64,
    /// Calls of which the person needs to hear nothing more.
    settled: HashSet<CallId>,
    /// Calls that stopped ringing by themselves, before the organization said
    /// what became of them.
    rang_out: HashSet<CallId>,
    given_up: Vec<GivenUp>,
    /// Calls that were left, until the organization has heard it.
    leaving: HashSet<(u64, CallId)>,
    /// Calls whose transcript the person deletes here, or has deleted.
    deleting: HashSet<CallId>,
    /// Calls that are being read, and whether they are to be read again.
    reads: HashMap<CallId, bool>,
    ticks: Ticks,
    back: Option<Duration>,
}

impl Calls {
    fn live(&mut self, number: u64) -> Option<&mut LiveCall> {
        self.live.as_mut().filter(|live| live.number == number && live.over.is_none())
    }

    /// The call that is going on, if it is this one.
    fn live_as(&mut self, id: &CallId) -> Option<&mut LiveCall> {
        self.live.as_mut().filter(|live| live.over.is_none() && live.call.as_ref().is_some_and(|call| call.id == *id))
    }

    /// Whether this person is in a call of this organization, or is making one.
    fn is_in(&self, run: u64) -> bool {
        self.live.as_ref().is_some_and(|live| live.over.is_none() && live.run == run)
    }

    /// Whether the organization may take this person to be in a call that they
    /// have left.
    fn is_leaving(&self, run: u64) -> bool {
        self.leaving.iter().any(|(of, _)| *of == run) || self.given_up.iter().any(|one| one.is_in(run, &one.room))
    }

    /// Whether an organization does not know yet that this person has left.
    fn is_unheard(&self) -> bool {
        !self.leaving.is_empty() || self.given_up.iter().any(|one| one.since.elapsed() < TURNS_UP)
    }

    /// It is known now which one it was, or that there is none.
    fn not_given_up(&mut self, run: u64, room: &RoomId) {
        self.given_up.retain(|one| !one.is_in(run, room));
    }

    fn back(&self) -> Duration {
        self.back.unwrap_or(BACK)
    }
}

impl Organization {
    /// Calls can be made in it.
    pub fn has_calls(&self) -> bool {
        self.abilities.calls
    }
}

impl People {
    /// What carries the sound and the pictures. Without it this app makes no
    /// calls, and does not ring.
    pub fn set_calls(&mut self, begin: Option<Begin>) {
        self.calls.begin = begin;
    }

    /// For tests that cannot wait as long as a person does.
    #[doc(hidden)]
    pub fn wait_for_calls(&mut self, back: Duration) {
        self.calls.back = Some(back);
    }

    /// Whether this app carries calls at all.
    pub fn carries_calls(&self) -> bool {
        self.calls.begin.is_some()
    }

    /// Whether this person can be called now.
    pub fn can_call(&self, chat: &ChatKey) -> bool {
        self.find(chat).is_some_and(|(at, user)| self.carries_calls() && self.orgs[at].has_calls() && self.orgs[at].takes_messages_to(&user))
    }

    /// The call this person is in, is making, or was in a moment ago.
    pub fn call(&self) -> Option<&LiveCall> {
        self.calls.live.as_ref()
    }

    pub fn is_in_call(&self) -> bool {
        self.calls.live.as_ref().is_some_and(|live| live.over.is_none())
    }

    /// With whom something goes on now, for the list of chats.
    pub fn on_the_line(&self) -> Vec<(ChatKey, OnTheLine)> {
        let rings = self.calls.rings.iter().map(|ring| (ring.chat.clone(), OnTheLine::Rings));
        let live = self.calls.live.iter().filter(|live| live.over.is_none()).map(|live| {
            let now = match live.stage() {
                CallStage::Asking | CallStage::Ringing => OnTheLine::IsCalled,
                _ if live.sign() => OnTheLine::IsTranscribed,
                _ => OnTheLine::Talks,
            };
            (live.chat.clone(), now)
        });
        rings.chain(live).collect()
    }

    /// Who calls, the first one first.
    pub fn rings(&self) -> &[Ring] {
        &self.calls.rings
    }

    // ---- what the person does

    /// False when that cannot be: another call goes on, or nobody can be
    /// called there.
    pub fn start_call(&mut self, chat: &ChatKey, video: bool) -> bool {
        if self.calls.rings.iter().any(|ring| ring.chat == *chat) {
            return self.answer_call(chat, video);
        }
        let Some((at, user)) = self.find(chat).filter(|_| self.can_call(chat) && !self.is_in_call()) else { return false };
        let number = self.new_call(at, &user, true, video, video);
        if self.take_engine(number) {
            self.ask_for_call(at, number, uuid::Uuid::new_v4().to_string(), 0);
        }
        self.settle_calls();
        true
    }

    /// Takes the call of somebody who rings. One that goes on is left first.
    pub fn answer_call(&mut self, chat: &ChatKey, camera: bool) -> bool {
        let Some(place) = self.calls.rings.iter().position(|ring| ring.chat == *chat) else { return false };
        let ring = self.calls.rings.remove(place);
        let Some((at, user)) = self.find(chat) else { return false };
        let before = self.calls.live.take().filter(|live| live.over.is_none());
        // Nobody here knows yet which one that is.
        if let Some((live, at)) = before.as_ref().filter(|live| live.call.is_none()).and_then(|live| Some((live, self.place_of(live.run)?))) {
            self.give_up(at, &live.user, live.begun);
        }
        let number = self.new_call(at, &user, false, ring.video, camera);
        self.calls.settled.insert(ring.call.id.clone());
        if let Some(live) = self.calls.live(number) {
            live.text.take(&ring.call);
            live.call = Some(ring.call);
        }
        // Nobody is in two calls, and the organization says so too.
        match before.and_then(|live| Some((self.place_of(live.run)?, live.call?.id))) {
            Some((at, id)) => {
                let (again, by, left) = (id.clone(), self.acting.clone(), self.take_engine(number));
                let asked = self.ask_itself(at, move |client| async move { client.end_call(&id, false).await }, move |people, at, answer| {
                    if answer.is_err_and(|failure| failure.passes()) {
                        people.say_goodbye(at, again, Goodbye::End, 1);
                    }
                    let before = people.acts_for(by);
                    people.send_answer(number);
                    people.acts_for(before);
                });
                if left && !asked {
                    self.send_answer(number);
                }
            }
            None if self.take_engine(number) => self.send_answer(number),
            None => {}
        }
        self.settle_calls();
        true
    }

    pub fn decline_call(&mut self, chat: &ChatKey) {
        let Some(place) = self.calls.rings.iter().position(|ring| ring.chat == *chat) else { return };
        let ring = self.calls.rings.remove(place);
        self.calls.settled.insert(ring.call.id.clone());
        self.tell(PeopleChange::Call);
        if let Some(at) = self.place_of(ring.run) {
            self.say_goodbye(at, ring.call.id, Goodbye::Decline, 0);
        }
    }

    /// Hangs up, or gives up, or puts away what is said about one that is
    /// over. The person waits for nobody.
    pub fn hang_up(&mut self) {
        let Some(live) = self.calls.live.take() else { return };
        self.tell(PeopleChange::Call);
        let Some(at) = self.place_of(live.run).filter(|_| live.over.is_none()) else { return };
        self.forget_note(at);
        match &live.call {
            Some(call) => {
                let how = if live.outgoing && call.state == CallState::Ringing { Goodbye::Cancel } else { Goodbye::End };
                self.calls.settled.insert(call.id.clone());
                self.say_goodbye(at, call.id.clone(), how, 0);
            }
            // Its answer says which one it was.
            None => self.give_up(at, &live.user, live.begun),
        }
    }

    fn give_up(&mut self, at: usize, user: &UserId, begun: Instant) {
        let org = &self.orgs[at];
        self.calls.given_up.retain(|one| one.since.elapsed() < TURNS_UP);
        if let Some(known) = org.chats.get(user) {
            let room = known.chat.room.clone();
            self.calls.given_up.push(GivenUp { run: org.run, room, since: Instant::now(), asked: begun.elapsed() });
        }
    }

    /// Before the app closes: the other person does not wait for somebody who
    /// is gone. It takes a second at most.
    pub fn leave_calls(&mut self) {
        // Whoever closes the app: that nobody is there any more, it says itself.
        let by = self.acts_for(None);
        self.hang_up();
        let begun = Instant::now();
        while self.calls.is_unheard() && begun.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(10));
            self.changes = self.pump();
        }
        self.acts_for(by);
    }

    pub fn mute_call(&mut self, muted: bool) {
        self.change_call(|live| {
            live.muted = muted;
            Ask::Mute(muted)
        });
        // An app that comes back is muted as it was.
        if let Some(at) = self.calls.live.as_ref().and_then(|live| self.place_of(live.run)) {
            self.keep_note(at);
        }
    }

    pub fn call_speaker(&mut self, on: bool) {
        self.change_call(|live| {
            live.speaker = on;
            Ask::Speaker(on)
        });
    }

    pub fn call_camera(&mut self, on: bool) {
        self.change_call(|live| {
            live.camera = on;
            live.trouble = live.trouble.filter(|trouble| *trouble != Trouble::NoCamera);
            Ask::Camera(on)
        });
    }

    fn change_call(&mut self, change: impl FnOnce(&mut LiveCall) -> Ask) {
        let Some(live) = self.calls.live.as_mut().filter(|live| live.over.is_none()) else { return };
        let ask = change(live);
        // What was not in yet goes in like this.
        if let Some(media) = live.media.as_mut().filter(|_| live.line != Line::Outside) {
            media.ask(ask);
        }
        self.tell(PeopleChange::Call);
    }

    /// The newest picture of one of the two, if nobody has taken it yet.
    pub fn call_picture(&mut self, whose: Whose) -> Option<Picture> {
        self.calls.live.as_mut()?.media.as_mut()?.picture(whose)
    }

    // ---- how it is done

    pub(in crate::people) fn place_of(&self, run: u64) -> Option<usize> {
        self.orgs.iter().position(|org| org.run == run)
    }

    fn new_call(&mut self, at: usize, user: &UserId, outgoing: bool, video: bool, camera: bool) -> u64 {
        let org = &self.orgs[at];
        self.calls.number += 1;
        let stage = if outgoing { CallStage::Asking } else { CallStage::Connecting };
        self.calls.live = Some(LiveCall {
            chat: org.chat_with(user),
            outgoing,
            video,
            muted: false,
            speaker: true,
            camera,
            them: None,
            levels: (0., 0.),
            trouble: None,
            since: None,
            begun: Instant::now(),
            run: org.run,
            user: user.clone(),
            by: self.acting.clone().filter(|_| outgoing),
            answered_by: None,
            number: self.calls.number,
            call: None,
            media: None,
            line: Line::Outside,
            over: None,
            text: Transcribing::new(org.me.clone()),
            failed: false,
            entered: None,
            hurried: false,
            stood: (stage, Instant::now()),
            rests: false,
        });
        self.tell(PeopleChange::Call);
        self.calls.number
    }

    /// Each time somebody goes in, the library that does it starts anew.
    fn take_engine(&mut self, number: u64) -> bool {
        let media = self.calls.begin.as_ref().and_then(|begin| begin(self.wake.clone()));
        let Some(live) = self.calls.live(number) else { return false };
        live.media = media;
        if live.media.is_none() {
            self.end_call(number, CallOver::NoEngine);
            return false;
        }
        true
    }

    fn ask_for_call(&mut self, at: usize, number: u64, nonce: String, tries: u32) {
        let Some(live) = self.calls.live(number) else { return };
        let (run, user, video, by) = (live.run, live.user.clone(), live.video, live.by.clone());
        let agent = by.as_ref().and_then(Remote::agent).map(str::to_owned);
        let leaving = self.calls.is_leaving(run);
        // However often it is asked for, it is for the same one.
        let before = self.acts_for(by);
        let asked = match self.orgs[at].chats.get(&user).map(|known| known.chat.room.clone()) {
            Some(room) => {
                let (name, there) = (nonce.clone(), room.clone());
                self.ask(at, move |client| async move { client.start_call(&room, video, &name, agent.as_deref()).await }, move |people, at, answer| {
                    let waited_for = people.calls.live(number).is_some();
                    match answer {
                        Ok(begun) => {
                            people.calls.not_given_up(run, &there);
                            if !waited_for {
                                // Whoever calls somebody who is just calling them answers that
                                // call, and may have taken it here meanwhile.
                                if people.calls.live_as(&begun.call.id).is_none() {
                                    people.say_goodbye(at, begun.call.id, Goodbye::Cancel, 0);
                                }
                                return;
                            }
                            people.calls.rings.retain(|ring| ring.call.id != begun.call.id);
                            people.enter(at, number, begun.call, begun.way_in);
                        }
                        Err(failure) if waited_for => people.not_begun(at, number, nonce, tries, leaving, &failure),
                        // It may have arrived after all.
                        Err(failure) if failure.passes() => people.stop_given_up(at),
                        Err(_) => people.calls.not_given_up(run, &there),
                    }
                })
            }
            // Nothing was ever said to them.
            None => self.ask(at, move |client| async move { client.open_direct(&user).await }, move |people, at, answer| match answer {
                Ok(chat) => {
                    people.chat_began(at, chat);
                    people.ask_for_call(at, number, nonce, tries);
                }
                Err(failure) => people.not_begun(at, number, nonce, tries, leaving, &failure),
            }),
        };
        self.acts_for(before);
        if !asked {
            self.end_call(number, CallOver::SignedOut);
        }
    }

    /// The same name again makes no second call, if the first one arrived
    /// after all.
    fn not_begun(&mut self, at: usize, number: u64, nonce: String, tries: u32, leaving: bool, failure: &OrgFailure) {
        let Some((user, begun)) = self.calls.live(number).map(|live| (live.user.clone(), live.begun)) else { return };
        if leaving && failure.is(IN_A_CALL) {
            return self.leave_first(at, move |people, at| people.ask_for_call(at, number, nonce, tries));
        }
        let lost = failure.passes() && !failure.is("too_many_calls");
        if lost && tries + 1 < TRIES {
            return self.after(at, AGAIN, move |people, at| people.ask_for_call(at, number, nonce, tries + 1));
        }
        self.end_call(number, CallOver::Refused(failure.sentence()));
        if lost {
            self.give_up(at, &user, begun);
            self.stop_given_up(at);
        }
    }

    /// Nobody here waits for a call, and one that was given up may still ring.
    /// Where this person is in another one of the same organization by now, it
    /// has found that out.
    fn stop_given_up(&mut self, at: usize) {
        if !self.calls.is_in(self.orgs[at].run) {
            self.leave_first(at, |_, _| {});
        }
    }

    /// Goes on with `then` once the organization should know that this person
    /// has left the call before. One that they began elsewhere is not touched,
    /// even if it is the reason why there can be no other one.
    fn leave_first(&mut self, at: usize, then: impl FnOnce(&mut Self, usize) + Send + 'static) {
        let (run, me, number) = (self.orgs[at].run, self.orgs[at].me.clone(), self.calls.number);
        let Some(room) = self.calls.given_up.iter().find(|one| one.is_in(run, &one.room)).map(|one| one.room.clone()) else {
            return self.again(at, SOON, then);
        };
        let there = room.clone();
        self.ask(at, move |client| async move { client.calls(&there, None, 5).await }, move |people, at, answer| {
            let Ok(page) = answer else { return people.again(at, AGAIN, then) };
            // Otherwise another one was begun since, and may be among them.
            if people.calls.number == number || !people.calls.is_in(run) {
                let given_up = &people.calls.given_up;
                let is_it = |call: &Call| given_up.iter().any(|one| one.is_in(run, &room) && one.began_at(call.created_ms));
                let found: Vec<CallId> =
                    page.calls.iter().filter(|call| call.caller == me && !call.state.is_over() && is_it(call)).map(|call| call.id.clone()).collect();
                people.calls.not_given_up(run, &room);
                for id in found {
                    people.calls.settled.insert(id.clone());
                    people.say_goodbye(at, id, Goodbye::Cancel, 0);
                }
            }
            people.again(at, SOON, then);
        });
    }

    fn send_answer(&mut self, number: u64) {
        self.answer_there(number, 0);
    }

    fn answer_there(&mut self, number: u64, tries: u32) {
        let Some(live) = self.calls.live(number) else { return };
        let (run, Some(id)) = (live.run, live.call.as_ref().map(|call| call.id.clone())) else { return };
        let Some(at) = self.place_of(run) else { return };
        let leaving = self.calls.is_leaving(run);
        let asked = self.ask(at, move |client| async move { client.answer_call(&id).await }, move |people, at, answer| match answer {
            Ok(taken) => {
                if people.calls.live(number).is_some() {
                    people.enter(at, number, taken.call, taken.way_in);
                }
            }
            Err(failure) if leaving && failure.is(IN_A_CALL) => people.leave_first(at, move |people, _| people.answer_there(number, tries)),
            Err(failure) if failure.passes() && tries + 1 < TRIES => {
                people.again(at, AGAIN, move |people, _| people.answer_there(number, tries + 1));
            }
            Err(failure) => people.end_call(number, match &failure {
                failure if failure.is("answered_elsewhere") => CallOver::Elsewhere,
                failure if failure.is("call_over") => CallOver::HungUp,
                failure => CallOver::Refused(failure.sentence()),
            }),
        });
        if !asked {
            self.end_call(number, CallOver::SignedOut);
        }
    }

    /// Goes in with what the organization gave for it.
    fn enter(&mut self, at: usize, number: u64, call: Call, way_in: Option<WayIn>) {
        let id = call.id.clone();
        // Only now it is known which one it is.
        if let Some(live) = self.calls.live(number).filter(|live| live.call.is_none()) {
            live.call = Some(call.clone());
        }
        self.take_call(at, call);
        let Some(live) = self.calls.live(number) else { return };
        let (Some(way_in), Some(media)) = (way_in, live.media.as_mut()) else {
            self.end_call(number, CallOver::NotConnected);
            return self.say_goodbye(at, id, Goodbye::End, 0);
        };
        media.ask(Ask::Join { way_in, muted: live.muted, camera: live.camera });
        if !live.speaker {
            media.ask(Ask::Speaker(false));
        }
        if live.line == Line::Outside {
            live.line = Line::Entering;
        }
        self.keep_note(at);
    }

    /// It is over for this person. Why, is there until they put it away.
    fn end_call(&mut self, number: u64, why: CallOver) {
        let Some(live) = self.calls.live(number) else { return };
        // That tells it to leave.
        live.media = None;
        live.over = Some(why);
        let run = live.run;
        if let Some(call) = &live.call {
            let id = call.id.clone();
            self.calls.settled.insert(id);
        }
        if let Some(at) = self.place_of(run) {
            self.forget_note(at);
        }
        self.tell(PeopleChange::Call);
    }

    /// Says that this person does not want a call, or not any more, until the
    /// organization has heard it.
    fn say_goodbye(&mut self, at: usize, id: CallId, how: Goodbye, tries: u32) {
        let (again, left) = (id.clone(), (self.orgs[at].run, id.clone()));
        let heard = left.clone();
        let asked = self.ask_itself(at, move |client| async move {
            match how {
                Goodbye::Cancel => client.cancel_call(&id).await,
                Goodbye::Decline => client.decline_call(&id).await,
                Goodbye::End => client.end_call(&id, false).await,
                Goodbye::Replaced => client.end_call(&id, true).await,
            }
        }, move |people, at, answer| {
            if answer.as_ref().is_err_and(OrgFailure::passes) && tries < GOODBYES {
                return people.again(at, AGAIN * (tries + 1).min(5), move |people, at| people.say_goodbye(at, again, how, tries + 1));
            }
            people.calls.leaving.remove(&heard);
            if let Ok(call) = answer {
                people.take_call(at, call);
            }
        });
        if asked {
            self.calls.leaving.insert(left);
        }
    }

    // ---- an app that was gone for a moment

    fn keep_note(&self, at: usize) {
        let org = &self.orgs[at];
        let live = self.calls.live.as_ref().filter(|live| live.over.is_none() && live.run == org.run);
        if let Some((live, call)) = live.and_then(|live| Some((live, live.call.as_ref()?))) {
            let mut note = call.id.saved();
            note["muted"] = live.muted.into();
            self.disk.write(org.place.call(), note.to_string());
        }
    }

    fn forget_note(&self, at: usize) {
        self.disk.remove(self.orgs[at].place.call());
    }
}
