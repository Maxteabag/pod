//! What a member decides for their own devices, agents and computers, and who
//! may then act here in their place.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::Duration;

use clarp_core::org_client::{Act, May, OrgKey, OwnSetting, Turn};
use clarp_engine::people::{Link, OwnWish, People, Remote, SignOut};
use common::{Driver, Host};
use desk::{Desk, connection, on_server, org, rows, say};
use serde_json::{Value, json};

const SETTINGS: &str = "/v1/me/settings";

fn begun(name: &str, own: Value) -> (Host, Desk, OrgKey) {
    let org = org(name, &[]);
    say(&org, "bob", "Hi");
    org.control("/__control/own", own);
    let key = connection(&org, "org-alpha").key();
    let mut desk = Desk::at(&org);
    desk.until("one's own settings and computers", |people| people.own_settings(&key).is_some() && !people.acting_hosts(&key).is_empty());
    (org, desk, key)
}

/// One of the person's own computers, which works for `org` by this name.
fn computer(name: &str, org: &Host, host_id: &str) -> (Host, Driver) {
    let host = Host::start(name);
    let row = json!({"org_id": "org_alpha", "url": org.base, "user_id": "usr_alice", "host_id": host_id, "agents": ["rachel"]});
    host.control("/__control/orgs", json!({"rows": [row], "refuse": null}));
    let mut driver = Driver::new(&host.base);
    driver.connect();
    (host, driver)
}

fn agent(turn: Turn) -> Remote {
    Remote::Agent("agent-alice".into(), turn)
}

fn sent(org: &Host) -> Vec<Value> {
    org.requests("PATCH", SETTINGS).iter().map(|sent| sent["body"].clone()).collect()
}

fn setting(change: OwnSetting) -> OwnWish {
    OwnWish::Setting(change)
}

#[test]
fn an_older_organization_has_none_to_show() {
    let org = org("decided-older", &[]);
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("one's own profile", |people| people.organizations()[0].profile.is_some());
    desk.people.look_at_decided(&key);
    desk.people.decide(&key, setting(OwnSetting::NewDevices(true)));
    desk.settle(Duration::from_millis(200));
    assert!(desk.people.own_settings(&key).is_none() && desk.people.acting_hosts(&key).is_empty());
    assert!(sent(&org).is_empty() && org.requests("GET", "/v1/me/hosts").is_empty(), "it is not asked for what it does not know");
    assert!(!desk.people.lets(&key, Act::Write, &agent(Turn::Owner)));
}

#[test]
fn a_choice_is_shown_at_once_and_opens_nothing_before_it_is_kept() {
    let (org, mut desk, key) = begun("decided-choice", json!({}));
    let (_host, driver) = computer("decided-choice-host", &org, "hst_alice");
    desk.people.driven_by(driver.engine.driver());
    org.control("/__control/hold", json!({"path": SETTINGS}));
    desk.people.decide(&key, setting(OwnSetting::AgentsMay(Act::Write, May::Always)));
    assert_eq!(desk.people.own_settings(&key).unwrap().may(Act::Write), Some(May::Always), "the page does not wait");
    assert!(!desk.people.lets(&key, Act::Write, &agent(Turn::Other)), "and an agent does");
    org.control("/__control/release", json!({}));
    desk.until("the organization has it", |people| people.lets(&key, Act::Write, &agent(Turn::Other)));
    assert_eq!(sent(&org), [json!({"agents_may": {"write": "always"}})]);

    // What is closed is closed at once.
    org.control("/__control/hold", json!({"path": SETTINGS}));
    desk.people.decide(&key, setting(OwnSetting::AgentsMay(Act::Write, May::Never)));
    assert!(!desk.people.lets(&key, Act::Write, &agent(Turn::Owner)));
    org.control("/__control/release", json!({}));
}

/// Two on their way could arrive in the other order.
#[test]
fn the_last_choice_holds() {
    let (org, mut desk, key) = begun("decided-last", json!({}));
    for may in [May::Always, May::Never, May::Asked] {
        desk.people.decide(&key, setting(OwnSetting::AgentsMay(Act::Call, may)));
    }
    desk.people.decide(&key, setting(OwnSetting::AgentsRead(true)));
    desk.people.decide(&key, setting(OwnSetting::SharesAsItIs(true)));
    desk.until("all of it is there", |_| sent(&org).len() == 4);
    desk.settle(Duration::from_millis(200));
    let wanted = [json!({"agents_may": {"call": "always"}}), json!({"agents_may": {"call": "asked"}}), json!({"agents_read_chats": "all"}), json!({"before_sharing": "keep"})];
    assert_eq!(sent(&org), wanted, "what was regretted before it went is not sent");
    let mine = desk.people.own_settings(&key).unwrap();
    assert_eq!((mine.may(Act::Call), mine.agents_read, mine.shares_as_it_is), (Some(May::Asked), Some(true), Some(true)));
}

#[test]
fn what_is_refused_goes_back_and_says_why() {
    let (org, mut desk, key) = begun("decided-refused", json!({}));
    org.control("/__control/fail", json!({"method": "PATCH", "path": SETTINGS, "status": 403, "error": "person_required"}));
    desk.people.decide(&key, setting(OwnSetting::NewDevices(true)));
    assert_eq!(desk.people.own_settings(&key).unwrap().new_devices, Some(true));
    desk.until("it is refused", |people| people.decided_problem(&key).is_some());
    let (wish, why) = desk.people.decided_problem(&key).unwrap();
    assert!(*wish == setting(OwnSetting::NewDevices(true)) && !why.is_empty(), "the page shows it beside that one: {wish:?} {why:?}");
    assert_eq!(desk.people.own_settings(&key).unwrap().new_devices, Some(false));
    desk.people.decide(&key, setting(OwnSetting::NewDevices(true)));
    assert!(desk.people.decided_problem(&key).is_none(), "the next try begins anew");
    desk.until("the second time", |_| sent(&org).len() == 2);
    desk.settle(Duration::from_millis(200));
    assert_eq!((desk.people.own_settings(&key).unwrap().new_devices, desk.people.decided_problem(&key)), (Some(true), None));
}

/// They decide on their phone, and it holds here at once.
#[test]
fn what_another_device_decides_holds_here_too() {
    let (org, mut desk, key) = begun("decided-elsewhere", json!({"agents_may": {"write": "always"}}));
    let (_host, driver) = computer("decided-elsewhere-host", &org, "hst_alice");
    desk.people.driven_by(driver.engine.driver());
    assert!(desk.people.lets(&key, Act::Write, &agent(Turn::Other)));
    org.control("/__control/own", json!({"new_devices": "open"}));
    desk.until("it is closed here too", |people| !people.lets(&key, Act::Write, &agent(Turn::Other)));
    assert_eq!(desk.people.own_settings(&key).unwrap().new_devices, Some(true));
    org.control("/__control/host", json!({"host_id": "hst_laptop", "name": "laptop"}));
    desk.until("one more of their computers works for it", |people| people.acting_hosts(&key).len() == 2);
    org.control("/__control/host", json!({"host_id": "hst_laptop", "name": "laptop", "for_owner": false}));
    desk.until("and acts for them no more", |people| people.acting_hosts(&key).iter().any(|host| host.id == "hst_laptop" && !host.for_owner));
    org.control("/__control/device", json!({"id": "dev_tablet", "name": "alice tablet"}));
    desk.until("somebody signed in as them", |people| people.organizations()[0].devices.iter().any(|device| device.id == "dev_tablet"));
}

/// An answer that was written before the choice says nothing of it.
#[test]
fn an_older_answer_undoes_no_choice() {
    let (org, mut desk, key) = begun("decided-older-answer", json!({"agents_may": {"write": "always"}}));
    let (_host, driver) = computer("decided-older-answer-host", &org, "hst_alice");
    desk.people.driven_by(driver.engine.driver());
    let settle = |desk: &mut Desk| desk.settle(Duration::from_millis(200));
    settle(&mut desk);
    // The organization writes the answer, and it takes its time.
    org.control("/__control/hold", json!({"path": "/v1/me"}));
    desk.people.look_at_decided(&key);
    desk.settle(Duration::from_millis(100));
    desk.people.decide(&key, setting(OwnSetting::AgentsMay(Act::Write, May::Never)));
    desk.until("the organization has it", |_| sent(&org).len() == 1);
    settle(&mut desk);
    org.control("/__control/release", json!({}));
    for _ in 0..20 {
        desk.settle(Duration::from_millis(20));
        assert!(!desk.people.lets(&key, Act::Write, &agent(Turn::Owner)));
    }
    assert_eq!(desk.people.own_settings(&key).unwrap().may(Act::Write), Some(May::Never));
}

/// Only a device that reads the person's messages decides something for them,
/// and one that is let in hears it.
#[test]
fn a_computer_that_waits_decides_nothing() {
    let org = org("decided-waits", &[]);
    say(&org, "bob", "Hi");
    org.control("/__control/own", json!({"agents_may": {"write": "always"}}));
    org.control("/__control/device", json!({"id": "dev_desktop", "set": {"private_from_ms": null}}));
    let key = connection(&org, "org-alpha").key();
    let mut desk = Desk::at(&org);
    desk.until("it waits", |people| people.organizations()[0].waits && people.organizations()[0].profile.is_some());
    desk.settle(Duration::from_millis(200));
    desk.people.decide(&key, setting(OwnSetting::NewDevices(true)));
    desk.settle(Duration::from_millis(200));
    assert!(desk.people.own_settings(&key).is_none() && desk.people.acting_hosts(&key).is_empty() && sent(&org).is_empty());
    org.control("/__control/device", json!({"id": "dev_desktop", "set": {"private_from_ms": 0}}));
    desk.until("it was let in", |people| people.own_settings(&key).is_some() && people.chats().len() == 1);
}

/// Only what the person lets their agents do, where they asked for it if that
/// is the answer, and never by a computer that an organization runs.
#[test]
fn an_agent_does_what_the_person_lets_it() {
    let (org, mut desk, key) = begun("decided-lets", json!({"agents_may": {"write": "always", "share": "asked"}}));
    assert!(!desk.people.lets(&key, Act::Write, &agent(Turn::Owner)), "no computer drives this app yet");
    assert!(!desk.people.lets(&key, Act::Write, &Remote::Person));
    let (_host, driver) = computer("decided-lets-host", &org, "hst_alice");
    desk.people.driven_by(driver.engine.driver());
    assert!(desk.people.lets(&key, Act::Write, &agent(Turn::Other)));
    assert!(!desk.people.lets(&key, Act::Write, &Remote::Unsaid), "a message says who wrote it, or is not written");
    assert!(desk.people.lets(&key, Act::Share, &agent(Turn::Owner)) && !desk.people.lets(&key, Act::Share, &agent(Turn::Other)));
    assert!(!desk.people.lets(&key, Act::Decide, &agent(Turn::Owner)));
    // What they have this app do from their phone is theirs, and nobody else's.
    assert!(Act::ALL.into_iter().all(|act| desk.people.lets_at_their_word(&key, act, &Remote::Person)));
    // The answer to another change of the profile says nothing of it.
    desk.people.remove_picture(&key);
    desk.until("the picture is gone", |_| !org.requests("DELETE", "/v1/me/avatar").is_empty());
    desk.settle(Duration::from_millis(200));
    assert!(desk.people.lets(&key, Act::Write, &agent(Turn::Other)));
    desk.people.driven_by(None);
    assert!(!desk.people.lets(&key, Act::Write, &agent(Turn::Other)));
}

/// What somebody else's words led to, and what the person never leaves to
/// their agents, waits until they have said yes. An agent sees what they see.
#[test]
fn some_of_it_waits_for_the_persons_own_word() {
    let all = json!({"write": "always", "seat": "always", "share": "always", "call": "always", "decide": "always"});
    let (org, mut desk, key) = begun("decided-word", json!({"agents_may": all}));
    let bob = desk.open("bob");
    let (_host, driver) = computer("decided-word-host", &org, "hst_alice");
    desk.people.driven_by(driver.engine.driver());
    for act in Act::ALL {
        let lets = |turn| (desk.people.lets(&key, act, &agent(turn)), desk.people.lets_at_their_word(&key, act, &agent(turn)));
        assert_eq!([lets(Turn::Owner), lets(Turn::Other), lets(Turn::Person)], [(true, true), (true, false), (false, false)], "{act:?}");
        // One that does not say who it is can say nothing of whose word it was.
        assert!(!desk.people.lets(&key, act, &Remote::Unsaid) && !desk.people.lets_at_their_word(&key, act, &Remote::Unsaid), "{act:?}");
    }
    // Nobody is asked whether the agents in a chat may be stopped.
    assert!(desk.people.speaks(&key, &agent(Turn::Person)) && !desk.people.speaks(&key, &Remote::Unsaid));
    assert!(desk.people.person_for(&bob, &agent(Turn::Person)).is_some(), "to look at the app is no act");

    org.control("/__control/own", json!({"agents_may": {"decide": "asked"}}));
    desk.until("only where they ask for it", |people| !people.lets(&key, Act::Decide, &agent(Turn::Other)));
    assert!(desk.people.lets_at_their_word(&key, Act::Decide, &agent(Turn::Owner)));
    assert!(desk.people.person_for(&bob, &agent(Turn::Owner)).is_some() && desk.people.person_for(&bob, &agent(Turn::Person)).is_none());
    assert!(desk.people.person_for(&bob, &Remote::Person).is_none(), "every agent there can read what the person was answered");
    org.control("/__control/own", json!({"agents_may": {"decide": "never"}}));
    desk.until("and never", |people| !people.lets(&key, Act::Decide, &agent(Turn::Owner)));
    assert!(!desk.people.lets_at_their_word(&key, Act::Decide, &agent(Turn::Owner)), "then they do it themselves");
}

/// It would take whatever an agent does there for the person's own act. So
/// nothing is changed there for one, which still sees what they see.
#[test]
fn an_organization_that_hears_nothing_of_agents_is_changed_by_none() {
    let org = org("decided-unheard", &[]);
    say(&org, "bob", "Hi");
    org.control("/__control/own", json!({"agents_may": {"write": "always", "seat": "always", "share": "always", "call": "always", "decide": "always"}}));
    org.control("/__control/capabilities", json!({"without": ["acts_by_agent"]}));
    let key = connection(&org, "org-alpha").key();
    let mut desk = Desk::at(&org);
    desk.until("one's own settings", |people| people.own_settings(&key).is_some() && !people.acting_hosts(&key).is_empty());
    let bob = desk.open("bob");
    let (_host, driver) = computer("decided-unheard-host", &org, "hst_alice");
    desk.people.driven_by(driver.engine.driver());
    let (asked, problem) = (agent(Turn::Owner), |people: &People| people.organization(&key).unwrap().account.picture_problem.clone());
    assert!(Act::ALL.into_iter().all(|act| !desk.people.lets(&key, act, &asked)) && !desk.people.speaks(&key, &asked));
    assert!(desk.people.person_for(&bob, &asked).is_some(), "and the person leaves all of it to them");
    let removed = |org: &Host| org.requests("DELETE", "/v1/me/avatar").iter().map(signature).collect::<Vec<_>>();
    desk.people.acts_for(Some(asked));
    desk.people.remove_picture(&key);
    desk.until("it says why", |people| problem(people).is_some());
    assert_eq!((problem(&desk.people).as_deref(), removed(&org)), (Some("You don’t let your agents do this."), vec![]));

    // Its next version does, and the app learns it with the next connection.
    org.control("/__control/capabilities", json!({"capabilities": ["member_profiles", "direct_messages", "org_events", "artifact_refs", "acts_by_agent"]}));
    org.control("/__control/cut", json!({}));
    desk.until("it hears of agents", |people| people.hears_agents(&key));
    assert!(desk.people.lets(&key, Act::Write, &agent(Turn::Other)) && desk.people.lets_at_their_word(&key, Act::Decide, &agent(Turn::Owner)));
    desk.people.remove_picture(&key);
    desk.until("and which one removes the picture", |_| !removed(&org).is_empty());
    assert_eq!(removed(&org), [("agent-alice".to_owned(), "owner".to_owned())]);

    // One that nobody knows is not taken for the person there either.
    desk.people.acts_for(Some(Remote::Unsaid));
    desk.people.remove_picture(&key);
    desk.until("it says why", |people| problem(people).is_some());
    for (person, times) in [(None, 2), (Some(Remote::Person), 3)] {
        desk.people.acts_for(person);
        desk.people.remove_picture(&key);
        desk.until("the person does, here or from elsewhere", |_| removed(&org).len() == times);
        assert_eq!(removed(&org)[times - 1], (String::new(), String::new()));
    }
}

/// Once one of them does not act for the person any more, each has to show
/// that it is another one.
#[test]
fn a_computer_that_acts_no_more_does_nothing_here() {
    let (org, mut desk, key) = begun("decided-hosts", json!({"agents_may": {"write": "always"}}));
    org.control("/__control/host", json!({"host_id": "hst_laptop", "name": "laptop"}));
    org.control("/__control/host", json!({"host_id": "hst_shop", "managed": true, "name": "shop floor"}));
    desk.people.look_at_decided(&key);
    desk.until("all three computers", |people| people.acting_hosts(&key).len() == 3);
    let acts = |people: &People| people.acting_hosts(&key).iter().filter(|host| host.for_owner).map(|host| host.id.clone()).collect::<Vec<_>>();
    assert_eq!(acts(&desk.people), ["hst_alice", "hst_laptop"], "one that the organization runs does not by itself");

    let (_laptop, driver) = computer("decided-hosts-laptop", &org, "hst_laptop");
    desk.people.driven_by(driver.engine.driver());
    assert!(desk.people.lets(&key, Act::Write, &agent(Turn::Other)));
    desk.people.decide(&key, OwnWish::Host("hst_alice".into(), false));
    assert!(!desk.people.lets(&key, Act::Write, &agent(Turn::Other)), "it may be this one");
    desk.until("this is another one", |people| people.lets(&key, Act::Write, &agent(Turn::Other)));
    desk.people.decide(&key, OwnWish::Host("hst_laptop".into(), false));
    assert!(!desk.people.lets(&key, Act::Write, &agent(Turn::Other)), "at once");
    desk.until("the organization has both", |_| ["hst_alice", "hst_laptop"].iter().all(|host| !org.requests("PATCH", &format!("/v1/me/hosts/{host}")).is_empty()));
    desk.settle(Duration::from_millis(200));
    assert!(acts(&desk.people).is_empty() && !desk.people.lets(&key, Act::Write, &agent(Turn::Owner)));
    // What it says to be the person's own counts for no more.
    assert!(!desk.people.lets(&key, Act::Write, &Remote::Person));
    let removed = |org: &Host| org.requests("DELETE", "/v1/me/avatar").len();
    desk.people.acts_for(Some(Remote::Person));
    desk.people.remove_picture(&key);
    desk.until("it says why", |people| people.organization(&key).unwrap().account.picture_problem.is_some());
    desk.people.acts_for(None);
    assert_eq!(removed(&org), 0);

    desk.people.sign_out(&key, SignOut::Computer("hst_laptop".into()));
    desk.until("it is in the list no more", |people| people.acting_hosts(&key).iter().all(|host| host.id != "hst_laptop"));
    assert!(!desk.people.lets(&key, Act::Write, &agent(Turn::Owner)), "and that makes it no better");
}

/// That is for the person to say. Of one that another organization runs they
/// cannot: this organization does not know it as one of its own.
#[test]
fn a_computer_that_the_organization_runs_acts_once_the_person_says_so() {
    let (org, mut desk, key) = begun("decided-managed", json!({"agents_may": {"write": "always"}}));
    let shop = |more: Value| {
        let mut shop = json!({"host_id": "hst_shop", "name": "shop floor"});
        shop.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        org.control("/__control/host", shop);
    };
    shop(json!({"managed": true}));
    desk.until("both computers", |people| people.acting_hosts(&key).len() == 2);
    let (_shop, driver) = computer("decided-managed-shop", &org, "hst_shop");
    let mut managed = driver.engine.driver().unwrap();
    managed.managed_by = Some("org-alpha".into());
    desk.people.driven_by(Some(managed));
    let lets = |people: &People| people.lets(&key, Act::Write, &agent(Turn::Other));
    desk.settle(Duration::from_millis(300));
    assert!(!lets(&desk.people));
    let on = |people: &People| people.acting_hosts(&key).iter().any(|host| host.id == "hst_shop" && host.for_owner);
    desk.people.decide(&key, OwnWish::Host("hst_shop".into(), true));
    desk.until("it acts for them", |people| {
        assert!(on(people), "the switch stays where the person put it");
        lets(people)
    });
    desk.people.decide(&key, OwnWish::Host("hst_shop".into(), false));
    assert!(!lets(&desk.people), "at once");
    desk.until("the organization has it", |_| org.requests("PATCH", "/v1/me/hosts/hst_shop").len() == 2);
    desk.settle(Duration::from_millis(200));

    shop(json!({"managed": false, "for_owner": true}));
    desk.until("as the organization has it", |people| people.acting_hosts(&key).iter().all(|host| host.for_owner && !host.managed));
    desk.settle(Duration::from_millis(200));
    assert!(!lets(&desk.people));
}

/// The agent that a request is from, and whether the person asked it to.
fn signature(request: &Value) -> (String, String) {
    let said = |name: &str| request[name].as_str().unwrap_or_default().to_owned();
    (said("by_agent"), said("turn"))
}

/// Each goes as from whoever wrote it, whoever is at it when it goes. What
/// was refused and is sent once more goes for whoever wants it then.
#[test]
fn what_waited_goes_as_from_whoever_wrote_it() {
    let (org, mut desk, key) = begun("decided-waits", json!({"agents_may": {"write": "asked", "decide": "asked"}}));
    let bob = desk.open("bob");
    org.control("/__control/offline", json!({}));
    desk.until("it is away", |people| people.organizations()[0].link == Link::Offline);
    for (writer, text) in [(None, "Mine"), (Some(agent(Turn::Owner)), "On my way"), (None, "Mine too"), (Some(agent(Turn::Other)), "Unasked")] {
        desk.people.acts_for(writer);
        assert!(desk.people.send(&bob, text, Vec::new()));
    }
    // An agent does something else when the organization is there again.
    desk.people.acts_for(Some(agent(Turn::Owner)));
    org.control("/__control/online", json!({}));
    desk.until("what may go has gone", |_| on_server(&org, "bob") == ["Hi", "Mine", "On my way", "Mine too"]);
    desk.people.acts_for(None);
    desk.until("and the last one is refused", |people| rows(people, &bob).iter().any(|row| row.delivery_failed));
    let refused = rows(&desk.people, &bob).iter().find(|row| row.delivery_failed).unwrap();
    assert_eq!((refused.text.as_str(), refused.delivery_error.as_str()), ("Unasked", "Your agent has to ask you first."));
    let row = refused.id.clone();
    // To an agent that nobody asked it is refused as before.
    let asked = || org.requests("POST", "/v1/rooms/room_alice_bob/messages").len();
    let before = asked();
    desk.people.acts_for(Some(agent(Turn::Other)));
    desk.people.retry(&bob, &row);
    desk.people.acts_for(None);
    desk.until("it is refused once more", |people| asked() > before && rows(people, &bob).iter().any(|row| row.delivery_failed));
    desk.people.retry(&bob, &row);
    desk.until("the person wants it all the same", |_| on_server(&org, "bob").len() == 5);

    let posted = org.requests("POST", "/v1/rooms/room_alice_bob/messages");
    let by: Vec<_> = posted.iter().filter(|sent| sent["away"] == false).map(|sent| (sent["body"]["body"].as_str().unwrap_or_default(), signature(sent))).collect();
    let person = || (String::new(), String::new());
    let agent = |turn: &str| ("agent-alice".to_owned(), turn.to_owned());
    let unasked = || ("Unasked", agent("other"));
    assert_eq!(by, [("Mine", person()), ("On my way", agent("owner")), ("Mine too", person()), unasked(), unasked(), ("Unasked", agent("owner"))]);

    // And so does what is decided one after the other.
    for (decides, change) in [(Some(self::agent(Turn::Owner)), OwnSetting::AgentsRead(true)), (None, OwnSetting::NewDevices(true))] {
        desk.people.acts_for(decides);
        desk.people.decide(&key, setting(change));
    }
    desk.until("both are kept", |_| sent(&org).len() == 2);
    let by: Vec<_> = org.requests("PATCH", SETTINGS).iter().map(signature).collect();
    assert_eq!(by, [agent("owner"), person()]);
}

/// An agent opened a chat. That it was on the screen then is not for the agent
/// to decide.
#[test]
fn what_the_app_does_by_itself_names_no_agent() {
    let (org, mut desk, _) = begun("decided-itself", json!({"agents_may": {"decide": "never"}}));
    desk.people.acts_for(Some(agent(Turn::Person)));
    let bob = desk.open("bob");
    desk.people.seen(&bob);
    desk.people.acts_for(None);
    desk.until("bob's is read", |_| !org.requests("PUT", "/v1/rooms/room_alice_bob/read").is_empty());
    let read = org.requests("PUT", "/v1/rooms/room_alice_bob/read");
    assert_eq!(read.iter().map(signature).collect::<Vec<_>>(), [(String::new(), String::new())]);
}

/// To begin a chat with somebody new is more than to write in one. Whoever
/// writes first begins it.
#[test]
fn a_chat_begins_for_whoever_writes_first() {
    let (org, mut desk, key) = begun("decided-begins", json!({"agents_may": {"write": "always", "decide": "never"}}));
    let (_host, driver) = computer("decided-begins-host", &org, "hst_alice");
    desk.people.driven_by(driver.engine.driver());
    let (carol, other) = (desk.open("carol"), agent(Turn::Other));
    desk.people.acts_for(Some(other.clone()));
    assert!(desk.people.send(&carol, "Hello", Vec::new()));
    desk.people.acts_for(None);
    desk.until("it is refused", |people| rows(people, &carol).iter().any(|row| row.delivery_failed));
    let refused = rows(&desk.people, &carol)[0].clone();
    assert_eq!(refused.delivery_error, "You don’t let your agents do this.");
    assert!(on_server(&org, "carol").is_empty() && org.requests("POST", "/v1/rooms/room_alice_carol/messages").is_empty());

    desk.people.decide(&key, setting(OwnSetting::AgentsMay(Act::Decide, May::Always)));
    desk.until("they may begin one now", |people| people.lets(&key, Act::Decide, &other));
    desk.people.acts_for(Some(other.clone()));
    desk.people.retry(&carol, &refused.id);
    desk.people.acts_for(None);
    desk.until("it is there", |_| on_server(&org, "carol") == ["Hello"]);
    let agents = || ("agent-alice".to_owned(), "other".to_owned());
    assert_eq!(org.requests("POST", "/v1/dms").iter().map(signature).collect::<Vec<_>>(), [agents(), agents()]);
    assert_eq!(org.requests("POST", "/v1/rooms/room_alice_carol/messages").iter().map(signature).collect::<Vec<_>>(), [agents()]);
}

#[test]
fn a_chat_that_the_person_begins_names_nobody() {
    let (org, mut desk, _) = begun("decided-begun", json!({"agents_may": {"decide": "always"}}));
    let carol = desk.chat("carol");
    assert!(desk.people.send(&carol, "Hello", Vec::new()));
    // An agent does something meanwhile.
    desk.people.acts_for(Some(agent(Turn::Other)));
    desk.until("it is there", |_| on_server(&org, "carol") == ["Hello"]);
    assert_eq!(org.requests("POST", "/v1/dms").iter().map(signature).collect::<Vec<_>>(), [(String::new(), String::new())]);
}

/// It is the person's message, says who wrote it, and is news to them.
#[test]
fn an_agent_writes_in_the_persons_name_and_it_says_so() {
    let (org, mut desk, _) = begun("decided-write", json!({"agents_may": {"write": "always"}}));
    let bob = desk.open("bob");
    assert_eq!(desk.people.acts_for(Some(agent(Turn::Owner))), None);
    assert!(desk.people.send(&bob, "On my way", Vec::new()));
    assert_eq!(desk.people.acts_for(None), Some(agent(Turn::Owner)));
    let by = |desk: &Desk| rows(&desk.people, &bob).iter().map(|row| (row.role.clone(), row.sender_name.clone(), row.text.clone())).collect::<Vec<_>>();
    let wanted = ("user".to_owned(), "“agent-alice” wrote this in your name".to_owned(), "On my way".to_owned());
    assert_eq!(by(&desk).last(), Some(&wanted), "while it waits too");
    desk.until("it is there", |_| on_server(&org, "bob") == ["Hi", "On my way"]);
    let posted = org.requests("POST", "/v1/rooms/room_alice_bob/messages");
    assert_eq!(posted[0]["body"]["written_by_agent"], "agent-alice");
    assert_eq!(signature(&posted[0]), ("agent-alice".to_owned(), "owner".to_owned()));
    desk.settle(Duration::from_millis(200));
    assert_eq!(by(&desk).last(), Some(&wanted));
    let row = |desk: &Desk| desk.people.chats().into_iter().find(|row| row.chat == bob).unwrap();
    assert!(!row(&desk).own && row(&desk).agent.as_deref() == Some("alice’s agent “agent-alice”"), "{:?}", row(&desk).agent);
    // alice read neither that nor what bob said before it.
    assert_eq!(row(&desk).unread, 2);
    assert!(org.requests("PUT", "/v1/rooms/room_alice_bob/read").is_empty(), "and the organization is told nothing else");

    assert!(desk.people.send(&bob, "And I am", Vec::new()));
    desk.until("the person's own", |_| on_server(&org, "bob").len() == 3);
    let said = org.control_json("/__control/state", json!({}))["rooms"]["room_alice_bob"]["messages"].clone();
    let newest = json!({"seq": said.as_array().unwrap().last().unwrap()["seq"]});
    // A list that was asked for before has it told once more.
    desk.until("whoever answers has read it", |_| org.requests("PUT", "/v1/rooms/room_alice_bob/read").iter().any(|read| read["body"] == newest));
    desk.until("nothing of it is new", |people| people.chats().iter().any(|row| row.chat == bob && row.unread == 0));
    assert!(org.requests("POST", "/v1/rooms/room_alice_bob/messages")[1]["body"].get("written_by_agent").is_none());
}
