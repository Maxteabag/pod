//! A chat with a teammate as the rows of an ordinary conversation: what the
//! organization has, and what this person wrote that is still on its way.

use clarp_core::chat_key::UserId;
use clarp_core::conversation::{ListOp, Role, Signal};
use clarp_core::org_client::{DirectFrom, DirectMessage, DirectPage, RoomId};
use clarp_core::people::{Outgoing, Talk};
use clarp_core::protocol::Message;

const THEN: i64 = 1_767_225_600_000;

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

fn said(seq: i64, from: &str, body: &str) -> DirectMessage {
    DirectMessage {
        id: format!("msg_{seq}"),
        seq,
        from: user(from),
        from_name: from.into(),
        agent: None,
        written_by: None,
        body: body.into(),
        reply_to: None,
        artifacts: Vec::new(),
        ts_ms: THEN + seq * 60_000,
        room: RoomId::new("room_alice_bob").unwrap(),
    }
}

fn page(messages: impl IntoIterator<Item = DirectMessage>, more: bool) -> DirectPage {
    DirectPage { messages: messages.into_iter().collect(), more }
}

fn wrote(client_id: &str, text: &str) -> Outgoing {
    Outgoing { client_id: client_id.into(), text: text.into(), at_ms: THEN + 3_600_000, ..Outgoing::default() }
}

/// alice's chat with bob.
fn talk() -> Talk {
    Talk::new(user("alice"))
}

/// Who, what and whether it is on its way, for each row.
fn rows(talk: &Talk) -> Vec<(String, String, bool)> {
    talk.conversation().rows().iter().map(|m| (m.id.clone(), m.display_text.clone(), m.pending)).collect()
}

fn row(id: &str, text: &str, pending: bool) -> (String, String, bool) {
    (id.into(), text.into(), pending)
}

fn ids(talk: &Talk) -> Vec<&str> {
    talk.conversation().rows().iter().map(|m| m.id.as_str()).collect()
}

/// Whether anything but one row's own values changed: what a list draws
/// again or scrolls for.
fn moved(ops: &[ListOp<Message, Role, Signal>]) -> bool {
    ops.iter().any(|op| !matches!(op, ListOp::Update { .. } | ListOp::Signal(_)))
}

#[test]
fn each_persons_words_stand_on_their_side() {
    let mut talk = talk();
    assert_eq!(talk.next(), DirectFrom::Newest);
    talk.take(DirectFrom::Newest, page([said(1, "bob", "Shall we ship?"), said(2, "alice", "Yes")], false));
    let [theirs, mine] = talk.conversation().rows() else { panic!() };
    assert_eq!((theirs.role.as_str(), theirs.sender_name.as_str()), ("assistant", "bob"));
    assert_eq!((mine.role.as_str(), mine.sender_name.as_str()), ("user", ""));
    assert_eq!((theirs.timestamp.as_str(), theirs.revision), ("2026-01-01T00:01:00.000Z", 1));
    assert!(!talk.conversation().has_more());
    assert_eq!(talk.next(), DirectFrom::After(2));
    assert_eq!(talk.last_seq(), 2);
}

#[test]
fn an_agent_is_marked_as_somebodys_and_never_as_a_person() {
    let mut talk = talk();
    let by_agent = |seq, owner: &str, agent: &str| DirectMessage { agent: Some(agent.into()), ..said(seq, owner, "Green") };
    talk.take(DirectFrom::Newest, page([said(1, "bob", "Hi")], false));
    assert!(!talk.several_speakers());
    talk.take(DirectFrom::After(1), page([by_agent(2, "bob", "agent-bob"), by_agent(3, "alice", "agent-alice")], false));
    let names: Vec<_> = talk.conversation().rows().iter().map(|m| (m.role.as_str(), m.sender_name.as_str())).collect();
    assert_eq!(names, [
        ("assistant", "bob"),
        ("assistant", "bob’s agent “agent-bob”"),
        ("assistant", "alice’s agent “agent-alice”"),
    ], "one's own agent is not oneself");
    assert!(talk.several_speakers());
}

/// They stay that person's words, and nobody takes them for written by hand.
#[test]
fn what_an_agent_wrote_in_a_persons_name_says_so() {
    let mut talk = talk();
    let written = |seq, from: &str, agent: &str| DirectMessage { written_by: Some(agent.into()), ..said(seq, from, "On my way") };
    talk.take(DirectFrom::Newest, page([written(1, "bob", "agent-bob"), written(2, "alice", "agent-alice")], false));
    let names: Vec<_> = talk.conversation().rows().iter().map(|m| (m.role.as_str(), m.sender_name.as_str())).collect();
    assert_eq!(names, [("assistant", "“agent-bob” wrote this in bob’s name"), ("user", "“agent-alice” wrote this in your name")]);
    assert!(talk.several_speakers(), "so each row says who wrote it");
}

#[test]
fn a_persons_words_are_shown_as_they_were_written() {
    let text = "<speak>not a tag</speak> [[clarp:x]] `a < b`\n\n  two spaces";
    let mut talk = talk();
    talk.take(DirectFrom::Newest, page([said(1, "bob", text)], false));
    assert_eq!(talk.conversation().rows()[0].display_text, text);
}

#[test]
fn older_pages_go_above_and_the_newest_page_leaves_no_hole() {
    let mut talk = talk();
    talk.take(DirectFrom::Newest, page([said(5, "bob", "five"), said(6, "bob", "six")], true));
    assert_eq!(talk.older(), Some(DirectFrom::Before(5)));
    talk.take(DirectFrom::Before(5), page([said(3, "bob", "three"), said(4, "bob", "four")], false));
    assert_eq!(ids(&talk), ["msg_3", "msg_4", "msg_5", "msg_6"]);
    assert_eq!(talk.older(), None);

    // Away for long: the newest page begins after what is held here.
    talk.take(DirectFrom::Newest, page([said(40, "bob", "forty")], true));
    assert_eq!(ids(&talk), ["msg_40"], "nothing is shown as if it followed");
    assert_eq!(talk.older(), Some(DirectFrom::Before(40)));
}

#[test]
fn more_than_a_page_of_news_is_read_from_the_newest_again() {
    let mut talk = talk();
    talk.take(DirectFrom::Newest, page([said(1, "bob", "one")], false));
    assert!(!talk.take(DirectFrom::After(1), page([said(2, "bob", "two"), said(3, "bob", "three")], false)));
    assert!(talk.take(DirectFrom::After(3), page([said(4, "bob", "four")], true)), "there is more: read again");
    assert_eq!(talk.next(), DirectFrom::Newest);
}

#[test]
fn what_is_written_becomes_the_organizations_message_in_its_place() {
    let mut talk = talk();
    talk.take(DirectFrom::Newest, page([said(1, "bob", "Hi")], false));
    talk.write(&wrote("c1", "Hello"));
    assert_eq!(rows(&talk), [row("msg_1", "Hi", false), row("u-c1", "Hello", true)]);

    talk.take_ops();
    talk.sending("c1");
    talk.sent("c1", said(2, "alice", "Hello"));
    assert_eq!(rows(&talk), [row("msg_1", "Hi", false), row("u-c1", "Hello", false)]);
    assert!(!moved(&talk.take_ops()), "the row stays where it is");

    // Read again, it is the same row.
    talk.take(DirectFrom::After(1), page([said(2, "alice", "Hello"), said(3, "bob", "How are you?")], false));
    assert_eq!(ids(&talk), ["msg_1", "u-c1", "msg_3"]);
    assert_eq!(talk.last_seq(), 3);
}

#[test]
fn news_that_overtakes_the_answer_shows_nothing_twice() {
    let mut talk = talk();
    talk.write(&wrote("c1", "Hello"));
    talk.sending("c1");
    // The organization's notice was faster than the answer to the message.
    talk.take(DirectFrom::Newest, page([said(1, "alice", "Hello")], false));
    assert_eq!(rows(&talk), [row("u-c1", "Hello", true)]);
    talk.sent("c1", said(1, "alice", "Hello"));
    assert_eq!(rows(&talk), [row("u-c1", "Hello", false)]);
    assert_eq!(talk.last_seq(), 1);

    // What the other person writes does not wait for it.
    talk.write(&wrote("c2", "And you?"));
    talk.sending("c2");
    talk.take(DirectFrom::After(1), page([said(2, "bob", "Good")], false));
    assert_eq!(rows(&talk), [row("u-c1", "Hello", false), row("msg_2", "Good", false), row("u-c2", "And you?", true)]);
}

#[test]
fn an_answer_that_was_lost_is_found_again_by_sending_once_more() {
    let mut talk = talk();
    talk.write(&wrote("c1", "Hello"));
    talk.sending("c1");
    // The connection broke before the answer: nobody knows whether it arrived.
    // The organization has a message of alice's that may be this one.
    talk.take(DirectFrom::Newest, page([said(1, "alice", "Hello"), said(2, "bob", "Hi")], false));
    assert_eq!(rows(&talk), [row("msg_2", "Hi", false), row("u-c1", "Hello", true)], "bob's words do not wait for that");
    assert_eq!(talk.next(), DirectFrom::After(2));

    // The app is closed and opened, and it is still not clear.
    let mut talk = Talk::restore(user("alice"), &talk.saved()).unwrap();
    talk.write(&Outgoing { tried: true, ..wrote("c1", "Hello") });
    assert_eq!(rows(&talk), [row("msg_2", "Hi", false), row("u-c1", "Hello", true)]);
    talk.sent("c1", said(1, "alice", "Hello"));
    assert_eq!(rows(&talk), [row("u-c1", "Hello", false), row("msg_2", "Hi", false)], "one message, in its place");
}

#[test]
fn a_message_that_was_not_the_one_on_its_way_is_shown_when_that_is_clear() {
    let mut talk = talk();
    talk.write(&wrote("c1", "Hello"));
    talk.sending("c1");
    talk.take(DirectFrom::Newest, page([said(1, "alice", "From my phone"), said(2, "bob", "Hi")], false));
    assert_eq!(ids(&talk), ["msg_2", "u-c1"]);
    talk.failed("c1", "No.");
    assert_eq!(ids(&talk), ["msg_1", "msg_2", "u-c1"]);
}

/// What was refused is no message there, also where the app was closed since.
#[test]
fn a_refused_message_hides_nothing_that_ones_other_device_says() {
    let mut talk = talk();
    talk.take(DirectFrom::Newest, page([said(1, "bob", "Hi")], false));
    talk.write(&Outgoing { tried: true, failure: Some("Too long.".into()), ..wrote("c1", "Hello") });
    talk.take(DirectFrom::After(1), page([said(2, "alice", "From my phone")], false));
    assert_eq!(ids(&talk), ["msg_1", "msg_2", "u-c1"]);
    assert_eq!(talk.drop_failed("u-c1").as_deref(), Some("c1"));
    talk.take(DirectFrom::After(2), page([said(3, "alice", "And again")], false));
    assert_eq!(ids(&talk), ["msg_1", "msg_2", "msg_3"]);
}

/// The answer came while the chat was closed. Then nobody waits for it here,
/// and what may have been that message is shown.
#[test]
fn what_was_unclear_is_shown_once_nothing_is_on_its_way() {
    let mut before = talk();
    before.write(&wrote("c1", "Hello"));
    before.sending("c1");
    before.take(DirectFrom::Newest, page([said(1, "alice", "Hello"), said(2, "bob", "Hi")], false));
    assert_eq!(ids(&before), ["msg_2", "u-c1"]);

    let mut waits = Talk::restore(user("alice"), &before.saved()).unwrap();
    waits.write(&Outgoing { tried: true, ..wrote("c1", "Hello") });
    waits.settle();
    assert_eq!(ids(&waits), ["msg_2", "u-c1"], "it may still be this one");

    let mut settled = Talk::restore(user("alice"), &before.saved()).unwrap();
    settled.settle();
    assert_eq!(rows(&settled), [row("msg_1", "Hello", false), row("msg_2", "Hi", false)]);
}

#[test]
fn a_message_sent_before_the_chat_was_read_skips_nothing() {
    let mut talk = talk();
    talk.write(&wrote("c1", "Hello"));
    talk.sending("c1");
    talk.sent("c1", said(7, "alice", "Hello"));
    assert_eq!(rows(&talk), [row("u-c1", "Hello", false)]);
    assert_eq!(talk.next(), DirectFrom::Newest, "six messages before it are not read yet");
    talk.take(DirectFrom::Newest, page([said(6, "bob", "Hi"), said(7, "alice", "Hello")], true));
    assert_eq!(ids(&talk), ["msg_6", "u-c1"]);
    assert_eq!(talk.older(), Some(DirectFrom::Before(6)));
}

#[test]
fn a_message_from_ones_other_device_is_ones_own() {
    let mut talk = talk();
    talk.take(DirectFrom::Newest, page([said(1, "alice", "From my phone")], false));
    assert_eq!(talk.conversation().rows()[0].role, "user");
    assert_eq!(rows(&talk), [row("msg_1", "From my phone", false)]);
}

#[test]
fn a_refused_message_says_why_and_can_be_sent_again() {
    let mut talk = talk();
    talk.write(&wrote("c1", "Hello"));
    talk.sending("c1");
    talk.failed("c1", "bob has left the organization.");
    let failed = &talk.conversation().rows()[0];
    assert!(failed.delivery_failed && !failed.pending);
    assert_eq!(failed.delivery_error, "bob has left the organization.");
    assert_eq!(talk.again("u-c1").as_deref(), Some("c1"));
    assert!(talk.conversation().rows()[0].pending);
    assert_eq!(talk.again("msg_9"), None);
    assert!(talk.drop_failed("u-c1").is_none(), "only one that failed can be taken away");
    talk.failed("c1", "No.");
    assert_eq!(talk.drop_failed("u-c1").as_deref(), Some("c1"));
    assert!(talk.conversation().is_empty());
}

#[test]
fn a_saved_chat_opens_as_it_was_with_what_was_not_sent() {
    let mut before = talk();
    before.take(DirectFrom::Newest, page([said(4, "bob", "four"), said(5, "bob", "five")], true));
    before.write(&wrote("c1", "Sent"));
    before.sending("c1");
    before.sent("c1", said(6, "alice", "Sent"));
    before.write(&wrote("c2", "Not sent"));
    let saved = before.saved();
    let text = serde_json::to_string(&saved).unwrap();
    assert!(!text.contains("Not sent"), "the outbox has that, once");

    let mut after = Talk::restore(user("alice"), &serde_json::from_str(&text).unwrap()).unwrap();
    after.write(&Outgoing { failure: Some("No.".into()), ..wrote("c2", "Not sent") });
    assert_eq!(ids(&after), ["msg_4", "msg_5", "u-c1", "u-c2"]);
    assert!(after.conversation().rows()[3].delivery_failed);
    assert_eq!(after.next(), DirectFrom::After(6));
    assert_eq!(after.older(), Some(DirectFrom::Before(4)));
    after.take(DirectFrom::After(6), page([said(7, "bob", "seven")], false));
    assert_eq!(ids(&after), ["msg_4", "msg_5", "u-c1", "msg_7", "u-c2"]);
    assert!(Talk::restore(user("alice"), &serde_json::json!({"messages": "?"})).is_none());
}

#[test]
fn a_saved_chat_keeps_its_newest_messages() {
    let mut talk = talk();
    talk.take(DirectFrom::Newest, page((1..=400).map(|seq| said(seq, "bob", "word")), false));
    let restored = Talk::restore(user("alice"), &talk.saved()).unwrap();
    assert_eq!(restored.conversation().len(), clarp_core::people::SAVED_MESSAGES);
    assert_eq!(restored.last_seq(), 400);
    assert_eq!(restored.older(), Some(DirectFrom::Before(401 - clarp_core::people::SAVED_MESSAGES as i64)), "the rest is read again");
}

#[test]
fn files_of_a_message_belong_to_its_row() {
    let mut talk = talk();
    let with_file = |seq, from: &str| DirectMessage { artifacts: vec!["art_notes".into()], ..said(seq, from, "") };
    talk.take(DirectFrom::Newest, page([with_file(1, "bob"), said(2, "bob", "See?")], false));
    assert_eq!(talk.artifacts().collect::<Vec<_>>(), [("msg_1", "art_notes")]);
    talk.write(&wrote("c1", "Mine"));
    talk.sending("c1");
    talk.sent("c1", with_file(3, "alice"));
    assert_eq!(talk.artifacts().collect::<Vec<_>>(), [("msg_1", "art_notes"), ("u-c1", "art_notes")]);
}

#[test]
fn numbers_with_holes_lose_nothing_and_show_nothing_twice() {
    // The organization counts through all of its rooms.
    let mut talk = talk();
    talk.take(DirectFrom::Newest, page([said(12, "bob", "One")], false));
    talk.write(&wrote("a", "Two"));
    talk.sending("a");
    talk.sent("a", DirectMessage { id: "msg_40".into(), ..said(40, "alice", "Two") });
    // bob wrote before that, and it is not read yet.
    assert_eq!(talk.next(), DirectFrom::After(12));
    talk.take(DirectFrom::After(12), page([said(33, "bob", "Between"), said(40, "alice", "Two"), said(71, "bob", "Three")], false));
    assert_eq!(rows(&talk), [
        row("msg_12", "One", false), row("msg_33", "Between", false), row("u-a", "Two", false), row("msg_71", "Three", false),
    ]);
    assert_eq!(talk.next(), DirectFrom::After(71));
}

#[test]
fn old_words_stand_beside_the_name_a_person_has_now() {
    let mut talk = talk();
    talk.take(DirectFrom::Newest, page([said(1, "bob", "Hi"), said(2, "alice", "Hello")], false));
    let agent = DirectMessage { agent: Some("agent-bob".into()), ..said(3, "bob", "Done") };
    talk.take(DirectFrom::After(2), page([agent], false));
    talk.take_ops();
    talk.rename(&user("bob"), "bob b.");
    let names = |talk: &Talk| talk.conversation().rows().iter().map(|row| row.sender_name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&talk), ["bob b.", "", "bob b.’s agent “agent-bob”"]);
    assert!(!moved(&talk.take_ops()), "the rows stay where they are");
    talk.take(DirectFrom::After(3), page([said(4, "bob", "Bye")], false));
    assert_eq!(names(&talk).last().unwrap(), "bob b.", "also for what was signed with the old name");
    talk.rename(&user("bob"), "bob b.");
    assert!(talk.take_ops().iter().all(|op| !matches!(op, ListOp::Update { .. })), "nothing to do the second time");
}
