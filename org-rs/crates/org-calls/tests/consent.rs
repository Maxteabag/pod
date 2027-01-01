//! No call is recorded without a yes of each of the two that holds at that moment. The first part
//! says what counts as one. The second lets chance decide what everybody does, keeps its own
//! account of who agreed to what, and compares.
use org_calls::consent::{rule, Answer, Consent, Locality, Rule, Said, Setting, Source, Terms};
use org_calls::rules::*;

const LOCAL: Terms = Terms {
    text_version: 1,
    locality: Locality::Local,
};
const HOSTED: Terms = Terms {
    text_version: 1,
    locality: Locality::Hosted,
};
const NEXT: Terms = Terms {
    text_version: 2,
    locality: Locality::Local,
};

fn said<T>(what: T, terms: Terms) -> Said<T> {
    Said {
        what,
        terms: Some(terms),
    }
}

#[test]
fn what_somebody_said_beforehand_counts_for_what_they_were_told() {
    use Answer::*;
    let default = said(Setting::Default, LOCAL);
    for (standing, chat, expected) in [
        (None, default, Rule::Unanswered),
        (Some(Always), default, Rule::Agreed(Source::Standing)),
        (Some(Ask), default, Rule::Ask),
        (Some(Off), default, Rule::Never),
        // The setting of the chat takes the place of the answer.
        (Some(Always), said(Setting::Ask, LOCAL), Rule::Ask),
        (Some(Always), said(Setting::Never, LOCAL), Rule::Never),
        (Some(Off), said(Setting::Ask, LOCAL), Rule::Ask),
        (
            Some(Ask),
            said(Setting::Always, LOCAL),
            Rule::Agreed(Source::ChatSetting),
        ),
        (
            Some(Off),
            said(Setting::Always, LOCAL),
            Rule::Agreed(Source::ChatSetting),
        ),
        // But only for somebody who was told what it is.
        (None, said(Setting::Always, LOCAL), Rule::Unanswered),
        (None, said(Setting::Never, LOCAL), Rule::Unanswered),
        // And a choice from before the present text is no yes to it.
        (Some(Ask), said(Setting::Always, NEXT), Rule::Ask),
        (
            Some(Ask),
            Said {
                what: Setting::Always,
                terms: None,
            },
            Rule::Ask,
        ),
    ] {
        let standing = standing.map(|answer| said(answer, LOCAL));
        assert_eq!(
            rule(standing, chat, LOCAL),
            expected,
            "{standing:?} {chat:?}"
        );
    }
}

#[test]
fn another_text_is_another_question_and_another_engine_is_not() {
    let always = |terms| Some(said(Answer::Always, terms));
    let default = said(Setting::Default, LOCAL);
    let agreed = Rule::Agreed(Source::Standing);
    for (given, current, expected) in [
        (LOCAL, LOCAL, agreed),
        (LOCAL, NEXT, Rule::Unanswered),
        (NEXT, LOCAL, Rule::Unanswered),
        // The text leaves it to the organization which engine it is.
        (LOCAL, HOSTED, agreed),
        (HOSTED, LOCAL, agreed),
    ] {
        assert_eq!(
            rule(always(given), default, current),
            expected,
            "{given:?} {current:?}"
        );
    }
    let told_nothing = Said {
        what: Answer::Always,
        terms: None,
    };
    assert_eq!(rule(Some(told_nothing), default, LOCAL), Rule::Unanswered);
}

#[test]
fn a_no_stays_one_whatever_the_text_says() {
    let off = Some(said(Answer::Off, LOCAL));
    for (chat, expected) in [
        (said(Setting::Default, LOCAL), Rule::Never),
        (said(Setting::Always, LOCAL), Rule::Ask),
        // This they chose with the present text before them.
        (
            said(Setting::Always, NEXT),
            Rule::Agreed(Source::ChatSetting),
        ),
    ] {
        assert_eq!(rule(off, chat, NEXT), expected, "{chat:?}");
    }
    let ask = Some(said(Answer::Ask, LOCAL));
    let default = said(Setting::Default, LOCAL);
    assert_eq!(rule(ask, default, NEXT), Rule::Unanswered);
}

#[test]
fn a_yes_in_the_call_is_one_to_what_was_shown_there() {
    let source = Source::Call;
    let yes = Consent::Yes {
        source,
        terms: LOCAL,
    };
    for rule in [Rule::Ask, Rule::Agreed(Source::Standing)] {
        assert_eq!(yes.under(rule, LOCAL), yes);
        assert_eq!(yes.under(rule, HOSTED), yes);
    }
    // There is another text now. They know that one, and have not agreed to it in this call.
    assert_eq!(yes.under(Rule::Ask, NEXT), Consent::Unasked);
    for no in [Consent::No, Consent::Withdrawn] {
        for rule in [Rule::Ask, Rule::Never, Rule::Agreed(Source::Standing)] {
            assert_eq!(no.under(rule, LOCAL), no);
        }
    }
}

/// Numbers that look like chance and are the same at each run.
struct Dice(u64);

impl Dice {
    fn throw(&mut self, sides: u64) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from((self.0 >> 11) % sides).unwrap()
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.throw(of.len() as u64)]
    }
}

const NAMES: [&str; 2] = ["alice", "bob"];
const DEVICES: [&str; 2] = ["dev_alice", "dev_bob"];

/// What one of the two has said, and what follows from it. This is worked out here from what they
/// said, and not taken from the call.
#[derive(Clone, Copy, Default)]
struct Account {
    standing: Option<(Answer, Terms)>,
    chat: Option<(Setting, Terms)>,
    /// What they said in the call, and to which terms.
    in_call: Option<(bool, Terms)>,
    agrees: bool,
    /// Whether their app says that it shows the sign.
    sign: bool,
}

/// Whether what was said to the one still answers the other.
fn answers(given: Terms, now: Terms) -> bool {
    given.text_version == now.text_version
}

impl Account {
    /// Takes in what they have said by now, for a call that is on.
    fn hear(&mut self, now: Terms) {
        let told = |(said, terms): &(Answer, Terms)| *said == Answer::Off || answers(*terms, now);
        let Some((standing, _)) = self.standing.filter(told) else {
            // They have not been told what this is, so a yes from before was to something else.
            self.in_call = self.in_call.filter(|(yes, _)| !yes);
            self.agrees = false;
            return;
        };
        // One that did not hold for a while does not come back by itself.
        self.in_call = self
            .in_call
            .filter(|(yes, terms)| !yes || answers(*terms, now));
        let setting = self.chat.map_or(Setting::Default, |(setting, _)| setting);
        let never = match setting {
            Setting::Never => true,
            Setting::Default => standing == Answer::Off,
            _ => false,
        };
        if never && self.agrees {
            // That takes it back for this call, for good.
            self.in_call = Some((false, now));
        }
        self.agrees = match self.in_call {
            Some((false, _)) => false,
            _ if never => false,
            Some((true, _)) => true,
            None => match (setting, self.chat) {
                (Setting::Always, Some((_, terms))) => answers(terms, now),
                (Setting::Default, _) => standing == Answer::Always,
                _ => false,
            },
        };
    }
}

struct World {
    call: Call,
    now: i64,
    terms: Option<Terms>,
    scribe: Scribe,
    said: [Account; 2],
    /// The moments at which nobody was to be recorded.
    silent: Vec<i64>,
}

impl World {
    fn new(dice: &mut Dice) -> Self {
        let caller = (NAMES[0], DEVICES[0]);
        let mut said = [Account::default(); 2];
        for account in &mut said {
            let answer = dice.pick(&[Answer::Always, Answer::Ask, Answer::Ask, Answer::Off]);
            account.standing = (dice.throw(5) > 0).then_some((answer, LOCAL));
        }
        Self {
            call: Call::new("call", "room", Media::Audio, caller, NAMES[1], 1_000_000),
            now: 1_000_000,
            terms: Some(LOCAL),
            scribe: Scribe::Away(None),
            said,
            silent: Vec::new(),
        }
    }

    fn around(&self) -> Around {
        let current = self.terms.unwrap_or(LOCAL);
        let rules = self.said.map(|Account { standing, chat, .. }| {
            let chat = chat.map_or(said(Setting::Default, current), |(what, t)| said(what, t));
            rule(standing.map(|(what, t)| said(what, t)), chat, current)
        });
        Around {
            rules,
            terms: self.terms,
            scribe: self.scribe,
        }
    }

    /// One of the things that can happen.
    fn happen(&mut self, dice: &mut Dice) {
        let around = self.around();
        let now = self.now;
        let n = dice.throw(2);
        let (who, device) = (NAMES[n], DEVICES[n]);
        let (call, account) = (&mut self.call, &mut self.said[n]);
        match dice.throw(16) {
            0 => {
                let answers = [Answer::Always, Answer::Always, Answer::Ask, Answer::Off];
                let answer = dice.pick(&answers);
                account.standing = self.terms.map(|terms| (answer, terms)).or(account.standing);
            }
            1 => {
                let setting = dice.pick(&[
                    Setting::Default,
                    Setting::Default,
                    Setting::Ask,
                    Setting::Always,
                    Setting::Never,
                ]);
                account.chat = self.terms.map(|terms| (setting, terms)).or(account.chat);
            }
            2..=4 => {
                if call.agree(who, device, &around, now).is_ok() {
                    account.in_call = self.terms.map(|terms| (true, terms));
                }
            }
            5 if dice.throw(2) == 0 => {
                let consent = dice.pick(&[Consent::No, Consent::Withdrawn]);
                if call.object(who, consent, now).is_ok() {
                    account.in_call = Some((false, LOCAL));
                    account.agrees = false;
                }
            }
            6..=9 => {
                let shown = dice.throw(8) > 0;
                if call.sign(who, device, shown, now).is_ok() {
                    account.sign = shown;
                }
            }
            10 | 11 => {
                self.scribe = if dice.throw(4) > 0 {
                    Scribe::Ready
                } else {
                    Scribe::Away(Some(now - 500))
                };
            }
            12 => {
                let present = [&NAMES[..], &NAMES[..], &NAMES[..], &NAMES[..1]];
                call.seen(dice.pick(&present), now);
            }
            13 if dice.throw(3) == 0 => {
                if call.rejoin(who, device).is_ok() {
                    account.sign = false;
                }
            }
            14 if dice.throw(3) == 0 => {
                self.terms = dice.pick(&[Some(LOCAL), Some(LOCAL), Some(HOSTED), Some(NEXT), None]);
            }
            15 if dice.throw(12) == 0 => {
                let _ = call.leave(who, device, now);
            }
            _ => {}
        }
    }

    /// Time goes on, and the server looks at the call again.
    fn go_on(&mut self, dice: &mut Dice) {
        self.now += i64::try_from(dice.throw(4_000)).unwrap() + 1;
        self.call.tick(self.now);
        let around = self.around();
        self.call.settle(&around, self.now);
        if let Some(terms) = self.terms.filter(|_| self.call.state.is_on()) {
            self.said.iter_mut().for_each(|account| account.hear(terms));
        }
        let allowed = self.call.state.is_on()
            && self.terms.is_some()
            && self.said.iter().all(|account| account.agrees);
        if !allowed {
            self.said
                .iter_mut()
                .for_each(|account| account.sign = false);
        }
        if !allowed || !self.said.iter().all(|account| account.sign) {
            self.silent.push(self.now);
        }
    }

    fn check(&self) {
        let call = &self.call;
        let state = call.transcript.state;
        let agreed = self.said.iter().all(|account| account.agrees);
        if call.state.is_on() {
            for (person, account) in call.people.iter().zip(&self.said) {
                assert_eq!(person.consent.is_yes(), account.agrees, "{call:#?}");
            }
        }
        if call.admits_scribe() {
            assert!(
                agreed && self.terms.is_some() && call.state.is_on(),
                "{call:#?}"
            );
        }
        let open = call.windows.iter().filter(|window| window.end.is_none());
        assert_eq!(
            open.count(),
            usize::from(state == TranscriptState::Recording)
        );
        if state == TranscriptState::Recording {
            assert!(
                agreed && self.said.iter().all(|account| account.sign),
                "{call:#?}"
            );
        }
        for window in &call.windows {
            let end = window.end.map_or(self.now, |(end, _)| end);
            let inside = |at: &i64| window.start_ms <= *at && *at < end;
            assert!(
                !self.silent.iter().any(inside),
                "{:?} {call:#?}",
                self.silent
            );
        }
        for pair in call.windows.windows(2) {
            let end = pair[0].end.expect("an earlier one is over").0;
            assert!(end <= pair[1].start_ms && pair[0].start_ms < pair[1].start_ms);
        }
    }
}

#[test]
fn whatever_everybody_does_nothing_is_recorded_without_both() {
    let (mut recorded, mut stopped) = (0, 0);
    for seed in 1..=4_000_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut world = World::new(&mut dice);
        world.call.answer(NAMES[1], DEVICES[1], world.now).unwrap();
        world.call.seen(&NAMES, world.now);
        for _ in 0..60 {
            world.happen(&mut dice);
            world.go_on(&mut dice);
            world.check();
        }
        recorded += usize::from(!world.call.windows.is_empty());
        stopped += usize::from(world.call.windows.iter().any(|w| w.end.is_some()));
    }
    // Chance has to get there often enough for this to say anything.
    assert!(
        recorded > 800 && stopped > 500,
        "{recorded} recorded, {stopped} stopped"
    );
}
