//! What is offered of a member's own settings, and what a choice asks for.

use clarp_core::org_client::{Act, May, ActingHost, OwnSetting, OwnSettings};
use clarp_engine::people::OwnWish;
use clarp_presenter::own_agents::{About, Value, agents, agents_footer, answers, host};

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
    assert_eq!(labels(true), ["Read all your chats", "Send messages for you", "Let agents into your chats", "Share from your chats", "Call people for you", "Use this app for you"]);
    assert!(!labels(false).contains(&"Call people for you".to_owned()));
    assert!(agents_footer(&agents(&settings(), true)).starts_with("“When you ask” means"));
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
fn a_computer_that_the_organization_runs_is_shown_and_locked() {
    let of = |managed| host(&ActingHost { id: "hst_alice".into(), name: "workstation".into(), managed, for_owner: true }, "org-alpha");
    assert_eq!((of(false).value, of(false).free), (Value::On(true), true));
    assert_eq!((of(true).value, of(true).free, of(true).note.as_str()), (Value::On(false), false, "org-alpha runs this computer, so its agents never do."));
    assert_eq!(of(false).about.wish(Value::On(false)), Some(OwnWish::Host("hst_alice".into(), false)));
}
