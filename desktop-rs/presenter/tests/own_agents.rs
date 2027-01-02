//! What is offered of a member's own settings, and what a choice asks for.

use clarp_core::org_client::{Act, May, ActingHost, OwnSetting, OwnSettings};
use clarp_engine::people::OwnWish;
use clarp_presenter::own_agents::{About, Value, agents, agents_footer, answers, host, sharing};

fn settings() -> OwnSettings {
    Act::ALL.into_iter().fold(OwnSettings::default().with(OwnSetting::AgentsRead(false)), |own, act| own.with(OwnSetting::AgentsMay(act, May::Asked)))
}

#[test]
fn what_an_organization_does_not_keep_is_not_offered() {
    assert!(agents(&OwnSettings::default(), true).is_empty());
    assert_eq!(agents_footer(&[]), "");
    let some = OwnSettings::default().with(OwnSetting::AgentsMay(Act::Write, May::Never));
    let about: Vec<_> = agents(&some, true).into_iter().map(|row| row.about).collect();
    assert_eq!(about, [About::Act(Act::Write)]);
}

#[test]
fn all_of_it_stands_in_one_order_and_calls_only_where_there_are_some() {
    let labels = |calls| agents(&settings(), calls).into_iter().map(|row| row.label).collect::<Vec<_>>();
    assert_eq!(labels(true), ["Read all your chats", "Send messages for you", "Let agents into your chats", "Share things for you", "Make and take calls for you", "Use this app for you"]);
    assert!(!labels(false).contains(&"Make and take calls for you".to_owned()));
    let footer = agents_footer(&agents(&settings(), true));
    assert!(footer.starts_with("“When you ask” means") && footer.ends_with("asks you first, also with “Always”."), "both answers are explained: {footer}");
}

/// Whatever they answer, some of it is never for an agent to do by itself:
/// what agents may do, who else signs in, and a yes to another agent.
#[test]
fn whatever_waits_for_the_persons_own_word_is_said_beside_it() {
    let rows = agents(&settings(), true);
    let note = |act| rows.iter().find(|row| row.about == About::Act(act)).unwrap().note.clone();
    assert!(note(Act::Decide).ends_with("such as these settings and new devices, they always ask you first."), "{:?}", note(Act::Decide));
    assert!(note(Act::Seat).ends_with("Before they say yes to one that asks, they ask you."), "{:?}", note(Act::Seat));
}

#[test]
fn each_choice_asks_for_what_it_says() {
    let rows = agents(&settings(), true);
    assert_eq!(rows[0].value, Value::On(false));
    assert_eq!(rows[0].about.wish(Value::On(true)), Some(OwnWish::Setting(OwnSetting::AgentsRead(true))));
    assert_eq!(answers(), ["Never", "When you ask", "Always"]);
    assert_eq!(rows[1].about.wish(Value::OneOf(May::ALL[2])), Some(OwnWish::Setting(OwnSetting::AgentsMay(Act::Write, May::Always))));
    assert_eq!(rows[1].about.wish(Value::On(true)), None, "a switch answers no such question");
}

#[test]
fn what_is_shared_stays_as_it_is_only_where_they_say_so() {
    assert_eq!(sharing(&OwnSettings::default()), None, "an older organization knows no such choice");
    let of = |all| sharing(&settings().with(OwnSetting::SharesAsItIs(all))).unwrap();
    assert_eq!((of(false).value, of(true).value), (Value::On(false), Value::On(true)));
    assert_eq!(of(false).about.wish(Value::On(true)), Some(OwnWish::Setting(OwnSetting::SharesAsItIs(true))));
    assert!(of(false).note.starts_with("Keys, passwords and paths on your computer then stay in it."), "what it means stands beside it: {:?}", of(false).note);
    assert!(agents(&settings().with(OwnSetting::SharesAsItIs(true)), true).iter().all(|row| row.about != About::Sharing), "that is nothing that agents may do");
}

#[test]
fn a_refusal_stands_beside_the_choice_it_is_about() {
    let rows = agents(&settings(), true);
    let concerned = |wish: OwnWish| rows.iter().filter(|row| row.is_of(&wish)).map(|row| row.label.clone()).collect::<Vec<_>>();
    assert_eq!(concerned(OwnWish::Setting(OwnSetting::AgentsMay(Act::Write, May::Never))), ["Send messages for you"]);
    assert_eq!(concerned(OwnWish::Setting(OwnSetting::AgentsRead(true))), ["Read all your chats"]);
    for other in [OwnWish::Setting(OwnSetting::NewDevices(true)), OwnWish::Setting(OwnSetting::SharesAsItIs(true)), OwnWish::Host("hst_alice".into(), true)] {
        assert!(concerned(other.clone()).is_empty(), "{other:?}");
    }
}

/// That is the person's to say of each of their computers. Of one that the
/// organization runs they are told who reads along then.
#[test]
fn a_computer_that_the_organization_runs_says_who_reads_along() {
    let of = |managed, for_owner| host(&ActingHost { id: "hst_alice".into(), name: "workstation".into(), managed, for_owner, let_in_by: None }, "org-alpha");
    assert_eq!((of(false, true).value, of(true, true).value, of(true, false).value), (Value::On(true), Value::On(true), Value::On(false)));
    assert_eq!(of(false, true).note, "They may then do what you allow above.");
    assert_eq!(of(true, false).note, "They may then do what you allow above. org-alpha runs this computer, so its administrators can read what it reads.");
    assert_eq!(of(true, false).about.wish(Value::On(true)), Some(OwnWish::Host("hst_alice".into(), true)));
}
