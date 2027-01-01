//! Teammates' and agents' chats in one list: the order, what a scope or a
//! search leaves, what is counted, and what a teammate's row says.

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::{Call, OrgKey, parse_call};
use clarp_engine::people::{Called, OnTheLine, PersonRow};
use clarp_presenter::people::{Kept, Place, PutOff, counts, in_scope, line, matches, merge};
use serde_json::{Value, json};

fn at(at_ms: i64) -> Place {
    Place { pinned: false, snoozed: false, at_ms }
}

fn pinned(at_ms: i64) -> Place {
    Place { pinned: true, ..at(at_ms) }
}

fn put_off(at_ms: i64) -> Place {
    Place { snoozed: true, ..at(at_ms) }
}

fn person(name: &str) -> PersonRow {
    PersonRow {
        chat: ChatKey::Teammate {
            org: OrgKey::new("org-alpha", "http://127.0.0.1:0"),
            user: UserId::new(name).unwrap(),
        },
        name: name.into(),
        organization: "org-alpha".into(),
        color: None,
        preview: "See you at nine".into(),
        own: false,
        agent: None,
        at_ms: 1_000,
        unread: 0,
        failed: false,
        waiting: false,
        muted: false,
        active: true,
        now: OnTheLine::Nobody,
        called: None,
    }
}

// ---- the order

#[test]
fn the_newest_chat_is_first_whoever_it_is_with() {
    let agents = vec![(at(50), "agent-alice"), (at(20), "agent-bob")];
    let people = vec![(at(60), "bob"), (at(30), "carol"), (at(10), "dave")];
    assert_eq!(merge(agents, people), ["bob", "agent-alice", "carol", "agent-bob", "dave"]);
}

#[test]
fn pinned_chats_come_first_and_those_put_off_last() {
    let agents = vec![(pinned(10), "pinned agent"), (at(90), "agent"), (put_off(95), "agent put off")];
    let people = vec![(at(80), "bob"), (put_off(99), "dave put off"), (pinned(20), "pinned carol")];
    assert_eq!(
        merge(agents, people),
        ["pinned carol", "pinned agent", "agent", "bob", "dave put off", "agent put off"]
    );
}

#[test]
fn a_pinned_chat_that_is_put_off_leads_those_put_off() {
    let both = Place { pinned: true, ..put_off(1) };
    let agents = vec![(put_off(90), "agent put off")];
    assert_eq!(merge(agents, vec![(both, "bob"), (at(2), "carol")]), ["carol", "bob", "agent put off"]);
}

/// Agents keep the order they have among themselves: a chat just written to
/// stands on top before its Host has said that anything happened there.
#[test]
fn teammates_never_change_the_order_of_the_agents() {
    let agents = vec![(at(5), "just written to"), (at(70), "newest"), (at(40), "older")];
    assert_eq!(
        merge(agents.clone(), vec![(at(60), "bob")]),
        ["just written to", "newest", "bob", "older"],
        "bob is older than what stands below the agent just written to"
    );
    assert_eq!(merge(agents, vec![(at(80), "bob")])[0], "bob");
}

#[test]
fn an_agents_helpers_stay_under_it() {
    let agents = vec![(at(50), vec!["agent-alice", "helper"]), (at(20), vec!["agent-bob"])];
    let people = vec![(at(45), vec!["bob"])];
    assert_eq!(merge(agents, people).concat(), ["agent-alice", "helper", "bob", "agent-bob"]);
}

#[test]
fn either_kind_can_be_alone() {
    assert_eq!(merge(vec![], vec![(at(1), "carol"), (at(2), "bob")]), ["bob", "carol"]);
    assert_eq!(merge(vec![(at(1), "a"), (at(2), "b")], vec![]), ["a", "b"]);
}

// ---- what is shown

#[test]
fn every_scope_says_whether_a_teammate_belongs_in_it() {
    let read = person("bob");
    let unread = PersonRow { unread: 2, ..person("bob") };
    let refused = PersonRow { failed: true, ..person("bob") };
    for (scope, row, snoozed, shown) in [
        ("all", &read, false, true),
        ("all", &read, true, true),
        ("", &read, false, true),
        ("unread", &unread, false, true),
        ("unread", &read, false, false),
        // As with an agent, a chat that is put off is not unread.
        ("unread", &unread, true, false),
        ("watch", &unread, false, false),
        ("working", &unread, false, false),
        ("needs-you", &unread, false, true),
        ("needs-you", &refused, false, true),
        ("needs-you", &read, false, false),
        ("needs-you", &unread, true, false),
        ("done", &read, false, true),
        ("done", &unread, false, false),
        ("done", &read, true, false),
        ("snoozed", &read, true, true),
        ("snoozed", &unread, false, false),
    ] {
        assert_eq!(in_scope(scope, row, snoozed), shown, "{scope}, unread {}, put off {snoozed}", row.unread);
    }
}

#[test]
fn a_search_finds_a_teammate_by_name_organization_and_last_message() {
    let row = PersonRow { name: "Bob Østby".into(), ..person("bob") };
    for query in ["", "  ", "bob", "ØSTBY", "østby", " org-ALPHA ", "at nine"] {
        assert!(matches(query, &row), "{query:?}");
    }
    assert!(!matches("carol", &row));
}

#[test]
fn unread_and_put_off_chats_are_counted_as_chats() {
    let rows = [
        PersonRow { unread: 3, ..person("bob") },
        PersonRow { unread: 1, ..person("carol") },
        PersonRow { failed: true, ..person("dave") },
        person("erin"),
    ];
    let count = counts(rows.iter().map(|row| (row, row.name == "carol")));
    assert_eq!((count.unread, count.needs_you, count.snoozed), (1, 2, 1));
}

// ---- what is kept on this computer

#[test]
fn a_chat_put_off_until_the_next_message_wakes_with_it() {
    let until_next = PutOff { until: 0, seq: 7 };
    assert!(until_next.holds(7, 1_000));
    assert!(!until_next.holds(8, 1_000));
    let until_later = PutOff { until: 2_000, seq: 7 };
    assert!(until_later.holds(9, 1_999), "new messages do not wake a chat that was put off until a time");
    assert!(!until_later.holds(7, 2_000));
}

#[test]
fn what_is_kept_for_a_chat_says_nobodys_name() {
    let bob = ChatKey::Teammate { org: OrgKey::new("org-alpha", "http://127.0.0.1:0"), user: UserId::new("bob").unwrap() };
    let same_name_elsewhere = ChatKey::Teammate { org: OrgKey::new("org-beta", "http://127.0.0.1:0"), user: UserId::new("bob").unwrap() };
    let mut kept = Kept::default();
    kept.pin(&bob, true);
    kept.put_off(&bob, Some(PutOff { until: 0, seq: 7 }));
    assert!(kept.pinned(&bob) && !kept.pinned(&same_name_elsewhere));
    assert!(kept.put_off_until(&bob, 7, 1).is_some() && kept.put_off_until(&same_name_elsewhere, 7, 1).is_none());

    let saved = kept.save();
    let text = saved.to_string();
    assert!(!text.contains("bob") && !text.contains("org-alpha") && !text.contains("127.0.0.1"), "{text}");
    let mut read = Kept::read(Some(&saved));
    assert!(read.pinned(&bob));
    assert_eq!(read.put_off_until(&bob, 7, 1), Some(PutOff { until: 0, seq: 7 }));

    assert!(!read.wake(&bob, 7, 1), "it still holds");
    assert!(read.puts_off());
    assert!(read.wake(&bob, 8, 1), "it is over, and is no longer kept");
    assert!(read.put_off_until(&bob, 7, 1).is_none() && !read.puts_off());
    read.pin(&bob, false);
    assert_eq!(read.save(), serde_json::json!({}));
    assert_eq!(Kept::read(None).save(), serde_json::json!({}));
}

#[test]
fn what_is_kept_goes_with_the_organization() {
    let of = |org: &str| ChatKey::Teammate { org: OrgKey::new(org, "http://127.0.0.1:0"), user: UserId::new("bob").unwrap() };
    let mut kept = Kept::default();
    kept.pin(&of("org-alpha"), true);
    kept.pin(&of("org-beta"), true);
    assert!(kept.forget(&OrgKey::new("org-alpha", "http://127.0.0.1:0")));
    assert!(!kept.pinned(&of("org-alpha")) && kept.pinned(&of("org-beta")));
    assert!(!kept.forget(&OrgKey::new("org-alpha", "http://127.0.0.1:0")), "nothing was left");
}

/// Ctrl+R and the search list the chat one was in last first.
#[test]
fn when_a_chat_was_opened_is_kept_without_saying_whose_it_is() {
    let of = |org: &str| ChatKey::Teammate { org: OrgKey::new(org, "http://127.0.0.1:0"), user: UserId::new("bob").unwrap() };
    let mut kept = Kept::default();
    assert_eq!(kept.visited(&of("org-alpha")), 0, "never");
    kept.visit(&of("org-alpha"), 5_000);
    kept.visit(&of("org-alpha"), 7_000);
    assert_eq!(kept.visited(&of("org-alpha")), 7_000);
    assert_eq!(kept.visited(&of("org-beta")), 0, "somebody else has the same ID there");

    let saved = kept.save();
    let text = saved.to_string();
    assert!(!text.contains("bob") && !text.contains("org-alpha"), "{text}");
    let mut read = Kept::read(Some(&saved));
    assert_eq!(read.visited(&of("org-alpha")), 7_000);
    read.pin(&of("org-alpha"), true);
    read.pin(&of("org-alpha"), false);
    assert_eq!(read.visited(&of("org-alpha")), 7_000, "a pin that ends takes nothing else with it");
    assert!(read.forget(&OrgKey::new("org-alpha", "http://127.0.0.1:0")));
    assert_eq!(read.visited(&of("org-alpha")), 0);
}

/// An agent's pin and snooze belong to its Host's chat and are kept there.
#[test]
fn nothing_is_kept_here_for_an_agent() {
    let agent = ChatKey::Agent(clarp_core::chat_key::Session::new("agent-alice"));
    let mut kept = Kept::default();
    kept.pin(&agent, true);
    kept.put_off(&agent, Some(PutOff { until: 0, seq: 1 }));
    assert!(!kept.pinned(&agent));
    assert_eq!(kept.save(), serde_json::json!({}));
}

// ---- what a row says

#[test]
fn a_row_says_who_said_the_last_thing() {
    assert_eq!(line(&person("bob")).preview, "See you at nine");
    assert_eq!(line(&PersonRow { own: true, ..person("bob") }).preview, "You: See you at nine");
    let agent = PersonRow { agent: Some("bob's agent \"agent-bob\"".into()), ..person("bob") };
    assert_eq!(line(&agent).preview, "bob's agent \"agent-bob\": See you at nine");
    let lines = PersonRow { preview: "one\n\n  two".into(), ..person("bob") };
    assert_eq!(line(&lines).preview, "one two");
    let marked = PersonRow { preview: "## Plan\nHere it is: **Count plan**, in [the notes](https://org.example.test)".into(), ..person("bob") };
    assert_eq!(line(&marked).preview, "Plan Here it is: Count plan, in the notes", "as an agent's line reads");
    let call = PersonRow { preview: String::new(), own: true, ..person("bob") };
    assert_eq!(line(&call).preview, "", "nothing was said yet");
}

/// The sign is in the list too, wherever the call itself is.
/// What `more` says of a call between alice, who is at this computer, and bob.
fn called(mine: bool, more: Value) -> Option<Called> {
    let (from, to) = if mine { ("usr_alice", "usr_bob") } else { ("usr_bob", "usr_alice") };
    let mut call = json!({
        "call_id": "call_1", "room_id": "room_alice_bob", "media": "audio", "state": "missed", "caller_user_id": from, "callee_user_id": to,
        "created_at": 2_000, "expires_at": 47_000, "ended_at": 47_000, "revision": 2, "transcript_state": "off",
    });
    call.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    let call: Call = parse_call(json!({"call": call}).as_object().unwrap()).unwrap();
    Some(Called { call, mine })
}

/// Somebody called after the last message, or nobody ever wrote: the call is
/// what happened last.
#[test]
fn a_row_says_that_somebody_called() {
    let said = |mine, more| line(&PersonRow { called: called(mine, more), ..person("bob") }).preview;
    assert_eq!(said(false, json!({})), "Missed call");
    assert_eq!(said(false, json!({"media": "video"})), "Missed video call");
    assert_eq!(said(true, json!({})), "Audio call, no answer");
    assert_eq!(said(true, json!({"state": "declined"})), "Audio call, declined");
    assert_eq!(said(true, json!({"state": "ended", "active_at": 3_000, "ended_at": 303_000})), "Audio call, 5 min");
    // Nobody wrote it, whoever wrote last, and it is not the person's own words.
    let row = PersonRow { called: called(false, json!({})), own: true, agent: Some("bob's agent \"agent-bob\"".into()), ..person("bob") };
    assert_eq!(line(&row).preview, "Missed call");
    // What goes on now is said first.
    assert_eq!(line(&PersonRow { now: OnTheLine::Rings, ..row }).preview, "Calling you…");
    let empty = PersonRow { preview: String::new(), called: called(false, json!({})), ..person("bob") };
    assert_eq!(line(&empty).preview, "Missed call", "a chat with nothing but a call");
}

#[test]
fn a_row_says_that_one_talks_with_them_and_that_it_is_written_down() {
    let row = |now| line(&PersonRow { now, ..person("bob") });
    assert_eq!((row(OnTheLine::Rings).preview.as_str(), row(OnTheLine::Rings).warning.as_str()), ("Calling you…", ""));
    assert_eq!(row(OnTheLine::IsCalled).preview, "Ringing…");
    assert_eq!((row(OnTheLine::Talks).preview.as_str(), row(OnTheLine::Talks).warning.as_str()), ("In a call with you", ""));
    let written = row(OnTheLine::IsTranscribed);
    assert_eq!((written.preview.as_str(), written.warning.as_str()), ("In a call with you", "Transcribing"));
    let refused = line(&PersonRow { now: OnTheLine::IsTranscribed, failed: true, ..person("bob") });
    assert_eq!(refused.warning, "Transcribing", "the sign comes before everything else");
}

#[test]
fn a_row_tells_a_screen_reader_that_it_is_a_teammate_and_where() {
    assert_eq!(line(&person("alice")).label, "alice, teammate, org-alpha");
}

#[test]
fn a_message_that_was_refused_is_said_in_the_row() {
    assert_eq!(line(&person("bob")).warning, "");
    assert_eq!(line(&PersonRow { failed: true, ..person("bob") }).warning, "Message not sent");
}
