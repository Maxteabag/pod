//! Chats with teammates, as the app keeps them: what both wrote, what is
//! still to be sent, and what is there without a server.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::Duration;

use clarp_core::org_client::{AgentWork, DirectSetting, MUTED_FOR_GOOD, OrgEvent, OrgKey, RoomId, Transcribe};
use clarp_engine::people::{Link, People, PeopleChange};
use clarp_net::org::OrgEventSignal;
use desk::{Desk, answered, connection, everything_in, on_server, org, rows, say, words};
use serde_json::json;

const MESSAGES: &str = "/v1/rooms/room_alice_bob/messages";

#[test]
fn a_chat_shows_what_both_wrote_and_follows_along() {
    let org = org("people-follow", &[]);
    say(&org, "bob", "Shall we ship on Friday?");
    let mut desk = Desk::at(&org);
    let bob = desk.chat("bob");
    desk.until("the list", |people| people.chats().len() == 1);
    let row = &desk.people.chats()[0];
    assert_eq!((&row.chat, row.name.as_str(), row.preview.as_str(), row.unread), (&bob, "bob", "Shall we ship on Friday?", 1));

    desk.open("bob");
    assert_eq!(words(&desk.people, &bob), ["Shall we ship on Friday?"]);
    assert!(desk.people.send(&bob, "Yes, at noon", Vec::new()));
    assert_eq!(words(&desk.people, &bob), ["Shall we ship on Friday?", "Yes, at noon"], "at once");
    assert!(rows(&desk.people, &bob)[1].pending);
    desk.until("it is there", |people| !rows(people, &bob)[1].pending);
    assert_eq!(on_server(&org, "bob"), ["Shall we ship on Friday?", "Yes, at noon"]);

    say(&org, "bob", "Good");
    desk.until("the answer", |people| words(people, &bob).len() == 3);
    assert_eq!(rows(&desk.people, &bob).iter().map(|row| row.role.as_str()).collect::<Vec<_>>(), ["assistant", "user", "assistant"]);
    assert_eq!(desk.people.chats()[0].preview, "Good");
    assert!(org.requests("POST", "/v1/dms").is_empty(), "the chat was there");
    assert_eq!(org.requests("GET", "/v1/events").len(), 1, "one stream carries all of it");
}

#[test]
fn looking_at_somebody_starts_no_chat_and_the_first_message_does() {
    let org = org("people-first", &[]);
    let mut desk = Desk::at(&org);
    let carol = desk.open("carol");
    desk.until("who it is", |people| people.person(&carol).is_some_and(|person| person.name == "carol"));
    assert!(desk.people.chats().is_empty(), "nothing was said");
    desk.settle(Duration::from_millis(200));
    assert!(org.requests("POST", "/v1/dms").is_empty());

    desk.people.send(&carol, "Hello", Vec::new());
    desk.people.send(&carol, "Do you have a minute?", Vec::new());
    assert_eq!(desk.people.chats()[0].preview, "Do you have a minute?", "it is in the list while it is on its way");
    desk.until("both are there", |people| rows(people, &carol).iter().all(|row| !row.pending) && words(people, &carol).len() == 2);
    assert_eq!(on_server(&org, "carol"), ["Hello", "Do you have a minute?"]);
    assert_eq!(org.requests("POST", "/v1/dms").len(), 1);
}

#[test]
fn what_is_written_without_a_connection_goes_once_and_in_order_after_a_restart() {
    let org = org("people-offline", &[]);
    say(&org, "bob", "Are you there?");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/offline", json!({}));
    desk.until("offline", |people| people.organizations()[0].link == Link::Offline);
    desk.people.send(&bob, "One", Vec::new());
    desk.people.send(&bob, "Two", Vec::new());
    assert_eq!(words(&desk.people, &bob), ["Are you there?", "One", "Two"]);
    let folder = desk.folder.clone();
    desk.close();

    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.until("what was saved", |people| people.chats().len() == 1);
    assert_eq!(desk.people.chats()[0].preview, "Two");
    desk.people.open(&bob);
    desk.until("the saved rows", |people| words(people, &bob) == ["Are you there?", "One", "Two"]);
    assert!(rows(&desk.people, &bob)[1..].iter().all(|row| row.pending));

    org.control("/__control/online", json!({}));
    desk.until("all of it is there", |people| rows(people, &bob).len() == 3 && rows(people, &bob).iter().all(|row| !row.pending));
    desk.settle(Duration::from_millis(300));
    assert_eq!(on_server(&org, "bob"), ["Are you there?", "One", "Two"]);
    assert_eq!(words(&desk.people, &bob), ["Are you there?", "One", "Two"]);
    desk.close();
    assert!(!everything_in(&folder).contains("\"client_id\""), "nothing is left to send");
}

#[test]
fn a_message_whose_answer_was_lost_is_not_said_twice() {
    let org = org("people-lost", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/fail", json!({"method": "POST", "path": "/messages", "after": true}));
    desk.people.send(&bob, "Only once", Vec::new());
    desk.until("it is there", |people| rows(people, &bob).len() == 2 && !rows(people, &bob)[1].pending);
    desk.settle(Duration::from_millis(300));
    assert_eq!(words(&desk.people, &bob), ["Hi", "Only once"]);
    assert_eq!(on_server(&org, "bob"), ["Hi", "Only once"]);
    let sent = org.requests("POST", MESSAGES);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["body"]["client_message_id"], sent[1]["body"]["client_message_id"]);
}

#[test]
fn a_refused_message_says_why_and_waits_for_the_person() {
    let org = org("people-refused", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/fail", json!({"method": "POST", "path": "/messages", "status": 400, "error": "message_too_large"}));
    desk.people.send(&bob, "Too long", Vec::new());
    desk.people.send(&bob, "Short", Vec::new());
    desk.until("one is refused and one is there", |people| {
        let rows = rows(people, &bob);
        rows[1].delivery_failed && !rows[2].pending
    });
    assert_eq!(on_server(&org, "bob"), ["Hi", "Short"], "it holds back nothing");
    assert!(desk.people.chats()[0].failed, "the list says so too");

    let row = rows(&desk.people, &bob)[1].id.clone();
    desk.people.retry(&bob, &row);
    desk.until("it goes the second time", |people| rows(people, &bob).iter().all(|row| !row.pending && !row.delivery_failed));
    assert_eq!(on_server(&org, "bob"), ["Hi", "Short", "Too long"]);
    assert!(!desk.people.chats()[0].failed);

    org.control("/__control/fail", json!({"method": "POST", "path": "/messages", "status": 400, "error": "message_too_large"}));
    desk.people.send(&bob, "Never mind", Vec::new());
    desk.until("refused", |people| rows(people, &bob).last().is_some_and(|row| row.delivery_failed));
    let row = rows(&desk.people, &bob).last().unwrap().id.clone();
    desk.people.discard(&bob, &row);
    assert_eq!(words(&desk.people, &bob).len(), 3);
    let folder = desk.folder.clone();
    desk.close();
    assert!(!everything_in(&folder).contains("Never mind"));
}

/// The organization said no, and the app was closed. What this person writes
/// on another device after that is no answer to it.
#[test]
fn a_refused_message_hides_nothing_from_another_device_after_a_restart() {
    let org = org("people-refused-restart", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/fail", json!({"method": "POST", "path": "/messages", "status": 400, "error": "message_too_large"}));
    desk.people.send(&bob, "Too long", Vec::new());
    desk.until("refused", |people| rows(people, &bob).last().is_some_and(|row| row.delivery_failed));
    let folder = desk.folder.clone();
    desk.close();

    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.open("bob");
    let phone = |body: &str| org.control("/__control/say", json!({"from": "alice", "to": "bob", "body": body}));
    phone("From my phone");
    desk.until("what was written there", |people| words(people, &bob) == ["Hi", "From my phone", "Too long"]);
    // One that was given up hides nothing either.
    let row = rows(&desk.people, &bob).last().unwrap().id.clone();
    desk.people.discard(&bob, &row);
    phone("And again");
    desk.until("that as well", |people| words(people, &bob) == ["Hi", "From my phone", "And again"]);
}

/// The organization has it and nobody heard so. That is settled after the
/// next start, before anybody opens the chat.
#[test]
fn a_message_that_was_settled_while_its_chat_was_closed_is_shown() {
    let org = org("people-settled", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/fail", json!({"method": "POST", "path": "/messages", "after": true, "times": 9}));
    desk.people.send(&bob, "On my way", Vec::new());
    desk.until("bob has it", |_| on_server(&org, "bob").len() == 2);
    say(&org, "bob", "Good");
    desk.until("what came after it", |people| words(people, &bob).contains(&"Good".to_owned()));
    assert_eq!(words(&desk.people, &bob), ["Hi", "Good", "On my way"], "whether it is there is not clear yet");
    let folder = desk.folder.clone();
    desk.close();
    assert!(everything_in(&folder).contains("\"client_id\""), "it is still to be sent");

    org.control("/__control/mend", json!({}));
    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.until("it is settled", |people| {
        people.organizations()[0].link == Link::Connected && !everything_in(&folder).contains("\"client_id\"")
    });
    desk.open("bob");
    assert_eq!(words(&desk.people, &bob), ["Hi", "On my way", "Good"]);
    assert_eq!(on_server(&org, "bob"), ["Hi", "On my way", "Good"]);
}

#[test]
fn a_break_leaves_no_hole_however_much_was_said() {
    let org = org("people-gap", &[]);
    let numbered = |from: usize, to: usize| (from..to).map(|n| format!("message {n}")).collect::<Vec<_>>();
    org.control("/__control/say", json!({"from": "bob", "bodies": numbered(0, 30)}));
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    assert_eq!(words(&desk.people, &bob).len(), 30);

    org.control("/__control/offline", json!({}));
    desk.until("offline", |people| people.organizations()[0].link == Link::Offline);
    org.control("/__control/say", json!({"from": "bob", "bodies": numbered(30, 40)}));
    org.control("/__control/online", json!({}));
    desk.until("a few more", |people| words(people, &bob).len() == 40);
    assert_eq!(words(&desk.people, &bob), numbered(0, 40));

    // More than a page: the newest are there first, and the rest by scrolling.
    org.control("/__control/offline", json!({}));
    desk.until("offline", |people| people.organizations()[0].link == Link::Offline);
    org.control("/__control/say", json!({"from": "bob", "bodies": numbered(40, 400)}));
    org.control("/__control/online", json!({}));
    desk.until("the newest", |people| words(people, &bob).last().is_some_and(|last| last == "message 399"));
    while desk.people.conversation(&bob).unwrap().has_more() {
        let before = words(&desk.people, &bob).len();
        desk.people.load_older(&bob);
        desk.until("an older page", |people| words(people, &bob).len() > before);
    }
    assert_eq!(words(&desk.people, &bob), numbered(0, 400));
}

#[test]
fn a_chat_read_here_or_elsewhere_is_not_new_any_more() {
    let org = org("people-read", &[]);
    say(&org, "bob", "One");
    say(&org, "bob", "Two");
    let mut desk = Desk::at(&org);
    desk.until("two are new", |people| people.chats().first().is_some_and(|row| row.unread == 2));
    let bob = desk.open("bob");
    assert_eq!(desk.people.chats()[0].unread, 2, "opening it is not reading it");
    desk.people.seen(&bob);
    assert_eq!(desk.people.chats()[0].unread, 0, "at once");
    desk.until("the server knows", |_| !org.requests("PUT", "/v1/rooms/room_alice_bob/read").is_empty());
    let state = org.control_json("/__control/state", json!({}));
    let newest = &state["rooms"]["room_alice_bob"]["messages"][1]["seq"];
    assert_eq!(&org.requests("PUT", "/v1/rooms/room_alice_bob/read")[0]["body"]["seq"], newest);
    desk.people.seen(&bob);
    desk.settle(Duration::from_millis(200));
    assert_eq!(org.requests("PUT", "/v1/rooms/room_alice_bob/read").len(), 1, "there is nothing newer");

    // Without a connection it is told later, and the list does not undo it.
    say(&org, "bob", "Three");
    desk.until("one is new", |people| people.chats()[0].unread == 1 && words(people, &bob).len() == 3);
    org.control("/__control/fail", json!({"method": "PUT", "path": "/read", "status": 503, "times": 1000}));
    desk.people.seen(&bob);
    desk.until("it was asked", |_| org.requests("PUT", "/v1/rooms/room_alice_bob/read").len() > 1);
    org.control("/__control/mend", json!({}));
    org.control("/__control/cut", json!({}));
    desk.until("the server knows it after all", |_| {
        let room = &org.control_json("/__control/state", json!({}))["rooms"]["room_alice_bob"];
        room["reads"]["alice"] == room["messages"][2]["seq"]
    });
    desk.settle(Duration::from_millis(200));
    assert_eq!(desk.people.chats()[0].unread, 0);

    say(&org, "bob", "Four");
    desk.until("one is new", |people| people.chats()[0].unread == 1);
    org.control("/__control/read", json!({"with": "bob"}));
    desk.until("read on the phone", |people| people.chats()[0].unread == 0);
}

#[test]
fn a_chat_can_be_marked_as_read_without_being_opened() {
    let org = org("people-read-all", &[]);
    say(&org, "bob", "One");
    say(&org, "bob", "Two");
    let mut desk = Desk::at(&org);
    let bob = desk.chat("bob");
    desk.until("two are new", |people| people.chats().first().is_some_and(|row| row.unread == 2));
    desk.people.seen(&bob);
    assert_eq!(desk.people.chats()[0].unread, 2, "nobody has looked at it");
    desk.people.read_all(&bob);
    assert_eq!(desk.people.chats()[0].unread, 0, "at once");
    desk.until("the server knows", |_| !org.requests("PUT", "/v1/rooms/room_alice_bob/read").is_empty());
    let state = org.control_json("/__control/state", json!({}));
    let newest = &state["rooms"]["room_alice_bob"]["messages"][1]["seq"];
    assert_eq!(&org.requests("PUT", "/v1/rooms/room_alice_bob/read")[0]["body"]["seq"], newest);
    assert!(desk.people.talk(&bob).is_none(), "it was not opened for that");
}

#[test]
fn a_choice_for_one_chat_holds_at_once_and_goes_back_when_it_is_refused() {
    let org = org("people-settings", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.change(&bob, vec![DirectSetting::MutedUntil(Some(MUTED_FOR_GOOD)), DirectSetting::Ring(false)]);
    assert!(desk.people.chats()[0].muted);
    desk.until("saved", |people| people.person(&bob).unwrap().chat.is_some_and(|chat| !chat.settings.ring));
    desk.settle(Duration::from_millis(200));
    assert_eq!(org.requests("PATCH", "/v1/rooms/room_alice_bob/settings").len(), 1);
    assert!(desk.people.person(&bob).unwrap().problem.is_none());

    org.control("/__control/fail", json!({"method": "PATCH", "path": "/settings", "status": 503}));
    desk.people.change(&bob, vec![DirectSetting::MutedUntil(None)]);
    assert!(!desk.people.chats()[0].muted);
    desk.until("it is muted again", |people| people.chats()[0].muted);
    assert!(desk.people.person(&bob).unwrap().problem.is_some(), "and says why");
}

/// Two on their way at once could be taken in the other order.
#[test]
fn of_two_choices_for_a_chat_the_last_one_holds() {
    let org = org("people-two-choices", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    let told = || org.requests("PATCH", "/v1/rooms/room_alice_bob/settings").iter().map(|asked| asked["body"]["transcribe"].clone()).collect::<Vec<_>>();
    let shown = |people: &People| people.person(&bob).unwrap().chat.map(|chat| chat.settings.transcribe);
    org.control("/__control/hold", json!({"path": "/settings"}));
    for choice in [Transcribe::Always, Transcribe::Never] {
        desk.people.change(&bob, vec![DirectSetting::Transcribe(choice)]);
    }
    assert_eq!(shown(&desk.people), Some(Transcribe::Never), "at once");
    desk.settle(Duration::from_millis(300));
    assert_eq!(told(), ["always"], "the next one waits until that is answered");
    org.control("/__control/release", json!({}));
    desk.until("the organization has the last one", |_| told() == ["always", "never"]);
    desk.settle(Duration::from_millis(200));
    assert_eq!(shown(&desk.people), Some(Transcribe::Never));
    assert!(desk.people.person(&bob).unwrap().problem.is_none());
}

/// The list can be older than a choice that was taken while it was on its way.
#[test]
fn a_late_list_takes_no_choice_back() {
    let org = org("people-late-list", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.settle(Duration::from_millis(200));
    let asked = || org.requests("GET", "/v1/dms").len();
    let before = asked();
    org.control("/__control/hold", json!({"path": "/v1/dms"}));
    say(&org, "bob", "One more");
    desk.until("the list is on its way", |_| asked() > before);
    desk.settle(Duration::from_millis(100));
    desk.people.change(&bob, vec![DirectSetting::MutedUntil(Some(MUTED_FOR_GOOD))]);
    desk.until("the choice is taken", |_| org.requests("PATCH", "/v1/rooms/room_alice_bob/settings").len() == 1);
    desk.settle(Duration::from_millis(200));
    org.control("/__control/release", json!({"path": "/v1/dms"}));
    let mut quiet = true;
    desk.until("the late list, and one after it", |people| {
        quiet &= people.chats()[0].muted;
        asked() > before + 1
    });
    assert!(quiet, "the chat was loud again for a moment");
}

#[test]
fn something_new_is_told_once_and_ones_own_words_are_not() {
    let org = org("people-notify", &[]);
    say(&org, "bob", "Before the app was open");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    let told = |desk: &Desk| {
        desk.changes.iter().filter_map(|change| match change {
            PeopleChange::Arrived(news) => Some((news.title.clone(), news.text.clone())),
            _ => None,
        }).collect::<Vec<_>>()
    };
    assert!(told(&desk).is_empty());
    say(&org, "bob", "Lunch?");
    desk.until("the message", |people| words(people, &bob).len() == 2);
    desk.settle(Duration::from_millis(200));
    assert_eq!(told(&desk), [("bob".to_owned(), "Lunch?".to_owned())]);

    desk.people.send(&bob, "Yes", Vec::new());
    org.control("/__control/say", json!({"from": "alice", "to": "bob", "body": "From my phone"}));
    desk.until("both", |people| words(people, &bob).len() == 4);
    desk.people.change(&bob, vec![DirectSetting::MutedUntil(Some(MUTED_FOR_GOOD))]);
    say(&org, "bob", "Quiet now");
    desk.until("the last", |people| words(people, &bob).len() == 5);
    desk.settle(Duration::from_millis(200));
    assert_eq!(told(&desk).len(), 1, "neither one's own nor a muted chat's");
}

#[test]
fn an_agent_that_was_invited_never_speaks_as_a_person() {
    let org = org("people-agent", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/seat", json!({"with": "bob", "owner": "alice", "agent": "agent-alice"}));
    org.control("/__control/say", json!({"with": "bob", "owner": "alice", "agent": "agent-alice", "body": "The test is green"}));
    desk.until("the agent's words", |people| words(people, &bob).len() == 2);
    let row = &rows(&desk.people, &bob)[1];
    assert_eq!((row.role.as_str(), row.sender_name.as_str()), ("assistant", "alice’s agent “agent-alice”"));
    desk.until("its seat", |people| people.person(&bob).unwrap().chat.is_some_and(|chat| chat.seats.len() == 1));

    desk.people.stop(&bob, true);
    desk.until("it is stopped", |people| people.person(&bob).unwrap().chat.is_some_and(|chat| chat.stopped));
    desk.people.stop(&bob, false);
    desk.until("it goes on", |people| people.person(&bob).unwrap().chat.is_some_and(|chat| !chat.stopped));
}

/// While an agent writes its answer, both see that. That it is over is not
/// always said: its computer may have gone.
#[test]
fn an_agent_is_at_work_until_it_says_otherwise_or_nothing_more() {
    let org = org("people-at-work", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let (bob, carol) = (desk.open("bob"), desk.chat("carol"));
    for agent in ["agent-alice", "agent-second"] {
        org.control("/__control/seat", json!({"with": "bob", "owner": "alice", "agent": agent}));
    }
    desk.until("both seats", |people| people.person(&bob).unwrap().chat.is_some_and(|chat| chat.seats.len() == 2));
    let second = desk.people.person(&bob).unwrap().chat.unwrap().seats[1].id.clone();
    let at_work = |people: &People| people.answering(&bob).iter().map(|seat| seat.agent.clone()).collect::<Vec<_>>();
    let works = |agent: &str, working: bool| org.control("/__control/working", json!({"with": "bob", "agent": agent, "working": working}));
    assert!(at_work(&desk.people).is_empty());
    works("agent-alice", true);
    desk.until("one is at work", |people| at_work(people) == ["agent-alice"]);
    assert!(desk.people.answering(&carol).is_empty(), "in this chat alone");
    works("agent-second", true);
    desk.until("and the other", |people| at_work(people) == ["agent-alice", "agent-second"]);

    // It says so again while it goes on, and nothing is drawn anew for that.
    let drawn = PeopleChange::Person(bob.clone());
    desk.settle(Duration::from_millis(200));
    desk.changes.clear();
    works("agent-alice", true);
    desk.settle(Duration::from_millis(300));
    assert!(!desk.changes.contains(&drawn), "{:?}", desk.changes);
    works("agent-alice", false);
    desk.until("it is done", |people| at_work(people) == ["agent-second"]);
    assert!(desk.changes.contains(&drawn));

    // Nothing more is heard of the other one.
    desk.changes.clear();
    let work = AgentWork { room: RoomId::new("room_alice_bob").unwrap(), seat: second.clone(), lasts: Some(Duration::from_millis(300)) };
    desk.people.heard(&connection(&org, "org-alpha").key(), OrgEventSignal::Event(OrgEvent::AtWork(work)));
    assert_eq!(at_work(&desk.people), ["agent-second"]);
    desk.settle(Duration::from_millis(600));
    assert!(at_work(&desk.people).is_empty() && desk.changes.contains(&drawn), "{:?}", desk.changes);

    // One that is sent away writes nothing here any more.
    works("agent-second", true);
    desk.until("it is at work again", |people| at_work(people) == ["agent-second"]);
    desk.people.remove_agent(&bob, second);
    desk.until("it is gone", |people| people.person(&bob).unwrap().chat.is_some_and(|chat| chat.left.len() == 1));
    assert!(at_work(&desk.people).is_empty());
}

/// An agent in the chat answers what names it, and nothing else.
#[test]
fn a_message_that_names_an_agent_is_addressed_to_it() {
    let org = org("people-mention", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/seat", json!({"with": "bob", "owner": "alice", "agent": "agent-alice"}));
    org.control("/__control/seat", json!({"with": "bob", "owner": "alice", "agent": "agent-late", "state": "requested"}));
    desk.until("both seats", |people| people.person(&bob).unwrap().chat.is_some_and(|chat| chat.seats.len() == 2));
    for text in ["@Agent-Alice, have a look at @agent-late", "agent-alice was right", "@carol is not here"] {
        desk.people.send(&bob, text, Vec::new());
    }
    desk.until("all three", |people| rows(people, &bob).len() == 4 && rows(people, &bob).iter().all(|row| !row.pending));
    let state = org.control_json("/__control/state", json!({}));
    let sent = state["rooms"]["room_alice_bob"]["messages"].as_array().unwrap();
    let addressed: Vec<_> = sent[1..].iter().map(|row| row["mentions"].clone()).collect();
    assert_eq!(addressed, [json!(["@agent-alice"]), json!([]), json!([])]);
}

#[test]
fn two_organizations_with_the_same_people_never_mix() {
    let (alpha, beta) = (org("people-alpha", &[]), org("people-beta", &["--org", "org-beta"]));
    say(&alpha, "bob", "alpha words");
    say(&beta, "bob", "beta words");
    say(&beta, "bob", "more beta words");
    let mut desk = Desk::new(&alpha.dir.join("people"));
    desk.join(connection(&alpha, "org-alpha"));
    desk.join(connection(&beta, "org-beta"));
    let (here, there) = (desk.chat_in("org-alpha", "bob"), desk.chat_in("org-beta", "bob"));
    desk.until("both lists", |people| people.chats().len() == 2);
    desk.people.open(&here);
    desk.people.open(&there);
    desk.until("both chats", |people| words(people, &here).len() == 1 && words(people, &there).len() == 2);
    let unread = |people: &clarp_engine::people::People, chat| people.chats().iter().find(|row| row.chat == chat).unwrap().unread;
    assert_eq!((unread(&desk.people, here.clone()), unread(&desk.people, there.clone())), (1, 2));

    desk.people.seen(&here);
    desk.people.send(&there, "only for beta", Vec::new());
    desk.until("sent", |people| rows(people, &there).last().is_some_and(|row| !row.pending) && words(people, &there).len() == 3);
    assert_eq!(unread(&desk.people, there.clone()), 0, "whoever answers has read it");
    assert_eq!(words(&desk.people, &here), ["alpha words"]);
    assert_eq!((on_server(&alpha, "bob").len(), on_server(&beta, "bob").len()), (1, 3));
    for (org, word) in [(&alpha, "beta"), (&beta, "alpha")] {
        let log = org.log().iter().map(ToString::to_string).collect::<String>();
        assert!(!log.contains(word), "one organization heard of the other");
    }

    // Leaving one takes what was kept of it, and nothing of the other.
    let folder = desk.folder.clone();
    let key: OrgKey = connection(&beta, "org-beta").key();
    desk.leave(&key);
    assert_eq!(desk.people.chats().len(), 1);
    assert!(desk.people.conversation(&there).is_none());
    desk.close();
    let kept = everything_in(&folder);
    assert!(kept.contains("alpha words") && !kept.contains("beta"), "{kept}");
}

#[test]
fn a_chat_that_is_closed_leaves_nothing_on_this_computer() {
    let org = org("people-closed", &[]);
    say(&org, "bob", "marker word");
    say(&org, "carol", "stays here");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.open("carol");
    desk.people.send(&bob, "marker answer", Vec::new());
    desk.until("sent", |people| words(people, &bob).len() == 2);
    org.control("/__control/close", json!({"with": "bob"}));
    desk.until("it is gone", |people| people.chats().len() == 1);
    assert!(words(&desk.people, &bob).is_empty());
    let folder = desk.folder.clone();
    desk.close();
    let kept = everything_in(&folder);
    assert!(kept.contains("stays here") && !kept.contains("marker"));
}

#[test]
fn somebody_who_left_can_still_be_read_and_not_written_to() {
    let org = org("people-left", &[]);
    say(&org, "bob", "Goodbye");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/leave", json!({"user": "bob"}));
    desk.until("the chat says so", |people| people.person(&bob).unwrap().chat.is_some_and(|chat| !chat.writable));
    assert!(!desk.people.send(&bob, "Are you there?", Vec::new()), "the text stays with the person");
    assert_eq!(words(&desk.people, &bob), ["Goodbye"]);
}

/// A command can name anybody. A chat with somebody the organization does not
/// have takes no words.
#[test]
fn nobody_writes_to_somebody_who_is_not_there() {
    let org = org("people-nobody", &[]);
    let mut desk = Desk::at(&org);
    let nobody = desk.open("nobody");
    desk.until("the organization says so", |people| people.person(&nobody).unwrap().member.is_some_and(|member| !member.active));
    assert!(!desk.people.person(&nobody).unwrap().writable);
    assert!(!desk.people.send(&nobody, "Are you there?", Vec::new()), "the text stays with the person");
    assert!(desk.people.chats().is_empty() && org.requests("POST", "/v1/dms").is_empty());
}

#[test]
fn a_new_name_is_shown_everywhere_also_beside_old_words() {
    let org = org("people-rename", &[]);
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/profile", json!({"user": "bob", "display_name": "bob b.", "bio": "On leave"}));
    desk.until("the new name", |people| people.chats()[0].name == "bob b.");
    desk.until("and who they are", |people| people.person(&bob).unwrap().member.is_some_and(|member| member.bio == "On leave"));
    assert_eq!(rows(&desk.people, &bob)[0].sender_name, "bob b.");
}

#[test]
fn saved_chats_are_there_without_a_server_and_nobody_else_can_read_the_files() {
    let org = org("people-saved", &[]);
    say(&org, "bob", "Shall we ship on Friday?");
    let mut desk = Desk::at(&org);
    desk.open("bob");
    let folder = desk.folder.clone();
    desk.close();
    org.control("/__control/offline", json!({}));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let account = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
        assert_eq!(std::fs::metadata(&account).unwrap().permissions().mode() & 0o777, 0o700);
        for file in std::fs::read_dir(account).unwrap() {
            assert_eq!(file.unwrap().metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    let mut desk = Desk::new(&folder);
    // The access ran out while the app was closed: there is no client either.
    desk.join(clarp_core::org_client::OrgConnection { access_token: String::new(), ..connection(&org, "org-alpha") });
    let bob = desk.chat("bob");
    desk.until("the list", |people| people.chats().len() == 1);
    desk.people.open(&bob);
    desk.until("the rows", |people| words(people, &bob) == ["Shall we ship on Friday?"]);
    assert_eq!(desk.people.organizations()[0].link, Link::SignedOut);
    assert_eq!(desk.people.person(&bob).unwrap().name, "bob");
}

#[test]
fn a_server_from_before_this_is_asked_for_none_of_it() {
    let org = org("people-old", &["--old"]);
    let mut desk = Desk::at(&org);
    desk.until("what it can do", |people| people.organizations()[0].link == Link::Outdated);
    desk.settle(Duration::from_millis(300));
    for path in ["/v1/dms", "/v1/me/devices", "/v1/members"] {
        assert!(answered(&org, "GET", path).is_empty(), "{path}");
    }
    let bob = desk.chat("bob");
    assert!(!desk.people.send(&bob, "Hello", Vec::new()));
}

#[test]
fn saved_chats_show_while_the_sign_in_is_looked_for_and_what_is_written_waits() {
    let org = org("people-soon", &[]);
    say(&org, "bob", "Are you there?");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    let folder = desk.folder.clone();
    desk.close();
    let before = org.requests("GET", "/v1/peers/self/card").len();

    let mut desk = Desk::new(&folder);
    desk.looking = true;
    desk.join(connection(&org, "org-alpha"));
    desk.people.open(&bob);
    desk.until("the saved rows", |people| words(people, &bob) == ["Are you there?"]);
    assert_eq!(desk.people.organizations()[0].link, Link::Connecting, "nobody has to sign in again");
    assert!(desk.people.send(&bob, "Yes", Vec::new()));
    desk.settle(Duration::from_millis(200));
    assert!(rows(&desk.people, &bob)[1].pending && !rows(&desk.people, &bob)[1].delivery_failed);
    assert_eq!(org.requests("GET", "/v1/peers/self/card").len(), before, "nobody was asked");

    desk.looking = false;
    desk.tell();
    desk.until("it is there", |people| !rows(people, &bob)[1].pending);
    assert_eq!(on_server(&org, "bob"), ["Are you there?", "Yes"]);
    // It is looked for once more, and the session it has stays.
    desk.looking = true;
    desk.tell();
    assert_eq!(desk.people.organizations()[0].link, Link::Connected);
}
