//! What becomes of a call, by the organization's word and by what is heard of
//! its sound.

use std::time::{Duration, Instant};

use clarp_calls::{Heard, Out, Trouble};
use clarp_core::org_client::{Call, CallEnd, CallId, CallNews, CallState};

use super::super::{People, PeopleChange, now_ms};
use super::{AGAIN, CallOver, CallStage, Goodbye, Line, Ring, rings_for};

/// How often somebody looks at the time while a call goes on.
const TICK: Duration = Duration::from_millis(500);
/// A connection that held this long is no bad one. Another one is asked for
/// at once when it breaks.
const STEADY: Duration = Duration::from_secs(5);
/// How long a call may take to begin, by the organization's rules.
const CONNECT: Duration = Duration::from_secs(20);
/// The organization's word may come this much later than the limit it is
/// about.
const LATE: Duration = Duration::from_secs(5);

fn ending(call: &Call, outgoing: bool) -> CallOver {
    match (call.state, call.end) {
        (CallState::Declined, _) if outgoing => CallOver::Declined,
        (CallState::Missed, _) if outgoing => CallOver::NotAnswered,
        (_, Some(CallEnd::ConnectionLost | CallEnd::ServerLost)) => CallOver::Lost,
        (_, Some(CallEnd::Security)) => CallOver::Security,
        (_, Some(CallEnd::PersonRemoved)) => CallOver::Removed,
        (CallState::Failed, _) => CallOver::NotConnected,
        _ => CallOver::HungUp,
    }
}

impl People {
    // ---- by the organization's word

    /// Something about a call changed. The rest is asked for, but nobody
    /// listens or rings any longer than until now.
    pub(in crate::people) fn call_told(&mut self, at: usize, news: &CallNews) {
        let over = news.state.is_none_or(CallState::is_over);
        let run = self.orgs[at].run;
        if let Some(live) = self.calls.live_as(&news.call) {
            if live.call.as_ref().is_some_and(|call| call.revision < news.revision) {
                if over && live.media.take().is_some() {
                    live.line = Line::Closed(Instant::now());
                }
                self.read_call(at, news.call.clone());
            }
        } else if let Some(place) = self.calls.rings.iter().position(|ring| ring.call.id == news.call) {
            if news.state != Some(CallState::Ringing) {
                self.stop_ringing(at, place, news.state);
            }
        } else if self.calls.rang_out.contains(&news.call) {
            if over {
                self.read_call(at, news.call.clone());
            }
        } else if self.calls.settled.contains(&news.call) {
            // The person knows all about it.
        } else if news.caller == self.orgs[at].me {
            // One whose answer never came, and that nobody here waits for.
            if !over && self.calls.given_up.iter().any(|one| one.is_in(run, &news.room)) {
                self.stop_given_up(at);
            }
        } else if news.state == Some(CallState::Ringing) {
            if self.carries_calls() {
                self.read_call(at, news.call.clone());
            }
        } else if matches!(news.state, Some(CallState::Missed | CallState::Cancelled)) {
            self.calls.settled.insert(news.call.clone());
            self.missed(at, &news.caller, news.video);
        }
    }

    /// The list says which calls go on. What was told while nobody listened
    /// is found out by it.
    pub(in crate::people) fn calls_listed(&mut self, at: usize) {
        let run = self.orgs[at].run;
        let going_on: Vec<CallNews> = self.orgs[at].chats.values().filter_map(|known| known.chat.active_call.clone()).collect();
        let rings = self.calls.rings.iter().filter(|ring| ring.run == run).map(|ring| ring.call.id.clone());
        let live = self.calls.live.iter().filter(|live| live.run == run && live.over.is_none()).filter_map(|live| Some(live.call.as_ref()?.id.clone()));
        let open = rings.chain(live).chain(self.calls.rang_out.iter().cloned()).collect::<Vec<_>>();
        for id in open.into_iter().filter(|id| !going_on.iter().any(|news| news.call == *id)) {
            self.read_call(at, id);
        }
        for news in &going_on {
            self.call_told(at, news);
        }
        // Only now it is known where to ask for the calls of these.
        for user in self.orgs[at].talks.iter().filter(|(_, open)| !open.calls.is_read()).map(|(user, _)| user.clone()).collect::<Vec<_>>() {
            self.read_calls(at, &user);
        }
        if let Some((id, muted)) = self.orgs[at].was_in.take() {
            match going_on.iter().find(|news| news.call == id && matches!(news.state, Some(CallState::Connecting | CallState::Active))) {
                Some(news) => self.resume_call(at, news, muted),
                None => self.forget_note(at),
            }
        }
    }

    pub(super) fn read_call(&mut self, at: usize, id: CallId) {
        if let Some(again) = self.calls.reads.get_mut(&id) {
            *again = true;
            return;
        }
        self.calls.reads.insert(id.clone(), false);
        let (asked, unsent) = (id.clone(), id.clone());
        let sent = self.ask(at, move |client| async move { client.call(&asked).await }, move |people, at, answer| {
            let again = people.calls.reads.remove(&id).unwrap_or_default();
            match answer {
                Ok(call) => people.take_call(at, call),
                // The list of the next connection says how the others are.
                Err(failure) if failure.passes() => {
                    if people.calls.live_as(&id).is_some() {
                        people.after(at, AGAIN, move |people, at| people.read_call(at, id));
                    }
                    return;
                }
                Err(_) => {
                    if let Some(number) = people.calls.live_as(&id).map(|live| live.number) {
                        people.end_call(number, CallOver::Lost);
                    }
                    people.calls.rings.retain(|ring| ring.call.id != id);
                    people.calls.rang_out.remove(&id);
                    people.tell(PeopleChange::Call);
                }
            }
            if again {
                people.read_call(at, id);
            }
        });
        if !sent {
            self.calls.reads.remove(&unsent);
        }
    }

    /// How a call is now. What is older than what is known changes nothing.
    pub(super) fn take_call(&mut self, at: usize, call: Call) {
        let (run, mine) = (self.orgs[at].run, call.callee == self.orgs[at].me);
        if let Some(live) = self.calls.live_as(&call.id) {
            if live.call.as_ref().is_some_and(|known| known.revision > call.revision) {
                return;
            }
            live.text.take(&call);
            let (number, over) = (live.number, call.state.is_over().then(|| ending(&call, live.outgoing)));
            live.call = Some(call);
            self.tell(PeopleChange::Call);
            if let Some(why) = over {
                self.end_call(number, why);
            }
        } else if let Some(place) = self.calls.rings.iter().position(|ring| ring.call.id == call.id) {
            if call.state != CallState::Ringing || !call.rings {
                self.stop_ringing(at, place, Some(call.state));
            }
        } else if self.calls.rang_out.contains(&call.id) {
            if call.state.is_over() {
                self.calls.rang_out.remove(&call.id);
                if matches!(call.state, CallState::Missed | CallState::Cancelled) {
                    self.missed(at, &call.caller, call.video);
                }
            }
        } else if call.state == CallState::Ringing && call.rings && mine && self.carries_calls() && !self.calls.settled.contains(&call.id) {
            let chat = self.orgs[at].chat_with(&call.caller);
            self.calls.rings.push(Ring { chat, video: call.video, run, since: Instant::now(), call });
            self.tell(PeopleChange::Call);
        }
    }

    /// It was answered or is over, here or anywhere.
    fn stop_ringing(&mut self, at: usize, place: usize, state: Option<CallState>) {
        let ring = self.calls.rings.remove(place);
        self.calls.settled.insert(ring.call.id.clone());
        self.tell(PeopleChange::Call);
        if matches!(state, Some(CallState::Missed | CallState::Cancelled)) {
            self.missed(at, &ring.call.caller, ring.video);
        }
    }

    /// Where nothing is to be told of a chat, that is not told either. The
    /// chat has it.
    fn missed(&mut self, at: usize, caller: &clarp_core::chat_key::UserId, video: bool) {
        let org = &self.orgs[at];
        let quiet = org.chats.get(caller).is_some_and(|known| {
            let settings = &known.chat.settings;
            !settings.notify || settings.muted_until.is_some_and(|until| until > now_ms())
        });
        if !quiet {
            self.tell(PeopleChange::Missed { chat: org.chat_with(caller), video });
        }
    }

    // ---- by what is heard of its sound

    pub(in crate::people) fn hear_calls(&mut self) {
        let Some(number) = self.calls.live.as_ref().filter(|live| live.media.is_some()).map(|live| live.number) else { return };
        while let Some(heard) = self.calls.live(number).and_then(|live| live.media.as_mut()?.next()) {
            self.call_heard(number, heard);
        }
        // There may be a new picture of somebody.
        self.tell(PeopleChange::CallSeen);
    }

    fn call_heard(&mut self, number: u64, heard: Heard) {
        let Some(at) = self.calls.live.as_ref().and_then(|live| self.place_of(live.run)) else { return };
        let Some(live) = self.calls.live(number) else { return };
        match heard {
            Heard::Levels { mine, theirs } => {
                live.levels = (mine, theirs);
                return;
            }
            Heard::In => {
                live.line = Line::In;
                live.failed = false;
                live.entered = Some(Instant::now());
            }
            Heard::Reconnecting if live.line == Line::In => live.line = Line::Away(Instant::now()),
            Heard::Reconnecting => {}
            Heard::Them(them) => {
                if them.is_none() && live.them.is_some() {
                    // However long nothing came of them: the organization waits for them from now on.
                    live.stood.1 = Instant::now();
                }
                live.them = them;
            }
            Heard::Camera(on) => live.camera = on,
            Heard::Trouble(trouble) => {
                live.trouble = Some(trouble);
                live.camera &= trouble != Trouble::NoCamera;
            }
            Heard::Microphone => live.trouble = live.trouble.filter(|trouble| *trouble != Trouble::NoMicrophone),
            Heard::Out(why) => {
                live.media = None;
                let id = live.call.as_ref().map(|call| call.id.clone());
                match (why, id) {
                    (Out::Left, _) | (_, None) => {}
                    // It may be told a moment before the organization says why.
                    (Out::Closed, Some(id)) => {
                        live.line = Line::Closed(Instant::now());
                        self.read_call(at, id);
                    }
                    (Out::Replaced, Some(id)) => {
                        live.line = Line::Closed(Instant::now());
                        self.say_goodbye(at, id, Goodbye::Replaced, 0);
                    }
                    // Whoever talks already has as long as anybody to come back.
                    (Out::Failed, Some(id)) if live.failed && live.since.is_none() => {
                        self.end_call(number, CallOver::NotConnected);
                        self.say_goodbye(at, id, Goodbye::End, 0);
                    }
                    (Out::Failed | Out::Lost, Some(_)) => {
                        let held = live.entered.take().is_some_and(|since| since.elapsed() >= STEADY);
                        let hurried = std::mem::replace(&mut live.hurried, true);
                        let at_once = !live.failed && (held || !hurried);
                        live.failed |= why == Out::Failed;
                        if !matches!(live.line, Line::Away(_)) {
                            live.line = Line::Away(Instant::now());
                        }
                        if at_once {
                            self.come_back(at, number);
                        } else {
                            self.after(at, AGAIN, move |people, at| people.come_back(at, number));
                        }
                    }
                }
            }
        }
        self.tell(PeopleChange::Call);
    }

    /// Asks for another way in, and goes in anew with it.
    fn come_back(&mut self, at: usize, number: u64) {
        let Some(id) = self.calls.live(number).and_then(|live| Some(live.call.as_ref()?.id.clone())) else { return };
        let asked = id.clone();
        self.ask_itself(at, move |client| async move { client.join_call(&asked).await }, move |people, at, answer| {
            if people.calls.live(number).is_none() {
                return;
            }
            match answer {
                Ok(again) => {
                    if people.take_engine(number) {
                        people.enter(at, number, again.call, again.way_in);
                    }
                }
                Err(failure) if failure.passes() => people.after(at, AGAIN, move |people, at| people.come_back(at, number)),
                // Why it is over is in the call.
                Err(failure) if failure.ends_call() => people.read_call(at, id),
                Err(failure) if failure.is("answered_elsewhere") => people.end_call(number, CallOver::Elsewhere),
                Err(_) => people.end_call(number, CallOver::Lost),
            }
        });
    }

    /// The app was gone for a moment, and was in this call before.
    fn resume_call(&mut self, at: usize, news: &CallNews, muted: bool) {
        let org = &self.orgs[at];
        let Some(user) = org.chats.values().find(|known| known.chat.room == news.room).map(|known| known.chat.peer.user.clone()) else { return };
        if self.is_in_call() || !self.carries_calls() {
            return;
        }
        let number = self.new_call(at, &user, news.caller == org.me, news.video, false);
        let (id, left) = (news.call.clone(), news.call.clone());
        self.ask_itself(at, move |client| async move { client.join_call(&id).await }, move |people, at, answer| {
            let Some(live) = people.calls.live(number) else {
                // The person hung up meanwhile. Which call that was is known only here.
                return people.say_goodbye(at, left, Goodbye::End, 0);
            };
            match answer {
                Ok(again) => {
                    live.muted = muted;
                    live.line = Line::Away(Instant::now());
                    if let Some(active) = again.call.active_ms {
                        let talked = Duration::from_millis((now_ms() - active).max(0).unsigned_abs());
                        live.since = Instant::now().checked_sub(talked);
                    }
                    if people.take_engine(number) {
                        people.enter(at, number, again.call, again.way_in);
                    }
                }
                // Nobody was waiting for it.
                Err(_) => {
                    people.calls.live = None;
                    people.forget_note(at);
                    people.tell(PeopleChange::Call);
                }
            }
        });
    }

    // ---- with the time

    /// Brings what hangs on a call in line with it. It runs after everything
    /// that can have changed something.
    pub(in crate::people) fn settle_calls(&mut self) {
        self.settle_text();
        if let Some(live) = self.calls.live.as_mut() {
            let stage = live.stage();
            if live.stood.0 != stage {
                if stage == CallStage::Talking && live.since.is_none() {
                    live.since = Some(Instant::now());
                }
                live.stood = (stage, Instant::now());
                self.tell(PeopleChange::Call);
            }
        }
        let run = self.calls.live.iter().filter(|live| live.over.is_none()).map(|live| live.run).chain(self.calls.rings.iter().map(|ring| ring.run)).next();
        if let Some(at) = run.and_then(|run| self.place_of(run))
            && let Some(number) = self.calls.ticks.begin()
        {
            self.after(at, TICK, move |people, _| {
                if people.calls.ticks.ends(number) {
                    people.look_at_the_time();
                }
            });
        }
    }

    /// What the organization would say by now, if it could.
    fn look_at_the_time(&mut self) {
        let now = Instant::now();
        while let Some(place) = self.calls.rings.iter().position(|ring| ring.until() <= now) {
            let ring = &self.calls.rings[place];
            let (run, id) = (ring.run, ring.call.id.clone());
            self.calls.rings.remove(place);
            self.calls.rang_out.insert(id.clone());
            self.tell(PeopleChange::Call);
            // Whether it was missed or taken somewhere else is its to say.
            if let Some(at) = self.place_of(run) {
                self.read_call(at, id);
            }
        }
        let back = self.calls.back();
        let Some(live) = self.calls.live.as_ref().filter(|live| live.over.is_none()) else { return };
        let stood = now.saturating_duration_since(live.stood.1);
        let why = match (&live.stood.0, live.line) {
            (_, Line::Away(since)) if now.saturating_duration_since(since) >= back => CallOver::Lost,
            (_, Line::Closed(since)) if now.saturating_duration_since(since) >= back => CallOver::Lost,
            // Of whom nothing comes may be back at once. Whether they are gone is the media server's to say.
            (CallStage::Reconnecting(_), _) if live.them.is_none() && stood >= back + LATE => CallOver::Lost,
            (CallStage::Ringing, _) if live.call.as_ref().is_some_and(|call| stood >= rings_for(call) + LATE) => CallOver::NotAnswered,
            (CallStage::Connecting, _) if stood >= CONNECT + LATE => CallOver::NotConnected,
            _ => return,
        };
        let (number, run, id) = (live.number, live.run, live.call.as_ref().map(|call| call.id.clone()));
        self.end_call(number, why);
        if let (Some(at), Some(id)) = (self.place_of(run), id) {
            self.say_goodbye(at, id, Goodbye::End, 0);
        }
    }

    // ---- with the organizations

    /// A call goes with the organization that it is in.
    pub(in crate::people) fn calls_follow(&mut self) {
        let runs: Vec<u64> = self.orgs.iter().map(|org| org.run).collect();
        let before = (self.calls.rings.len(), self.calls.live.is_some());
        self.calls.rings.retain(|ring| runs.contains(&ring.run));
        self.calls.live = self.calls.live.take().filter(|live| runs.contains(&live.run));
        if before != (self.calls.rings.len(), self.calls.live.is_some()) {
            self.tell(PeopleChange::Call);
        }
        // Nobody answers for one that is gone, so nobody waits for that.
        self.calls.leaving.retain(|(run, _)| runs.contains(run));
        self.calls.given_up.retain(|one| runs.contains(&one.run));
        // Whoever was to look at the time may be gone, and so may answers.
        self.calls.ticks.forget();
        self.calls.reads.clear();
        self.settle_calls();
    }

    /// An organization has another number from now on. Why its last call is
    /// over stays on the screen.
    pub(in crate::people) fn calls_renumber(&mut self, before: u64, now: u64) {
        if let Some(live) = self.calls.live.as_mut().filter(|live| live.run == before) {
            live.run = now;
        }
    }

    /// Nobody of this organization is talked with any more.
    pub(in crate::people) fn calls_end_in(&mut self, at: usize, why: CallOver) {
        let run = self.orgs[at].run;
        self.calls.rings.retain(|ring| ring.run != run);
        // That they were taken out is learnt after that the sign-in is gone.
        let signed_out = self.calls.live.as_mut().filter(|live| live.run == run && live.over == Some(CallOver::SignedOut));
        if let Some(live) = signed_out {
            live.over = Some(why.clone());
        }
        if let Some(number) = self.calls.live.as_ref().filter(|live| live.run == run).map(|live| live.number) {
            self.end_call(number, why);
        }
        self.tell(PeopleChange::Call);
    }
}
