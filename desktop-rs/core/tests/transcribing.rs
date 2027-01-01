//! Whether a call may be written down. The organization here is a small model
//! of its rules: a yes of both, and the sign of both, or nothing is recorded.

use std::time::{Duration, Instant};

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{Call, CallConsent, InCall, Standing, StandingAnswer, Transcribe, TranscriptState, parse_call, parse_standing};
use clarp_core::people::{Asked, Note, Telling, ToSend, Transcribing};
use serde_json::json;

/// The number of the text that this app shows.
const TEXT: i64 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Consent {
    Unasked,
    /// True: it follows from what they said beforehand.
    Yes(bool),
    No,
    Withdrawn,
}

/// One of the two, as the organization knows them.
#[derive(Clone, Copy)]
struct Person {
    standing: Option<Standing>,
    chat: Transcribe,
    consent: Consent,
    sign: bool,
}

const SOMEBODY: Person = Person { standing: None, chat: Transcribe::Default, consent: Consent::Unasked, sign: false };

struct Server {
    state: &'static str,
    /// The person at this computer, and the one they talk with.
    people: [Person; 2],
    available: bool,
    text: i64,
    transcript: (&'static str, Option<&'static str>),
    revision: i64,
}

impl Server {
    fn new() -> Self {
        Self { state: "connecting", people: [SOMEBODY; 2], available: true, text: TEXT, transcript: ("off", None), revision: 1 }
    }

    fn on(&self) -> bool {
        matches!(self.state, "connecting" | "active")
    }

    fn settle(&mut self) {
        self.revision += 1;
        if self.on() && self.available {
            for person in &mut self.people {
                let beforehand = match (person.standing, person.chat) {
                    (None, _) => None,
                    (_, Transcribe::Never) | (Some(Standing::Off), Transcribe::Default) => Some(false),
                    (_, Transcribe::Always) | (Some(Standing::Always), Transcribe::Default) => Some(true),
                    _ => None,
                };
                person.consent = match (beforehand, person.consent) {
                    (Some(false), Consent::Yes(_)) => Consent::Withdrawn,
                    (Some(true), Consent::Unasked) => Consent::Yes(true),
                    (None, Consent::Yes(true)) => Consent::Unasked,
                    (None, Consent::Yes(_)) if person.standing.is_none() => Consent::Unasked,
                    (_, said) => said,
                };
            }
        }
        let said = |consent| self.people.iter().any(|person| person.consent == consent);
        let agreed = self.people.iter().all(|person| matches!(person.consent, Consent::Yes(_)));
        self.transcript = if !self.on() {
            ("off", self.transcript.1)
        } else if !self.available {
            ("off", agreed.then_some("unavailable"))
        } else if said(Consent::Withdrawn) {
            ("off", Some("withdrawn"))
        } else if said(Consent::No) {
            ("off", Some("declined"))
        } else if !agreed {
            ("off", None)
        } else if !self.people.iter().all(|person| person.sign) {
            if self.transcript.1 == Some("sign_not_shown") { self.transcript } else { ("waiting", Some("waiting_for_sign")) }
        } else if self.state == "active" {
            ("recording", None)
        } else {
            ("waiting", Some("waiting_for_scribe"))
        };
        if self.transcript.0 == "off" && self.transcript.1 != Some("sign_not_shown") {
            self.people.iter_mut().for_each(|person| person.sign = false);
        }
    }

    fn agreed(&self) -> bool {
        self.people.iter().all(|person| matches!(person.consent, Consent::Yes(_)))
    }

    /// What one of the two sends. False when it is refused.
    fn hears(&mut self, who: usize, telling: Telling) -> bool {
        let fits = match telling {
            _ if !self.on() => false,
            Telling::ThisCall(InCall::Yes) => {
                let person = &mut self.people[who];
                let may = self.available && person.standing.is_some() && person.chat != Transcribe::Never
                    && (person.standing != Some(Standing::Off) || person.chat != Transcribe::Default);
                if may {
                    person.consent = Consent::Yes(false);
                }
                may
            }
            Telling::ThisCall(_) => {
                let person = &mut self.people[who];
                person.consent = if matches!(person.consent, Consent::Yes(_) | Consent::Withdrawn) { Consent::Withdrawn } else { Consent::No };
                true
            }
            Telling::Sign(shown) => {
                self.people[who].sign = shown;
                if !shown && self.agreed() {
                    self.transcript = ("off", Some("sign_not_shown"));
                }
                true
            }
        };
        self.settle();
        fits
    }

    fn call(&self) -> Call {
        let people = self.people.iter().zip(["alice", "bob"]).map(|(person, name)| json!({
            "user_id": format!("usr_{name}"), "display_name": name, "connected": true, "joined_at": 1, "sign_shown": person.sign,
            "consent": match person.consent {
                Consent::Unasked => "unasked", Consent::Yes(_) => "yes", Consent::No => "no", Consent::Withdrawn => "withdrawn",
            },
        }));
        let call = json!({"call": {
            "call_id": "call_first", "room_id": "room_alice_bob", "media": "audio", "state": self.state,
            "caller_user_id": "usr_alice", "callee_user_id": "usr_bob", "people": people.collect::<Vec<_>>(),
            "transcription": {"available": self.available}, "transcript_state": self.transcript.0, "transcript_detail": self.transcript.1,
            "revision": self.revision,
        }});
        parse_call(call.as_object().unwrap()).unwrap()
    }

    fn standing(&self) -> StandingAnswer {
        let word = self.people[0].standing.map(|answer| match answer {
            Standing::Always => "always",
            Standing::Ask => "ask",
            Standing::Off => "off",
        });
        let said = json!({"answer": word, "text_version": self.text, "current_text_version": self.text, "available": self.available});
        parse_standing(said.as_object().unwrap()).unwrap()
    }
}

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

/// This app, with the organization beside it. What is sent arrives at once.
struct Desk {
    app: Transcribing,
    server: Server,
    now: Instant,
    sent: Vec<Telling>,
}

impl Desk {
    fn new(server: Server) -> Self {
        let mut desk = Self { app: Transcribing::new(user("alice")), server, now: Instant::now(), sent: Vec::new() };
        desk.server.settle();
        desk.hear();
        desk
    }

    fn hear(&mut self) {
        self.app.know(self.server.standing());
        self.app.chat(self.server.people[0].chat);
        self.app.take(&self.server.call());
    }

    /// Sends what there is to send, until nothing is left.
    fn run(&mut self) -> &mut Self {
        for _ in 0..20 {
            let ToSend::Now(telling) = self.app.next(self.now) else { return self };
            self.sent.push(telling);
            let fits = self.server.hears(0, telling);
            self.hear();
            self.app.done(telling, if fits { Ok(()) } else { Err(Asked::Refused) }, self.now);
        }
        panic!("it never comes to rest: {:?}", self.sent);
    }

    fn bob(&mut self, telling: Telling) -> &mut Self {
        assert!(self.server.hears(1, telling));
        self.hear();
        self.run()
    }

    fn sent(&mut self) -> Vec<Telling> {
        std::mem::take(&mut self.sent)
    }

    fn state(&self) -> (TranscriptState, CallConsent) {
        let call = self.server.call();
        (call.transcript.state, call.people[0].consent)
    }
}

/// bob has said yes to all calls already.
fn with_bob() -> Server {
    let mut server = Server::new();
    server.people[1].standing = Some(Standing::Always);
    server
}

/// Whoever joins has read what becomes of calls. Somebody from before reads it
/// where their organization is, and a call does not ask for it.
#[test]
fn who_has_not_decided_is_not_asked_in_a_call_and_that_counts_as_no() {
    let mut desk = Desk::new(with_bob());
    assert!(!desk.app.asks());
    desk.app.answer(true);
    assert!(desk.run().sent().is_empty(), "nobody answers for them");
    assert_eq!((desk.app.sign(), desk.app.note()), (false, Some(Note::Undecided)));

    // They read it while they talk, and the organization takes that for this call too.
    desk.server.people[0].standing = Some(Standing::Always);
    desk.server.settle();
    desk.hear();
    assert!(desk.run().sent().is_empty(), "nobody has heard yet that it is written down");
    desk.app.see(true);
    assert_eq!(desk.run().sent(), [Telling::Sign(true)]);
    assert!(desk.app.sign());
    desk.bob(Telling::Sign(true));
    desk.server.state = "active";
    desk.server.settle();
    desk.hear();
    assert_eq!(desk.state(), (TranscriptState::Recording, CallConsent::Yes));
}

#[test]
fn a_standing_yes_is_not_asked_about_again() {
    let mut server = with_bob();
    server.people[0].standing = Some(Standing::Always);
    let mut desk = Desk::new(server);
    assert!(!desk.app.asks());
    assert!(desk.app.sign(), "the sign comes up with the call");
    assert!(desk.run().sent().is_empty(), "and nobody is told of it before it can be seen");
    desk.app.see(true);
    assert_eq!(desk.run().sent(), [Telling::Sign(true)]);
}

#[test]
fn somebody_who_wants_to_be_asked_is_asked_in_each_call() {
    let mut server = with_bob();
    server.people[0].standing = Some(Standing::Ask);
    server.state = "ringing";
    let mut desk = Desk::new(server);
    assert!(!desk.app.asks(), "a call that rings is answered first");
    desk.server.state = "active";
    desk.server.settle();
    desk.hear();
    assert!(desk.app.asks());
    desk.app.see(true);
    desk.app.answer(true);
    assert_eq!(desk.run().sent(), [Telling::ThisCall(InCall::Yes), Telling::Sign(true)]);
    assert!(!desk.app.asks());
}

#[test]
fn a_no_leaves_the_call_running_and_says_what_that_means() {
    let mut server = with_bob();
    server.people[0].standing = Some(Standing::Ask);
    let mut desk = Desk::new(server);
    desk.app.see(true);
    desk.app.answer(false);
    assert!(!desk.app.asks());
    assert_eq!(desk.app.note(), Some(Note::NotTranscribed));
    assert_eq!(desk.run().sent(), [Telling::ThisCall(InCall::No)]);
    assert_eq!((desk.state(), desk.app.sign(), desk.app.note()), ((TranscriptState::Off, CallConsent::No), false, Some(Note::NotTranscribed)));
}

/// A chat with a setting of its own.
#[test]
fn what_is_chosen_for_the_chat_goes_before_what_holds_for_all() {
    for (chat, standing, asks, note) in [
        (Transcribe::Never, None, false, Some(Note::NotTranscribed)),
        (Transcribe::Never, Some(Standing::Always), false, Some(Note::NotTranscribed)),
        (Transcribe::Ask, Some(Standing::Always), true, None),
        // It means nothing before they have read what it means.
        (Transcribe::Ask, None, false, Some(Note::Undecided)),
        (Transcribe::Always, None, false, Some(Note::Undecided)),
        (Transcribe::Default, Some(Standing::Off), false, Some(Note::NotTranscribed)),
    ] {
        let mut server = with_bob();
        (server.people[0].chat, server.people[0].standing) = (chat, standing);
        let desk = Desk::new(server);
        assert_eq!((desk.app.asks(), desk.app.note()), (asks, note), "{chat:?} {standing:?}");
    }
}

/// They change it while they talk, and the call is not known anew yet.
#[test]
fn what_was_just_decided_is_not_asked_about() {
    let mut server = with_bob();
    (server.people[0].chat, server.people[0].standing) = (Transcribe::Always, Some(Standing::Off));
    server.available = false;
    let mut desk = Desk::new(server);
    desk.server.people[0].standing = Some(Standing::Always);
    desk.server.available = true;
    // Here the call says that it can be written down, and not yet who agreed.
    let mut call = desk.server.call();
    desk.app.take(&call);
    desk.app.know(desk.server.standing());
    assert!(!desk.app.asks(), "the organization takes it for a yes");
    call.revision += 1;
    desk.app.take(&call);
    assert!(desk.app.asks(), "but it was for another text");
}

#[test]
fn the_others_no_says_no_more_than_that() {
    let mut server = Server::new();
    server.people[0].standing = Some(Standing::Always);
    server.people[1].standing = Some(Standing::Ask);
    let mut desk = Desk::new(server);
    assert_eq!(desk.app.note(), Some(Note::NotTranscribed), "bob has not answered");
    desk.bob(Telling::ThisCall(InCall::No));
    assert_eq!((desk.app.note(), desk.app.asks()), (Some(Note::NotTranscribed), false));
}

#[test]
fn turning_it_off_works_at_once_and_the_sign_stands_until_it_has() {
    let mut server = with_bob();
    server.people[0].standing = Some(Standing::Always);
    let mut desk = Desk::new(server);
    desk.server.state = "active";
    desk.app.see(true);
    desk.run();
    desk.bob(Telling::Sign(true));
    assert_eq!(desk.state().0, TranscriptState::Recording);
    desk.sent();

    desk.app.object();
    assert!(desk.app.sign(), "what the organization still records is still shown");
    desk.run();
    assert_eq!(desk.sent(), [Telling::ThisCall(InCall::Withdrawn)]);
    assert_eq!(desk.state(), (TranscriptState::Off, CallConsent::Withdrawn));
    assert!(!desk.app.sign());
    assert_eq!(desk.server.people[0].standing, Some(Standing::Always), "the next call is another one");
}

#[test]
fn the_organization_hears_at_once_that_the_sign_cannot_be_seen() {
    let mut server = with_bob();
    server.people[0].standing = Some(Standing::Always);
    let mut desk = Desk::new(server);
    desk.server.state = "active";
    desk.app.see(true);
    desk.run();
    desk.bob(Telling::Sign(true));
    desk.sent();
    desk.app.see(false);
    assert_eq!(desk.run().sent(), [Telling::Sign(false)]);
    assert_eq!(desk.state().0, TranscriptState::Off);
    assert!(desk.app.sign(), "it is there to be seen again");
    desk.app.see(true);
    assert_eq!(desk.run().sent(), [Telling::Sign(true)]);
    assert_eq!(desk.state().0, TranscriptState::Recording);
}

#[test]
fn a_sign_that_the_other_app_does_not_show_is_said() {
    let mut server = with_bob();
    server.people[0].standing = Some(Standing::Always);
    let mut desk = Desk::new(server);
    desk.app.see(true);
    desk.run();
    assert_eq!(desk.app.note(), None, "it may still come");
    desk.server.transcript = ("off", Some("sign_not_shown"));
    desk.server.settle();
    desk.hear();
    assert_eq!((desk.app.sign(), desk.app.note()), (true, Some(Note::UntilTheirSign)));
}

#[test]
fn a_text_that_this_app_does_not_have_is_asked_about_by_nobody() {
    let mut server = with_bob();
    server.text = TEXT + 1;
    let mut desk = Desk::new(server);
    desk.app.see(true);
    assert_eq!((desk.app.asks(), desk.app.sign()), (false, false));
    assert_eq!(desk.app.note(), Some(Note::NotTranscribed), "nobody is sent to read what this app cannot show");
    desk.app.answer(true);
    assert!(desk.run().sent().is_empty(), "there was nothing to answer");
}

#[test]
fn where_calls_are_not_written_down_nobody_is_asked() {
    let mut server = with_bob();
    server.available = false;
    let mut desk = Desk::new(server);
    desk.app.see(true);
    assert_eq!((desk.app.asks(), desk.app.note(), desk.app.sign()), (false, None, false));
    assert!(desk.run().sent().is_empty());
}

#[test]
fn a_yes_that_got_lost_is_asked_for_again_and_a_no_is_repeated() {
    let mut server = with_bob();
    server.people[0].standing = Some(Standing::Ask);
    let mut desk = Desk::new(server);
    desk.app.answer(true);
    let ToSend::Now(yes) = desk.app.next(desk.now) else { panic!("it is sent") };
    desk.app.done(yes, Err(Asked::Lost), desk.now);
    assert_eq!(desk.app.next(desk.now), ToSend::Nothing, "nobody says yes again in their place");
    assert_eq!((desk.app.asks(), desk.app.is_lost()), (true, true), "they are asked again, and told why");

    desk.app.answer(false);
    assert!(!desk.app.is_lost());
    let ToSend::Now(no) = desk.app.next(desk.now) else { panic!("it is sent") };
    desk.app.done(no, Err(Asked::Lost), desk.now);
    let ToSend::Later(wait) = desk.app.next(desk.now) else { panic!("it is said again") };
    assert!(wait <= Duration::from_secs(1), "{wait:?}");
    desk.now += wait;
    assert_eq!(desk.app.next(desk.now), ToSend::Now(Telling::ThisCall(InCall::No)));
}

#[test]
fn what_is_older_than_what_was_seen_changes_nothing() {
    let mut server = with_bob();
    server.people[0].standing = Some(Standing::Always);
    let mut desk = Desk::new(server);
    let before = desk.server.call();
    desk.app.see(true);
    desk.run();
    desk.app.take(&before);
    assert!(desk.run().sent().len() == 1, "the sign was told of once");
}

// ---- whatever comes in between

/// Small, and the same numbers on every computer.
struct Chance(u64);

impl Chance {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % most as u64) as usize
    }
}

/// On its way to the organization, or back from it.
enum Under {
    Way(Telling),
    /// With how the call was when it was answered, if that arrives.
    Back(Telling, bool, Box<Call>),
    /// What they decided for all calls, as they did it elsewhere.
    Decided(StandingAnswer),
    Lost(Telling),
}

#[derive(Default)]
struct Person1 {
    /// Times that they said yes to this call.
    yes: usize,
    sent: usize,
    objects: bool,
    sees: bool,
}

fn anything_may_happen(seed: u64) {
    let mut chance = Chance(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut server = with_bob();
    // Mostly people who agree, for otherwise little happens.
    let answers = [None, None, Some(Standing::Always), Some(Standing::Always), Some(Standing::Ask), Some(Standing::Ask), Some(Standing::Off)];
    let settings = [Transcribe::Default, Transcribe::Ask, Transcribe::Always, Transcribe::Never];
    server.people = [0, 1].map(|_| Person { standing: answers[chance.below(7)], chat: if chance.below(4) == 0 { settings[chance.below(4)] } else { Transcribe::Default }, ..SOMEBODY });
    server.settle();
    let (mut app, mut now) = (Transcribing::new(user("alice")), Instant::now());
    let (mut under, mut person) = (Vec::<Under>::new(), Person1::default());
    app.know(server.standing());
    app.chat(server.people[0].chat);
    app.take(&server.call());
    let (mut story, mut regrets, mut claimed) = (Vec::new(), false, false);
    for step in 0..80 {
        let quiet = step >= 60;
        if std::mem::take(&mut regrets) {
            // While the yes is still on its way.
            story.push("regrets it".into());
            app.object();
            person.objects = true;
        }
        match if quiet { 9 + chance.below(3) } else { chance.below(13) } {
            0 if app.asks() => {
                let yes = chance.below(3) > 0;
                story.push(format!("says {yes}"));
                person.yes += usize::from(yes);
                app.answer(yes);
                person.objects |= !yes;
                regrets = yes && chance.below(3) == 0;
            }
            1 => {
                // Pressed when there was nothing to answer.
                if !app.asks() {
                    app.answer(true);
                }
            }
            12 if chance.below(3) == 0 => {
                // On the page of the organization, or on their phone.
                let answer = [Standing::Always, Standing::Always, Standing::Off][chance.below(3)];
                story.push(format!("decides for all calls: {answer:?}"));
                server.people[0].standing = Some(answer);
                server.settle();
                under.push(Under::Decided(server.standing()));
            }
            2 if chance.below(6) == 0 => {
                // The button can be pressed in the moment in which it goes.
                story.push(format!("turns it off, with the sign: {}", app.sign()));
                app.object();
                person.objects = true;
            }
            3 | 4 => {
                person.sees = chance.below(3) > 0 && app.sign();
                story.push(format!("sees the sign: {}", person.sees));
                app.see(person.sees);
            }
            5 => {
                let most = [Telling::Sign(true), Telling::Sign(true), Telling::ThisCall(InCall::Yes), Telling::ThisCall(InCall::Yes)];
                let telling = if chance.below(8) == 0 { [Telling::Sign(false), Telling::ThisCall(InCall::No)][chance.below(2)] } else { most[chance.below(4)] };
                story.push(format!("bob: {telling:?}"));
                server.hears(1, telling);
            }
            6 if server.on() => {
                server.state = "active";
                server.settle();
            }
            7 => now += Duration::from_millis(chance.below(3000) as u64),
            8 if chance.below(6) == 0 => {
                // The app came back with another way in.
                server.people[0].sign = false;
                server.settle();
                story.push("joins again".into());
            }
            9 => app.take(&server.call()),
            _ if !under.is_empty() => {
                let at = chance.below(under.len());
                match under.swap_remove(at) {
                    Under::Way(telling) if !quiet && chance.below(6) == 0 => under.push(Under::Lost(telling)),
                    Under::Way(telling) => {
                        let fits = server.hears(0, telling);
                        story.push(format!("arrives: {telling:?} {fits} -> {:?}", server.transcript));
                        // It may have worked, and nobody here hears so.
                        under.push(if !quiet && chance.below(6) == 0 { Under::Lost(telling) } else { Under::Back(telling, fits, Box::new(server.call())) });
                    }
                    Under::Back(telling, fits, call) => {
                        app.take(&call);
                        app.done(telling, if fits { Ok(()) } else { Err(Asked::Refused) }, now);
                    }
                    Under::Decided(standing) => app.know(standing),
                    Under::Lost(telling) => app.done(telling, Err(Asked::Lost), now),
                }
            }
            _ => {}
        }
        if !app.sign() && person.sees {
            // What is not shown cannot be seen.
            person.sees = false;
            app.see(false);
        }
        if quiet {
            now += Duration::from_secs(11);
        }
        let rest = loop {
            let telling = match app.next(now) {
                ToSend::Now(telling) => telling,
                rest => break rest,
            };
            story.push(format!("sends {telling:?}"));
            if let Telling::Sign(shown) = telling {
                claimed = shown;
            }
            match telling {
                Telling::ThisCall(InCall::Yes) => person.sent += 1,
                Telling::Sign(true) => assert!(person.sees && app.sign(), "seed {seed}: the sign cannot be seen\n{}", story.join("\n")),
                _ => {}
            }
            assert!(person.sent <= person.yes, "seed {seed}: nobody said yes\n{}", story.join("\n"));
            under.push(Under::Way(telling));
            assert!(under.len() < 12, "seed {seed}: it sends without end\n{}", story.join("\n"));
        };
        let on_its_way = claimed && under.iter().any(|one| matches!(one, Under::Way(Telling::Sign(true))));
        assert!(!on_its_way || person.sees && app.sign() || rest != ToSend::Nothing, "seed {seed}: the sign went, and that waits for something\n{}", story.join("\n"));
        let call = server.call();
        if call.transcript.state == TranscriptState::Recording {
            app.take(&call);
            assert!(app.sign(), "seed {seed}: it is recorded, and the sign is not there\n{}", story.join("\n"));
        }
    }
    // Everything arrived by now.
    for _ in 0..200 {
        now += Duration::from_secs(11);
        app.take(&server.call());
        if !app.sign() && person.sees {
            person.sees = false;
            app.see(false);
        }
        while let ToSend::Now(telling) = app.next(now) {
            under.push(Under::Way(telling));
        }
        let Some(next) = under.pop() else { break };
        match next {
            Under::Way(telling) => {
                let fits = server.hears(0, telling);
                app.take(&server.call());
                app.know(server.standing());
                app.done(telling, if fits { Ok(()) } else { Err(Asked::Refused) }, now);
            }
            Under::Back(telling, fits, call) => {
                app.take(&call);
                app.done(telling, if fits { Ok(()) } else { Err(Asked::Refused) }, now);
            }
            Under::Decided(_) => app.know(server.standing()),
            Under::Lost(telling) => app.done(telling, Err(Asked::Lost), now),
        }
    }
    let told = story.join("\n");
    assert!(person.sees || !server.people[0].sign, "seed {seed}: the organization still counts on a sign that nobody sees\n{told}");
    assert!(!person.objects || !matches!(server.people[0].consent, Consent::Yes(_)), "seed {seed}: a no has to hold\n{told}");
    assert!(!person.objects || server.transcript.0 == "off", "seed {seed}: it is recorded after a no\n{told}");
    if person.sees && app.sign() {
        assert!(server.people[0].sign, "seed {seed}: the sign is there, and the organization does not know\n{told}");
    }
}

#[test]
fn nobody_agrees_for_the_person_and_nobody_says_that_they_see_what_they_do_not() {
    for seed in 1..1_000 {
        anything_may_happen(seed);
    }
}
