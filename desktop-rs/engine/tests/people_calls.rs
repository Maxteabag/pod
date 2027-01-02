//! Calls with teammates, with the fake organization and a stage where the
//! sound and the pictures would be.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::{Duration, Instant};

use clarp_calls::fake::Stage as Media;
use clarp_calls::{Ask, Heard, Out, Picture, Them, Trouble, Whose};
use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{Call, CallState, DirectSetting, OrgConnection, Standing, TranscriptState, Turn};
use clarp_core::people::Note;
use clarp_engine::people::{CallOver, CallStage, OnTheLine, People, PeopleChange, Remote};
use common::Host;
use desk::{Desk, answered, connection, everything_in, org, say};
use serde_json::{Value, json};

/// The app with a stage for its calls. bob has written to alice before.
fn caller(org: &Host) -> (Desk, Media, ChatKey) {
    say(org, "bob", "hello");
    let (mut desk, media) = (Desk::at(org), Media::default());
    desk.people.set_calls(Some(media.begin()));
    let bob = desk.chat("bob");
    desk.until("bob can be called", |people| people.can_call(&bob) && people.person(&bob).is_some_and(|bob| bob.chat.is_some()));
    desk.changes.clear();
    (desk, media, bob)
}

fn call(org: &Host, by: &str, does: &str) -> Value {
    org.control_json("/__control/call", json!({"by": by, "does": does}))["call"].clone()
}

fn on_the_phone(org: &Host, does: &str) -> Value {
    org.control_json("/__control/call", json!({"by": "alice", "device": "dev_phone", "does": does}))["call"].clone()
}

fn later(org: &Host, ms: u64) {
    org.control("/__control/call_time", json!({"ms": ms}));
}

fn rules(org: &Host, rules: Value) {
    org.control("/__control/call_rules", rules);
}

/// The newest call as the organization has it.
fn kept(org: &Host) -> Value {
    org.control_json("/__control/state", json!({}))["calls"].as_array().and_then(|calls| calls.last().cloned()).unwrap_or_default()
}

/// What was asked about a call, of whatever call it was.
fn asked_about(org: &Host, what: &str) -> Vec<Value> {
    let about = |line: &Value| line["method"] == "POST" && line["path"].as_str().is_some_and(|path| path.starts_with("/v1/calls/") && path.ends_with(what));
    org.log().into_iter().filter(about).collect()
}

fn consent(org: &Host) -> String {
    kept(org)["people"].as_array().and_then(|people| people.iter().find(|one| one["user_id"] == "usr_alice").map(|one| one["consent"].as_str().unwrap().to_owned())).unwrap_or_default()
}

fn sign(org: &Host) -> bool {
    kept(org)["people"].as_array().is_some_and(|people| people.iter().any(|one| one["user_id"] == "usr_alice" && one["sign_shown"] == true))
}

fn stage(people: &People) -> Option<CallStage> {
    people.call().map(|call| call.stage())
}

/// The person calls bob, who hears it.
fn ring(desk: &mut Desk, video: bool) {
    let bob = desk.chat("bob");
    assert!(desk.people.start_call(&bob, video));
    desk.until("the organization has answered", |people| stage(people) != Some(CallStage::Asking));
    assert_eq!(stage(&desk.people), Some(CallStage::Ringing));
}

/// What the list of chats says about bob.
fn in_the_list(people: &People) -> OnTheLine {
    people.chats().iter().find(|row| row.name == "bob").unwrap().now
}

fn over(people: &People) -> Option<CallOver> {
    match stage(people) {
        Some(CallStage::Over(why)) => Some(why),
        _ => None,
    }
}

fn missed(desk: &Desk) -> usize {
    desk.changes.iter().filter(|change| matches!(change, PeopleChange::Missed { .. })).count()
}

/// bob has answered, and the two hear each other.
fn talk(org: &Host, desk: &mut Desk, media: &Media, video: bool) {
    ring(desk, video);
    call(org, "bob", "answer");
    enter(org, desk, media);
}

/// Both are let in.
fn enter(org: &Host, desk: &mut Desk, media: &Media) {
    media.say(Heard::In);
    call(org, "alice", "in");
    call(org, "bob", "in");
    media.say(Heard::Them(Some(Them::default())));
    desk.until("they talk", |people| stage(people) == Some(CallStage::Talking));
    desk.until("the organization knows it", |people| people.call().and_then(|call| call.call()).is_some_and(|call| call.state == CallState::Active));
}

// ---- calling somebody

#[test]
fn it_rings_there_until_somebody_answers_and_then_both_hear_each_other() {
    let org = org("call-main", &[]);
    let (mut desk, media, bob) = caller(&org);
    assert!(desk.people.start_call(&bob, false));
    assert_eq!(stage(&desk.people), Some(CallStage::Asking));
    assert_eq!(media.engines(), 1, "what carries the sound is started right away");
    desk.until("it rings at bob", |people| stage(people) == Some(CallStage::Ringing));
    assert!(matches!(&media.asked()[..], [Ask::Join { muted: false, camera: false, .. }]), "{:?}", media.asked());
    media.say(Heard::In);
    call(&org, "alice", "in");
    call(&org, "bob", "answer");
    desk.until("bob answers", |people| stage(people) == Some(CallStage::Connecting));
    assert!(desk.people.call().unwrap().since.is_none(), "nobody has talked yet");
    call(&org, "bob", "in");
    media.say(Heard::Them(Some(Them::default())));
    desk.until("they talk", |people| stage(people) == Some(CallStage::Talking));
    assert!(desk.people.call().unwrap().since.is_some());
    assert!(desk.changes.contains(&PeopleChange::Call));

    desk.people.hang_up();
    assert!(desk.people.call().is_none(), "the window waits for nobody");
    assert_eq!(media.asked().last(), Some(&Ask::Leave));
    desk.until("the organization knows that it is over", |_| kept(&org)["state"] == "ended");
    assert_eq!(kept(&org)["end_reason"], "hangup");
}

#[test]
fn somebody_new_is_called_without_a_word_before() {
    let org = org("call-new", &[]);
    let (mut desk, _media, _) = caller(&org);
    let carol = desk.chat("carol");
    desk.until("carol is somebody there", |people| people.can_call(&carol));
    assert!(desk.people.start_call(&carol, false));
    desk.until("it rings at carol", |people| stage(people) == Some(CallStage::Ringing));
    assert_eq!(kept(&org)["callee_user_id"], "usr_carol");
}

#[test]
fn a_call_whose_answer_got_lost_is_not_made_twice() {
    let org = org("call-again", &[]);
    let (mut desk, _media, bob) = caller(&org);
    org.control("/__control/fail", json!({"method": "POST", "path": "/calls", "after": true}));
    assert!(desk.people.start_call(&bob, false));
    desk.until("it rings at bob", |people| stage(people) == Some(CallStage::Ringing));
    let asked = org.requests("POST", "/v1/rooms/room_alice_bob/calls");
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0]["body"]["client_nonce"], asked[1]["body"]["client_nonce"]);
    assert_eq!(org.control_json("/__control/state", json!({}))["calls"].as_array().unwrap().len(), 1);
}

#[test]
fn giving_up_while_it_rings_stops_it_there() {
    let org = org("call-give-up", &[]);
    let (mut desk, _media, bob) = caller(&org);
    desk.people.start_call(&bob, false);
    desk.until("it rings at bob", |people| stage(people) == Some(CallStage::Ringing));
    desk.people.hang_up();
    desk.until("nobody rings any more", |_| kept(&org)["state"] == "cancelled");
}

#[test]
fn giving_up_before_the_organization_has_answered_stops_it_too() {
    let org = org("call-give-up-early", &[]);
    let (mut desk, media, bob) = caller(&org);
    org.control("/__control/hold", json!({"path": "/calls"}));
    desk.people.start_call(&bob, false);
    desk.until("the organization has it", |_| kept(&org)["state"] == "ringing");
    desk.people.hang_up();
    assert!(desk.people.call().is_none());
    org.control("/__control/release", json!({}));
    desk.until("nobody rings any more", |_| kept(&org)["state"] == "cancelled");
    assert!(!media.asked().iter().any(|ask| matches!(ask, Ask::Join { .. })), "and this computer never went in");
}

#[test]
fn how_it_ended_is_said() {
    let org = org("call-ends", &[]);
    let (mut desk, media, _) = caller(&org);
    let ring = |desk: &mut Desk| {
        desk.people.hang_up();
        ring(desk, false);
    };
    ring(&mut desk);
    call(&org, "bob", "end");
    desk.until("bob declined", |people| over(people) == Some(CallOver::Declined));
    assert_eq!(media.asked().last(), Some(&Ask::Leave), "nobody listens any more");
    ring(&mut desk);
    later(&org, 45_000);
    desk.until("nobody answered", |people| over(people) == Some(CallOver::NotAnswered));
    ring(&mut desk);
    call(&org, "bob", "answer");
    later(&org, 20_000);
    desk.until("no sound came", |people| over(people) == Some(CallOver::NotConnected));
    desk.people.hang_up();
    talk(&org, &mut desk, &media, false);
    call(&org, "bob", "end");
    desk.until("bob hung up", |people| over(people) == Some(CallOver::HungUp));
    desk.people.hang_up();
    talk(&org, &mut desk, &media, false);
    call(&org, "bob", "out");
    later(&org, 30_000);
    desk.until("bob did not come back", |people| over(people) == Some(CallOver::Lost));
    desk.people.hang_up();
    talk(&org, &mut desk, &media, false);
    call(&org, "bob", "removed");
    desk.until("bob is not in the organization any more", |people| over(people) == Some(CallOver::Removed));
    desk.people.hang_up();
    assert!(desk.people.call().is_none(), "and that is put away");
    assert!(media.is_tidy());
}

#[test]
fn why_it_did_not_begin_is_said() {
    let org = org("call-refused", &[]);
    let (mut desk, media, bob) = caller(&org);
    let refused = |desk: &mut Desk| {
        desk.people.hang_up();
        assert!(desk.people.start_call(&bob, false));
        desk.until("it did not begin", |people| over(people).is_some());
        match over(&desk.people) {
            Some(CallOver::Refused(why)) => why,
            other => panic!("{other:?}"),
        }
    };
    org.control("/__control/call", json!({"between": ["bob", "carol"], "by": "bob", "does": "start"}));
    assert_eq!(refused(&mut desk), "This person is in another call.");
    org.control("/__control/call", json!({"between": ["bob", "carol"], "by": "bob", "does": "end"}));
    org.control("/__control/call", json!({"by": "alice", "with": "carol", "device": "dev_phone", "does": "start"}));
    assert_eq!(refused(&mut desk), "You are already in a call.");
    org.control("/__control/call", json!({"by": "alice", "with": "carol", "device": "dev_phone", "does": "end"}));
    org.control("/__control/fail", json!({"method": "POST", "path": "/calls", "status": 429, "error": "too_many_calls"}));
    let before = org.requests("POST", "/v1/rooms/room_alice_bob/calls").len();
    assert_eq!(refused(&mut desk), "Wait a minute before you call again.");
    assert_eq!(org.requests("POST", "/v1/rooms/room_alice_bob/calls").len(), before + 1, "asking again would only make it worse");
    org.control("/__control/fail", json!({"method": "POST", "path": "/calls", "status": 503, "error": "calls_unavailable", "times": 9}));
    assert_eq!(refused(&mut desk), "Your organization has no calls yet.");
    org.control("/__control/mend", json!({}));
    assert!(media.asked().iter().all(|ask| *ask == Ask::Leave), "{:?}", media.asked());

    media.break_down(true);
    desk.people.hang_up();
    assert!(desk.people.start_call(&bob, false));
    assert_eq!(over(&desk.people), Some(CallOver::NoEngine));
    assert!(kept(&org)["callee_user_id"] != "usr_bob" || kept(&org)["state"] != "ringing", "nobody is rung for a call that cannot be");
}

#[test]
fn an_organization_that_cannot_be_reached_is_said() {
    let org = org("call-offline", &[]);
    let (mut desk, _media, bob) = caller(&org);
    org.control("/__control/offline", json!({}));
    desk.until("it is away", |people| people.organizations()[0].link == clarp_engine::people::Link::Offline);
    assert!(desk.people.start_call(&bob, false));
    desk.until("it did not begin", |people| matches!(over(people), Some(CallOver::Refused(_))));
}

#[test]
fn without_calls_nobody_can_be_called() {
    let org = org("call-none", &[]);
    org.control("/__control/capabilities", json!({"without": ["calls", "call_transcripts"]}));
    say(&org, "bob", "hello");
    let (mut desk, media) = (Desk::at(&org), Media::default());
    let bob = desk.chat("bob");
    desk.people.set_calls(Some(media.begin()));
    desk.until("bob is in the list", |people| people.person(&bob).is_some());
    desk.settle(Duration::from_millis(200));
    assert!(!desk.people.can_call(&bob) && !desk.people.start_call(&bob, false));

    org.control("/__control/capabilities", json!({"capabilities": ["direct_messages", "member_profiles", "org_events", "calls"]}));
    org.control("/__control/cut", json!({}));
    desk.until("the organization has calls now", |people| people.can_call(&bob));
    desk.people.set_calls(None);
    assert!(!desk.people.can_call(&bob), "this app cannot carry them");
}

// ---- being called

#[test]
fn it_rings_here_and_is_answered() {
    let org = org("call-in", &[]);
    let (mut desk, media, bob) = caller(&org);
    let begun = Instant::now();
    org.control("/__control/call", json!({"by": "bob", "does": "start", "media": "video"}));
    desk.until("it rings", |people| !people.rings().is_empty());
    assert!(begun.elapsed() < Duration::from_secs(3), "{:?}", begun.elapsed());
    let ring = &desk.people.rings()[0];
    assert!(ring.chat == bob && ring.video);
    assert_eq!(in_the_list(&desk.people), OnTheLine::Rings);
    assert_eq!(media.engines(), 0, "nothing listens before it is answered");

    assert!(desk.people.answer_call(&bob, true));
    assert!(desk.people.rings().is_empty());
    assert_eq!(stage(&desk.people), Some(CallStage::Connecting));
    desk.until("this computer goes in", |_| matches!(&media.asked()[..], [Ask::Join { muted: false, camera: true, .. }]));
    enter(&org, &mut desk, &media);
    let live = desk.people.call().unwrap();
    assert!(!live.outgoing && live.video && live.camera);
    assert_eq!(in_the_list(&desk.people), OnTheLine::Talks);
}

#[test]
fn it_stops_ringing_everywhere_at_once() {
    let org = org("call-stops", &[]);
    let (mut desk, _media, bob) = caller(&org);
    let ring = |desk: &mut Desk| {
        call(&org, "bob", "start");
        desk.until("it rings", |people| !people.rings().is_empty());
        desk.changes.clear();
    };
    let stops = |desk: &mut Desk, what: &str| {
        let begun = Instant::now();
        desk.until(what, |people| people.rings().is_empty());
        assert!(begun.elapsed() < Duration::from_secs(2), "{what}: {:?}", begun.elapsed());
    };
    ring(&mut desk);
    on_the_phone(&org, "answer");
    stops(&mut desk, "the phone answered");
    assert_eq!((missed(&desk), desk.people.call().is_none()), (0, true));
    call(&org, "bob", "end");

    ring(&mut desk);
    on_the_phone(&org, "end");
    stops(&mut desk, "declined on the phone");
    assert_eq!(missed(&desk), 0);

    ring(&mut desk);
    call(&org, "bob", "end");
    stops(&mut desk, "bob gave up");
    assert_eq!(desk.changes.iter().filter(|change| **change == PeopleChange::Missed { chat: bob.clone(), video: false }).count(), 1);

    ring(&mut desk);
    later(&org, 45_000);
    stops(&mut desk, "nobody answered");
    assert_eq!(missed(&desk), 1);
}

#[test]
fn it_stops_by_itself_when_the_organization_went_away() {
    let org = org("call-stops-alone", &[]);
    let (mut desk, _media, _) = caller(&org);
    rules(&org, json!({"ring_ms": 1_500}));
    call(&org, "bob", "start");
    desk.until("it rings", |people| !people.rings().is_empty());
    org.control("/__control/offline", json!({}));
    desk.until("it stops", |people| people.rings().is_empty());
}

#[test]
fn declining_is_done_at_once() {
    let org = org("call-decline", &[]);
    let (mut desk, media, bob) = caller(&org);
    call(&org, "bob", "start");
    desk.until("it rings", |people| !people.rings().is_empty());
    org.control("/__control/fail", json!({"method": "POST", "path": "/decline"}));
    desk.people.decline_call(&bob);
    assert!(desk.people.rings().is_empty() && desk.people.call().is_none());
    desk.until("bob hears it, though the first word got lost", |_| kept(&org)["state"] == "declined");
    desk.settle(Duration::from_millis(200));
    assert_eq!((missed(&desk), media.engines()), (0, 0));
}

#[test]
fn a_chat_that_is_not_to_ring_does_not() {
    let org = org("call-silent", &[]);
    let (mut desk, _media, bob) = caller(&org);
    desk.people.change(&bob, vec![DirectSetting::Ring(false)]);
    desk.until("bob does not ring any more", |_| !answered(&org, "PATCH", "/v1/rooms/room_alice_bob/settings").is_empty());
    call(&org, "bob", "start");
    desk.settle(Duration::from_millis(400));
    assert!(desk.people.rings().is_empty());
    call(&org, "bob", "end");
    desk.until("it is there as a call that was missed", |_| true);
    desk.settle(Duration::from_millis(300));
    assert_eq!(missed(&desk), 1);
    // And where nothing is to be told, that is not told either.
    desk.people.change(&bob, vec![DirectSetting::Ring(true), DirectSetting::MutedUntil(Some(i64::MAX / 2))]);
    desk.until("bob is muted", |_| answered(&org, "PATCH", "/v1/rooms/room_alice_bob/settings").len() >= 2);
    call(&org, "bob", "start");
    desk.until("it rings all the same", |people| !people.rings().is_empty());
    call(&org, "bob", "end");
    desk.until("it stops", |people| people.rings().is_empty());
    assert_eq!(missed(&desk), 1);
}

#[test]
fn a_call_from_before_the_app_was_there_rings_too() {
    let org = org("call-before", &[]);
    say(&org, "bob", "hello");
    call(&org, "bob", "start");
    let (mut desk, media) = (Desk::at(&org), Media::default());
    desk.people.set_calls(Some(media.begin()));
    desk.until("it rings", |people| !people.rings().is_empty());
}

#[test]
fn an_app_that_cannot_carry_calls_does_not_ring() {
    let org = org("call-cannot", &[]);
    let (mut desk, _media, _) = caller(&org);
    desk.people.set_calls(None);
    call(&org, "bob", "start");
    desk.settle(Duration::from_millis(400));
    assert!(desk.people.rings().is_empty());
    call(&org, "bob", "end");
    desk.settle(Duration::from_millis(300));
    assert_eq!(missed(&desk), 1, "that somebody called is said all the same");
}

#[test]
fn when_both_call_each_other_it_is_one_call() {
    let org = org("call-crossed", &[]);
    let (mut desk, media, bob) = caller(&org);
    // It does not ring here, so alice knows nothing of bob's call.
    desk.people.change(&bob, vec![DirectSetting::Ring(false)]);
    desk.until("bob does not ring any more", |_| !answered(&org, "PATCH", "/v1/rooms/room_alice_bob/settings").is_empty());
    call(&org, "bob", "start");
    assert!(desk.people.start_call(&bob, false));
    desk.until("bob’s call is answered", |_| kept(&org)["state"] == "connecting");
    enter(&org, &mut desk, &media);
    assert_eq!(org.control_json("/__control/state", json!({}))["calls"].as_array().unwrap().len(), 1);
}

/// Their own call answers the other one's, which they have taken by the time
/// they hear of it.
#[test]
fn whoever_takes_the_call_that_crossed_their_own_stays_in_it() {
    let org = org("call-crossed-taken", &["--today"]);
    let (mut desk, media, bob) = caller(&org);
    org.control("/__control/hold", json!({"path": "/calls", "late": true}));
    org.control("/__control/hold", json!({"path": "/calls"}));
    assert!(desk.people.start_call(&bob, false));
    call(&org, "bob", "start");
    desk.until("bob calls too", |people| !people.rings().is_empty());
    org.control("/__control/release", json!({"late": true}));
    while kept(&org)["state"] != "connecting" {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(desk.people.answer_call(&bob, false));
    desk.until("they are in it", |_| !asked_about(&org, "/answer").is_empty());
    org.control("/__control/release", json!({}));
    desk.settle(Duration::from_millis(500));
    assert_eq!(kept(&org)["state"], "connecting", "nobody has hung up");
    enter(&org, &mut desk, &media);
}

#[test]
fn to_call_somebody_who_is_calling_answers_them() {
    let org = org("call-calls-back", &[]);
    let (mut desk, _media, bob) = caller(&org);
    call(&org, "bob", "start");
    desk.until("it rings", |people| !people.rings().is_empty());
    assert!(desk.people.start_call(&bob, false));
    assert!(desk.people.rings().is_empty());
    desk.until("bob is answered", |_| kept(&org)["state"] == "connecting");
}

#[test]
fn the_phone_was_faster() {
    let org = org("call-elsewhere", &[]);
    let (mut desk, media, bob) = caller(&org);
    call(&org, "bob", "start");
    desk.until("it rings", |people| !people.rings().is_empty());
    on_the_phone(&org, "answer");
    desk.people.answer_call(&bob, false);
    desk.until("it is said", |people| over(people) == Some(CallOver::Elsewhere));
    assert!(!media.asked().iter().any(|ask| matches!(ask, Ask::Join { .. })));
    assert_eq!(kept(&org)["state"], "connecting", "the phone’s call goes on");
}

// ---- an agent asked for it

/// Both people are told, however often the organization has to be asked. What
/// the person begins themselves says nothing of the sort.
#[test]
fn a_call_that_an_agent_asked_for_says_so() {
    let org = org("call-by-agent", &[]);
    // They let their agents call where they ask for it.
    org.control("/__control/own", json!({}));
    let (mut desk, _media, bob) = caller(&org);
    org.control("/__control/fail", json!({"method": "POST", "path": "/calls", "after": true}));
    desk.people.acts_for(Some(Remote::Agent("agent-alice".into(), Turn::Owner)));
    assert!(desk.people.start_call(&bob, false));
    desk.people.acts_for(None);
    let asked_by = |people: &People| people.call().unwrap().asked_by().map(str::to_owned);
    assert_eq!(asked_by(&desk.people).as_deref(), Some("agent-alice"), "before the organization has answered");
    desk.until("it rings at bob", |people| stage(people) == Some(CallStage::Ringing));
    assert_eq!(asked_by(&desk.people).as_deref(), Some("agent-alice"));
    let by = |asked: &Value| (asked["body"]["started_by_agent"].clone(), asked["by_agent"].clone(), asked["turn"].clone());
    let asked = org.requests("POST", "/v1/rooms/room_alice_bob/calls");
    assert_eq!(asked.iter().map(by).collect::<Vec<_>>(), vec![(json!("agent-alice"), json!("agent-alice"), json!("owner")); 2]);

    desk.people.hang_up();
    assert!(desk.people.start_call(&bob, false));
    desk.until("it rings once more", |people| stage(people) == Some(CallStage::Ringing));
    assert_eq!((asked_by(&desk.people), &kept(&org)["started_by_agent"]), (None, &Value::Null));
    let asked = org.requests("POST", "/v1/rooms/room_alice_bob/calls");
    assert_eq!(asked.last().map(by), Some((Value::Null, Value::Null, Value::Null)));
}

/// Nobody has talked with carol yet, and whoever calls begins the chat too.
#[test]
fn a_call_to_somebody_new_is_for_whoever_makes_it() {
    let org = org("call-somebody-new", &[]);
    org.control("/__control/own", json!({"agents_may": {"call": "always", "decide": "always"}}));
    let (mut desk, _media, _) = caller(&org);
    let carol = desk.chat("carol");
    desk.until("carol can be called", |people| people.can_call(&carol));
    desk.people.acts_for(Some(Remote::Agent("agent-alice".into(), Turn::Other)));
    assert!(desk.people.start_call(&carol, false));
    desk.people.acts_for(None);
    desk.until("it rings at carol", |people| stage(people) == Some(CallStage::Ringing));
    for path in ["/v1/dms", "/v1/rooms/room_alice_carol/calls"] {
        let asked: Vec<_> = org.requests("POST", path).iter().map(|asked| (asked["by_agent"].clone(), asked["turn"].clone())).collect();
        assert_eq!(asked, [(json!("agent-alice"), json!("other"))], "{path}");
    }
}

/// The organization hears who answered, however often it has to be asked.
/// Whoever hangs up, or wants nothing written down, is not named: that needs
/// nobody's leave.
#[test]
fn what_is_asked_once_more_is_still_for_the_same_one() {
    let org = org("call-by-agent-again", &[]);
    org.control("/__control/own", json!({"agents_may": {"call": "always", "decide": "always"}}));
    rules(&org, json!({"standing": {"alice": "always", "bob": "always"}}));
    let (mut desk, media, bob) = caller(&org);
    let named = (json!("agent-alice"), json!("other"));
    let does = |desk: &mut Desk, what: &str, whose: &(Value, Value), act: &dyn Fn(&mut People)| {
        org.control("/__control/fail", json!({"method": "POST", "path": what, "status": 503, "error": "unavailable"}));
        desk.people.acts_for(Some(Remote::Agent("agent-alice".into(), Turn::Other)));
        act(&mut desk.people);
        desk.people.acts_for(None);
        desk.until("it is asked once more", |_| asked_about(&org, what).len() == 2);
        let by: Vec<_> = asked_about(&org, what).iter().map(|asked| (asked["by_agent"].clone(), asked["turn"].clone())).collect();
        assert_eq!(by, vec![whose.clone(); 2], "{what}");
    };
    call(&org, "bob", "start");
    desk.until("it rings", |people| !people.rings().is_empty());
    does(&mut desk, "/answer", &named, &|people| assert!(people.answer_call(&bob, false)));
    enter(&org, &mut desk, &media);
    does(&mut desk, "/consent", &Default::default(), &People::stop_transcribing);
    does(&mut desk, "/end", &Default::default(), &People::hang_up);
}

/// It opens nothing, and it may not fail because nobody knows which agent it
/// was, or because the person leaves their agents nothing.
#[test]
fn whoever_closes_a_call_needs_nobodys_leave() {
    let org = org("call-closed-by-any", &[]);
    org.control("/__control/own", json!({"agents_may": {"call": "never", "decide": "never"}}));
    rules(&org, json!({"standing": {"alice": "always", "bob": "always"}}));
    let (mut desk, media, bob) = caller(&org);
    for somebody in [Remote::Unsaid, Remote::Agent("agent-alice".into(), Turn::Person)] {
        let does = |desk: &mut Desk, act: &dyn Fn(&mut People)| {
            desk.people.acts_for(Some(somebody.clone()));
            act(&mut desk.people);
            desk.people.acts_for(None);
        };
        call(&org, "bob", "start");
        desk.until("it rings", |people| !people.rings().is_empty());
        does(&mut desk, &|people| people.decline_call(&bob));
        desk.until("bob hears that it was declined", |_| kept(&org)["state"] == "declined");

        ring(&mut desk, false);
        does(&mut desk, &People::hang_up);
        desk.until("it rings at bob no more", |_| kept(&org)["state"] == "cancelled");

        talk(&org, &mut desk, &media, false);
        desk.until("both have agreed", |_| agreed(&org));
        does(&mut desk, &People::stop_transcribing);
        desk.until("it is not written down", |_| consent(&org) == "withdrawn");
        does(&mut desk, &People::hang_up);
        desk.until("it is over", |_| kept(&org)["state"] == "ended");
    }
    for what in ["/decline", "/cancel", "/consent", "/end"] {
        let asked = asked_about(&org, what);
        assert!(asked.len() >= 2 && asked.iter().all(|asked| asked["by_agent"].is_null() && asked["turn"].is_null()), "{what}: {asked:?}");
    }
}

/// A yes to being written down is theirs who gave it.
#[test]
fn a_yes_in_a_call_says_who_gave_it() {
    let org = org("call-yes-by-agent", &[]);
    org.control("/__control/own", json!({"agents_may": {"decide": "asked"}}));
    rules(&org, json!({"standing": {"alice": "ask", "bob": "always"}}));
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    desk.until("the call asks", |people| people.call().unwrap().asks());
    desk.people.acts_for(Some(Remote::Agent("agent-alice".into(), Turn::Owner)));
    desk.people.answer_in_call(true);
    desk.people.acts_for(None);
    desk.until("both have agreed", |_| consent(&org) == "yes");
    let said: Vec<_> = asked_about(&org, "/consent").iter().map(|asked| [&asked["body"]["answer"], &asked["by_agent"], &asked["turn"]].map(Value::clone)).collect();
    assert_eq!(said, [[json!("yes"), json!("agent-alice"), json!("owner")]]);
}

/// Nobody is asked whether an agent may close the app.
#[test]
fn an_app_that_an_agent_closes_hangs_up_by_itself() {
    let org = org("call-closed-by-agent", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    desk.people.acts_for(Some(Remote::Unsaid));
    desk.people.leave_calls();
    assert_eq!(kept(&org)["state"], "ended");
    assert!(asked_about(&org, "/end").iter().all(|asked| asked["by_agent"].is_null()));
}

/// The organization may hear of the new call before it hears that the one
/// before it is over.
#[test]
fn whoever_hangs_up_can_call_again_at_once() {
    let org = org("call-once-more", &["--today"]);
    let (mut desk, _media, bob) = caller(&org);
    let asked = |org: &Host| org.requests("POST", "/v1/rooms/room_alice_bob/calls").len();
    let lost = json!({"method": "POST", "path": "/cancel", "status": 503, "error": "unavailable", "times": 2});
    ring(&mut desk, false);
    org.control("/__control/fail", lost.clone());
    desk.people.hang_up();
    assert!(desk.people.start_call(&bob, false));
    desk.until("it was too soon", |people| asked(&org) > 2 || over(people).is_some());
    assert_eq!(stage(&desk.people), Some(CallStage::Asking), "they are in no other call");
    desk.until("it rings once more", |people| stage(people) != Some(CallStage::Asking));
    assert_eq!(stage(&desk.people), Some(CallStage::Ringing));

    // The one before was given up before anybody knew which one it was.
    desk.people.hang_up();
    desk.until("nobody rings", |_| kept(&org)["state"] == "cancelled");
    org.control("/__control/hold", json!({"path": "/calls"}));
    desk.people.start_call(&bob, false);
    desk.until("the organization has it", |_| kept(&org)["state"] == "ringing");
    desk.people.hang_up();
    let before = asked(&org);
    assert!(desk.people.start_call(&bob, false));
    desk.until("the new one is there", |_| asked(&org) > before);
    org.control("/__control/release", json!({}));
    desk.until("it rings again", |people| stage(people) != Some(CallStage::Asking));
    assert_eq!(stage(&desk.people), Some(CallStage::Ringing));
}

#[test]
fn whoever_hangs_up_can_answer_somebody_else_at_once() {
    let org = org("call-then-answer", &[]);
    let (mut desk, _media, _) = caller(&org);
    say(&org, "carol", "hello");
    let carol = desk.chat("carol");
    org.control("/__control/call", json!({"between": ["carol", "alice"], "by": "carol", "does": "start"}));
    desk.until("carol calls", |people| !people.rings().is_empty());
    ring(&mut desk, false);
    org.control("/__control/fail", json!({"method": "POST", "path": "/cancel", "status": 503, "error": "unavailable", "times": 2}));
    desk.people.hang_up();
    assert!(desk.people.answer_call(&carol, false));
    desk.until("they are in it", |people| over(people).is_some() || people.call().and_then(|call| call.call()).is_some_and(|call| call.state != CallState::Ringing));
    assert_eq!(over(&desk.people), None, "they are in no other call");
}

/// The organization has their own call already, and nobody here knows that.
#[test]
fn whoever_still_asks_for_a_call_can_answer_somebody_else() {
    let org = org("call-asking-then-answer", &["--today"]);
    let (mut desk, _media, bob) = caller(&org);
    say(&org, "carol", "hello");
    let carol = desk.chat("carol");
    org.control("/__control/call", json!({"between": ["carol", "alice"], "by": "carol", "does": "start"}));
    desk.until("carol calls", |people| !people.rings().is_empty());
    org.control("/__control/fail", json!({"method": "POST", "path": "/calls", "after": true}));
    assert!(desk.people.start_call(&bob, false));
    desk.until("the organization has it", |_| kept(&org)["callee_user_id"] == "usr_bob");
    assert!(desk.people.answer_call(&carol, false));
    desk.until("they are in it", |people| over(people).is_some() || people.call().and_then(|call| call.call()).is_some_and(|call| call.state != CallState::Ringing));
    assert_eq!(over(&desk.people), None, "they are in no other call");
    assert_eq!(kept(&org)["state"], "cancelled", "nobody rings bob for nothing");
}

/// It was there, and nobody here ever heard of it.
#[test]
fn a_call_that_was_given_up_does_not_ring_on() {
    let org = org("call-unheard", &["--today"]);
    let (mut desk, _media, bob) = caller(&org);
    let lost = |times: u32| org.control("/__control/fail", json!({"method": "POST", "path": "/calls", "after": true, "times": times}));
    lost(3);
    assert!(desk.people.start_call(&bob, false));
    desk.until("nothing came of it", |people| over(people).is_some());
    desk.until("nobody rings any more", |_| kept(&org)["state"] == "cancelled");

    // The person was faster than the app.
    desk.people.hang_up();
    lost(1);
    assert!(desk.people.start_call(&bob, false));
    desk.until("the organization has it", |_| kept(&org)["state"] == "ringing");
    desk.people.hang_up();
    desk.until("nobody rings again", |_| kept(&org)["state"] == "cancelled");

    // What there is could not be asked for at once.
    let asked = || org.requests("GET", "/v1/rooms/room_alice_bob/calls").len();
    let before = asked();
    lost(3);
    org.control("/__control/fail", json!({"method": "GET", "path": "/calls", "status": 503, "error": "unavailable"}));
    assert!(desk.people.start_call(&bob, false));
    desk.until("nothing came of it either", |people| over(people).is_some());
    desk.until("it was asked for", |_| asked() > before);
    desk.settle(Duration::from_millis(300));
    assert_eq!(kept(&org)["state"], "ringing");
    org.control("/__control/cut", json!({}));
    desk.until("the list says that it is there", |_| kept(&org)["state"] == "cancelled");
}

/// Nobody there knows of the other organization, and so nobody says so.
#[test]
fn a_call_that_was_given_up_does_not_ring_on_while_they_talk_in_another_organization() {
    let (alpha, beta) = (org("call-unheard-alpha", &["--today"]), org("call-unheard-beta", &["--org", "org-beta", "--today"]));
    let (mut desk, _media, bob) = caller(&alpha);
    say(&beta, "bob", "hello");
    desk.join(connection(&beta, "org-beta"));
    let other = desk.chat_in("org-beta", "bob");
    desk.until("the other bob is there", |people| people.can_call(&other));
    call(&beta, "bob", "start");
    desk.until("the other bob calls", |people| !people.rings().is_empty());
    alpha.control("/__control/fail", json!({"method": "POST", "path": "/calls", "after": true}));
    assert!(desk.people.start_call(&bob, false));
    desk.until("the organization has it", |_| kept(&alpha)["state"] == "ringing");
    assert!(desk.people.answer_call(&other, false));
    desk.until("they are in the other one", |_| kept(&beta)["state"] == "connecting");
    desk.until("nobody rings for nothing", |_| kept(&alpha)["state"] == "cancelled");
    assert!(over(&desk.people).is_none() && desk.people.call().is_some_and(|call| call.chat == other));
}

/// Whoever could not call from here took their phone.
#[test]
fn a_call_from_the_phone_is_left_alone() {
    let org = org("call-from-the-phone", &["--today"]);
    let (mut desk, _media, bob) = caller(&org);
    org.control("/__control/offline", json!({}));
    assert!(desk.people.start_call(&bob, false));
    desk.until("nothing came of it", |people| over(people).is_some());
    desk.settle(Duration::from_millis(3_500));
    on_the_phone(&org, "start");
    org.control("/__control/online", json!({}));
    let asked = org.requests("GET", "/v1/rooms/room_alice_bob/calls").len();
    desk.until("the app is back", |people| people.can_call(&bob) && org.requests("GET", "/v1/rooms/room_alice_bob/calls").len() > asked);
    desk.settle(Duration::from_millis(500));
    assert_eq!(kept(&org)["state"], "ringing");
}

/// Not even to call somebody else from here.
#[test]
fn a_call_from_the_phone_rings_on_when_somebody_else_is_called_from_here() {
    let org = org("call-from-both", &["--today"]);
    let (mut desk, _media, bob) = caller(&org);
    say(&org, "carol", "hello");
    let carol = desk.chat("carol");
    desk.until("carol can be called", |people| people.can_call(&carol));
    // The one from here never came there, and nobody can find that out yet.
    for (method, times) in [("POST", 1), ("GET", 2)] {
        org.control("/__control/fail", json!({"method": method, "path": "/calls", "status": 503, "error": "unavailable", "times": times}));
    }
    let asked = || org.requests("GET", "/v1/rooms/room_alice_bob/calls").len();
    let before = asked();
    assert!(desk.people.start_call(&bob, false));
    desk.people.hang_up();
    desk.until("it was asked for", |_| asked() > before);
    desk.settle(Duration::from_millis(3_000));
    on_the_phone(&org, "start");
    desk.until("it was asked for once more", |_| asked() > before + 1);

    assert!(desk.people.start_call(&carol, false));
    desk.until("it did not begin", |people| over(people).is_some());
    assert_eq!(over(&desk.people), Some(CallOver::Refused("You are already in a call.".into())));
    desk.settle(Duration::from_millis(500));
    assert_eq!((&kept(&org)["state"], &kept(&org)["callee_user_id"]), (&json!("ringing"), &json!("usr_bob")));
}

#[test]
fn an_agent_of_the_other_one_asked_for_their_call() {
    let org = org("call-by-their-agent", &[]);
    let (mut desk, _media, bob) = caller(&org);
    org.control("/__control/call", json!({"by": "bob", "does": "start", "agent": "agent-bob"}));
    desk.until("it rings", |people| !people.rings().is_empty());
    assert_eq!(desk.people.rings()[0].asked_by(), Some("agent-bob"));
    desk.people.answer_call(&bob, false);
    assert_eq!(desk.people.call().unwrap().asked_by(), Some("agent-bob"));
}

/// Somebody called, and neither of the two ever wrote.
#[test]
fn a_chat_with_a_call_alone_stays_in_the_list() {
    let org = org("call-listed", &[]);
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the organization is there", |people| people.place(&key).is_some());
    assert!(desk.people.chats().is_empty());
    call(&org, "bob", "start");
    desk.until("bob is in the list", |people| people.chats().len() == 1);
    assert!(desk.people.chats()[0].called.is_none(), "it goes on");
    call(&org, "bob", "end");
    desk.until("the call is over", |people| people.chats().first().is_some_and(|row| row.called.is_some()));
    let called = desk.people.chats()[0].called.clone().unwrap();
    assert!(!called.mine && called.call.state.is_over() && called.call.active_ms.is_none());
    say(&org, "bob", "call me back");
    desk.until("what is said later stands there", |people| people.chats()[0].preview == "call me back");
    assert!(desk.people.chats()[0].called.is_none());
}

// ---- one at a time

#[test]
fn answering_ends_the_call_before_it() {
    let (alpha, beta) = (org("call-two-alpha", &[]), org("call-two-beta", &["--org", "org-beta"]));
    let (mut desk, media, bob) = caller(&alpha);
    say(&beta, "bob", "hello");
    desk.join(connection(&beta, "org-beta"));
    let other = desk.chat_in("org-beta", "bob");
    desk.until("the other bob is there", |people| people.can_call(&other));
    talk(&alpha, &mut desk, &media, false);
    assert!(!desk.people.start_call(&other, false), "one at a time");
    call(&beta, "bob", "start");
    desk.until("it rings", |people| !people.rings().is_empty());
    desk.people.answer_call(&other, false);
    desk.until("the second one is answered", |_| kept(&beta)["state"] == "connecting");
    assert_eq!((kept(&alpha)["state"].as_str(), kept(&alpha)["end_reason"].as_str()), (Some("ended"), Some("hangup")), "after the first one was left");
    assert!(desk.people.call().is_some_and(|call| call.chat == other));
    assert!(media.is_tidy(), "nobody is in two calls");
    let _ = bob;
}

// ---- while it goes on

#[test]
fn what_the_person_turns_off_and_on_is_done_and_what_the_other_one_does_is_seen() {
    let org = org("call-buttons", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, true);
    assert!(matches!(media.asked()[0], Ask::Join { camera: true, .. }), "a call with pictures begins with one’s own");
    desk.people.mute_call(true);
    desk.people.call_speaker(false);
    desk.people.call_camera(false);
    assert_eq!(media.asked()[1..], [Ask::Mute(true), Ask::Speaker(false), Ask::Camera(false)]);
    let live = desk.people.call().unwrap();
    assert!(live.muted && !live.speaker && !live.camera);
    media.say(Heard::Them(Some(Them { muted: true, camera: true, lost: false })));
    media.say(Heard::Levels { mine: 0.25, theirs: 0.5 });
    desk.until("bob is muted, and has the camera on", |people| people.call().is_some_and(|call| call.them == Some(Them { muted: true, camera: true, lost: false })));
    assert_eq!(desk.people.call().unwrap().levels, (0.25, 0.5));
    media.show(Whose::Theirs, Picture { width: 1, height: 1, points: vec![1, 2, 3] });
    desk.changes.clear();
    desk.until("there is something to see", |_| true);
    desk.settle(Duration::from_millis(50));
    assert_eq!(desk.people.call_picture(Whose::Theirs).map(|picture| picture.points), Some(vec![1, 2, 3]));
    assert_eq!(desk.people.call_picture(Whose::Theirs), None, "each is seen once");
    desk.people.call_camera(true);
    media.say(Heard::Trouble(Trouble::NoCamera));
    media.say(Heard::Camera(false));
    desk.until("there is no camera", |people| people.call().is_some_and(|call| call.trouble == Some(Trouble::NoCamera)));
    assert!(!desk.people.call().unwrap().camera);
}

/// Somebody notices that nobody hears them, and plugs one in.
#[test]
fn a_microphone_that_comes_later_is_no_trouble_any_more() {
    let org = org("call-microphone", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    let trouble = |people: &People| people.call().and_then(|call| call.trouble);
    media.say(Heard::Trouble(Trouble::NoMicrophone));
    desk.until("there is no microphone", |people| trouble(people) == Some(Trouble::NoMicrophone));
    media.say(Heard::Microphone);
    desk.until("there is one", |people| trouble(people).is_none());
    media.say(Heard::Trouble(Trouble::NoCamera));
    media.say(Heard::Microphone);
    media.say(Heard::Them(Some(Them { muted: true, ..Them::default() })));
    desk.until("all of it is heard", |people| people.call().is_some_and(|call| call.them.is_some_and(|them| them.muted)));
    assert_eq!(trouble(&desk.people), Some(Trouble::NoCamera), "it is no camera");
}

#[test]
fn a_short_loss_is_waited_out() {
    let org = org("call-short", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    let since = desk.people.call().unwrap().since;
    media.say(Heard::Reconnecting);
    desk.until("this side is cut off", |people| stage(people) == Some(CallStage::Reconnecting(Whose::Mine)));
    media.say(Heard::In);
    desk.until("it is back", |people| stage(people) == Some(CallStage::Talking));
    media.say(Heard::Them(None));
    desk.until("the other side is cut off", |people| stage(people) == Some(CallStage::Reconnecting(Whose::Theirs)));
    media.say(Heard::Them(Some(Them::default())));
    desk.until("they are back", |people| stage(people) == Some(CallStage::Talking));
    assert_eq!(desk.people.call().unwrap().since, since, "it is the same call");
    assert!(asked_about(&org, "/join").is_empty(), "nobody had to ask for another way in");
}

/// The media server says only later that somebody is gone, and somebody whose
/// phone was interrupted is not. So that alone never ends a call.
#[test]
fn of_whom_nothing_comes_may_be_back_at_any_time() {
    let org = org("call-quiet", &[]);
    let (mut desk, media, _) = caller(&org);
    desk.people.wait_for_calls(Duration::from_millis(200));
    talk(&org, &mut desk, &media, false);
    media.say(Heard::Them(Some(Them { lost: true, ..Them::default() })));
    desk.until("the other side is cut off", |people| stage(people) == Some(CallStage::Reconnecting(Whose::Theirs)));
    // Somebody who is known to be gone is given up by then.
    desk.settle(Duration::from_millis(5_500));
    assert_eq!(stage(&desk.people), Some(CallStage::Reconnecting(Whose::Theirs)));
    // And from when that is known, they have as long as anybody.
    media.say(Heard::Them(None));
    desk.settle(Duration::from_millis(1_200));
    assert_eq!(stage(&desk.people), Some(CallStage::Reconnecting(Whose::Theirs)));
    media.say(Heard::Them(Some(Them::default())));
    desk.until("they are back", |people| stage(people) == Some(CallStage::Talking));
}

#[test]
fn whoever_was_cut_off_goes_in_again_as_they_were() {
    let org = org("call-back", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    desk.people.mute_call(true);
    org.control("/__control/fail", json!({"method": "POST", "path": "/join"}));
    media.say(Heard::Out(Out::Lost));
    desk.until("it is looked for", |people| stage(people) == Some(CallStage::Reconnecting(Whose::Mine)));
    desk.until("another way in is taken", |_| media.engines() == 2 && !media.asked().is_empty());
    assert!(matches!(&media.asked()[..], [Ask::Join { muted: true, camera: false, .. }]), "{:?}", media.asked());
    media.say(Heard::In);
    media.say(Heard::Them(Some(Them::default())));
    desk.until("they talk again", |people| stage(people) == Some(CallStage::Talking));
    assert!(media.is_tidy());
}

#[test]
fn whoever_does_not_come_back_is_out() {
    let org = org("call-gone", &[]);
    let (mut desk, media, _) = caller(&org);
    desk.people.wait_for_calls(Duration::from_millis(1_500));
    talk(&org, &mut desk, &media, false);
    org.control("/__control/offline", json!({}));
    media.say(Heard::Out(Out::Lost));
    desk.until("it is given up", |people| over(people) == Some(CallOver::Lost));
    assert!(media.is_tidy());
}

#[test]
fn a_room_that_was_closed_is_not_entered_again() {
    let org = org("call-closed", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    media.say(Heard::Out(Out::Closed));
    desk.settle(Duration::from_millis(400));
    assert!(over(&desk.people).is_none(), "the organization has the word");
    assert!(asked_about(&org, "/join").is_empty());
    call(&org, "bob", "end");
    desk.until("and it says it", |people| over(people) == Some(CallOver::HungUp));
}

#[test]
fn somebody_who_comes_in_under_ones_name_ends_it() {
    let org = org("call-replaced", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    media.say(Heard::Out(Out::Replaced));
    desk.until("it is over for security", |people| over(people) == Some(CallOver::Security));
    assert_eq!(kept(&org)["end_reason"], "security");
}

#[test]
fn a_way_in_that_does_not_open_is_tried_once_more() {
    let org = org("call-failed", &[]);
    let (mut desk, media, bob) = caller(&org);
    desk.people.start_call(&bob, false);
    desk.until("it rings at bob", |people| stage(people) == Some(CallStage::Ringing));
    media.say(Heard::Out(Out::Failed));
    desk.until("it is tried again", |_| media.engines() == 2 && !media.asked().is_empty());
    media.say(Heard::Out(Out::Failed));
    desk.until("that was all", |people| over(people) == Some(CallOver::NotConnected));
    desk.until("and bob is not rung any more", |_| kept(&org)["state"] == "cancelled");
}

/// What went wrong on the way in is forgotten as soon as it went well.
#[test]
fn a_bad_beginning_is_not_held_against_a_call() {
    let org = org("call-forgiven", &[]);
    let (mut desk, media, bob) = caller(&org);
    desk.people.start_call(&bob, false);
    desk.until("it rings at bob", |people| stage(people) == Some(CallStage::Ringing));
    media.say(Heard::Out(Out::Failed));
    desk.until("it is tried again", |_| media.engines() == 2 && !media.asked().is_empty());
    media.say(Heard::In);
    media.say(Heard::Out(Out::Lost));
    desk.until("it is looked for", |_| media.engines() == 3 && !media.asked().is_empty());
    media.say(Heard::Out(Out::Failed));
    desk.until("and once more", |_| media.engines() == 4 && !media.asked().is_empty());
    assert!(over(&desk.people).is_none());
    assert!(media.is_tidy());
}

/// It opens each time, and breaks at once.
#[test]
fn a_line_that_does_not_hold_is_tried_with_a_rest_in_between() {
    let org = org("call-breaks", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    let begun = Instant::now();
    for engines in 2..=4 {
        media.say(Heard::Out(Out::Lost));
        desk.until("another way in is taken", |_| media.engines() == engines && !media.asked().is_empty());
        media.say(Heard::In);
    }
    assert!(begun.elapsed() >= Duration::from_secs(2), "only the first time at once: {:?}", begun.elapsed());
    assert!(over(&desk.people).is_none() && media.is_tidy());
}

/// They have as long as anybody to come back.
#[test]
fn a_talk_is_not_given_up_because_a_way_in_does_not_open() {
    let org = org("call-back-slowly", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    media.say(Heard::Out(Out::Lost));
    for engines in 2..=4 {
        desk.until("another way in is taken", |_| media.engines() == engines && !media.asked().is_empty());
        media.say(Heard::Out(Out::Failed));
    }
    desk.until("and the next", |_| media.engines() == 5 && !media.asked().is_empty());
    assert_eq!(stage(&desk.people), Some(CallStage::Reconnecting(Whose::Mine)));
    media.say(Heard::In);
    media.say(Heard::Them(Some(Them::default())));
    desk.until("they talk again", |people| stage(people) == Some(CallStage::Talking));
    assert!(media.is_tidy());
}

// ---- with the organization and the app

#[test]
fn a_call_ends_with_the_organization_it_is_in() {
    let org = org("call-left", &[]);
    let (mut desk, media, bob) = caller(&org);
    talk(&org, &mut desk, &media, false);
    let ChatKey::Teammate { org: key, .. } = &bob else { unreachable!() };
    desk.leave(key);
    desk.until("nothing is left of it", |people| people.call().is_none());
    assert_eq!(media.asked().last(), Some(&Ask::Leave));
}

#[test]
fn a_call_ends_when_the_person_is_taken_out() {
    let org = org("call-dismissed", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    org.control("/__control/dismiss", json!({}));
    desk.until("nothing that they hold counts any more", |people| over(people).is_some());
    // The app asks for a new sign-in, and is told why there is none.
    desk.removed.push(connection(&org, "org-alpha").key());
    desk.tell();
    desk.until("it is over", |people| over(people) == Some(CallOver::Removed));
    assert_eq!(media.asked().last(), Some(&Ask::Leave));
}

/// The app keeps the organization in its list, without a sign-in.
#[test]
fn a_call_ends_when_the_person_signs_out() {
    let org = org("call-signed-out", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    desk.join(OrgConnection { access_token: String::new(), ..connection(&org, "org-alpha") });
    assert_eq!(over(&desk.people), Some(CallOver::SignedOut));
    assert_eq!(media.asked().last(), Some(&Ask::Leave), "nobody listens any more");
}

/// Why it is over stays on the screen, and nobody waits for a good-bye that
/// cannot be said.
#[test]
fn a_call_ends_with_the_sign_in() {
    let org = org("call-sign-in-over", &[]);
    let (mut desk, media, bob) = caller(&org);
    talk(&org, &mut desk, &media, false);
    desk.ended.push(connection(&org, "org-alpha").key());
    desk.tell();
    assert_eq!(over(&desk.people), Some(CallOver::SignedOut));
    assert_eq!(media.asked().last(), Some(&Ask::Leave), "nobody listens any more");
    desk.settle(Duration::from_millis(700));
    assert_eq!(over(&desk.people), Some(CallOver::SignedOut));
    assert!(desk.people.call().is_some_and(|call| call.chat == bob));
    let begun = Instant::now();
    desk.people.leave_calls();
    assert!(begun.elapsed() < Duration::from_millis(500), "the app closes at once");
}

#[test]
fn an_app_that_was_gone_for_a_moment_goes_in_again() {
    let org = org("call-crash", &[]);
    let (mut desk, media, bob) = caller(&org);
    talk(&org, &mut desk, &media, false);
    desk.settle(Duration::from_millis(100));
    let folder = desk.folder.clone();
    drop(desk);

    let (mut desk, media) = (Desk::new(&folder), Media::default());
    desk.people.set_calls(Some(media.begin()));
    desk.join(connection(&org, "org-alpha"));
    desk.until("it goes in again", |_| matches!(&media.asked()[..], [Ask::Join { .. }]));
    media.say(Heard::In);
    media.say(Heard::Them(Some(Them::default())));
    desk.until("they talk again", |people| stage(people) == Some(CallStage::Talking));
    assert!(desk.people.call().is_some_and(|call| call.chat == bob && call.outgoing));
    desk.people.hang_up();
    desk.until("the organization knows that it is over", |_| kept(&org)["state"] == "ended");
    desk.close();

    // What another device is in is not taken from it.
    call(&org, "bob", "start");
    on_the_phone(&org, "answer");
    let (mut desk, media) = (Desk::new(&folder), Media::default());
    desk.people.set_calls(Some(media.begin()));
    desk.join(connection(&org, "org-alpha"));
    desk.until("the list is there", |people| people.can_call(&bob));
    desk.settle(Duration::from_millis(400));
    assert!(desk.people.call().is_none() && media.engines() == 0);
}

#[test]
fn whoever_hangs_up_while_the_app_goes_in_again_is_out_of_it() {
    let org = org("call-crash-over", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    desk.settle(Duration::from_millis(100));
    let folder = desk.folder.clone();
    drop(desk);

    org.control("/__control/hold", json!({"path": "/join"}));
    let (mut desk, media) = (Desk::new(&folder), Media::default());
    desk.people.set_calls(Some(media.begin()));
    desk.join(connection(&org, "org-alpha"));
    desk.until("it goes in again", |people| people.is_in_call());
    desk.people.hang_up();
    org.control("/__control/release", json!({}));
    desk.until("the organization knows that it is over", |_| kept(&org)["state"] == "ended");
    assert_eq!((&kept(&org)["end_reason"], media.engines()), (&json!("hangup"), 0));
}

#[test]
fn closing_the_app_hangs_up() {
    let org = org("call-quit", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    desk.people.leave_calls();
    assert_eq!(kept(&org)["end_reason"], "hangup", "before the app is gone");
    assert!(desk.people.call().is_none());
}

/// The organization has it, and its answer is on the way.
#[test]
fn closing_the_app_ends_a_call_that_was_only_asked_for() {
    let org = org("call-quit-early", &[]);
    let (mut desk, _, bob) = caller(&org);
    org.control("/__control/hold", json!({"path": "/calls"}));
    assert!(desk.people.start_call(&bob, false));
    desk.until("the organization has it", |_| kept(&org)["state"] == "ringing");
    std::thread::scope(|others| {
        others.spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            org.control("/__control/release", json!({}));
        });
        desk.people.leave_calls();
    });
    assert_eq!(kept(&org)["state"], "cancelled", "before the app is gone");
}

#[test]
fn the_way_in_is_written_down_nowhere() {
    let org = org("call-secret", &[]);
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    media.say(Heard::Out(Out::Lost));
    desk.until("another way in is taken", |_| media.engines() == 2 && !media.asked().is_empty());
    desk.settle(Duration::from_millis(100));
    let told = format!("{:?} {:?} {:?}", desk.changes, media.asked(), desk.people.call().map(|call| call.stage()));
    let folder = desk.folder.clone();
    desk.close();
    for text in [told, everything_in(&folder)] {
        assert!(!text.contains("join-token"), "{text}");
    }
}

// ---- having it written down

fn agreed(org: &Host) -> bool {
    kept(org)["transcript_state"] == "waiting" || kept(org)["transcript_state"] == "recording"
}

/// Whoever joins has read what becomes of calls. Somebody from before reads it
/// under Organization, and until then it is a no.
#[test]
fn a_call_asks_nothing_and_an_answer_from_elsewhere_counts_for_it() {
    let org = org("call-asks", &[]);
    let (mut desk, media, _) = caller(&org);
    rules(&org, json!({"standing": {"bob": "always"}}));
    talk(&org, &mut desk, &media, false);
    let key = desk.people.organizations()[0].key.clone();
    desk.until("it is known that they did not decide", |people| people.standing(&key).is_some_and(|standing| standing.available && standing.answer.is_none()));
    desk.people.sign_seen(true);
    desk.settle(Duration::from_millis(300));
    assert_eq!(desk.people.call().map(|call| (call.asks(), call.note())), Some((false, Some(Note::Undecided))));
    assert_eq!((consent(&org).as_str(), sign(&org), agreed(&org)), ("unasked", false, false), "no answer is no");

    desk.people.answer_standing(&key, Standing::Always);
    desk.until("both have agreed", |people| people.call().unwrap().sign());
    assert_eq!(consent(&org), "yes");
    desk.people.sign_seen(true);
    desk.until("the organization knows that the sign is there", |_| sign(&org));
    call(&org, "bob", "sign");
    desk.until("it is written down", |people| people.call().and_then(|call| call.call()).is_some_and(|call| call.transcript.state == TranscriptState::Recording));

    desk.people.stop_transcribing();
    desk.until("it is not any more", |people| !people.call().unwrap().sign());
    assert_eq!((consent(&org).as_str(), desk.people.call().unwrap().note()), ("withdrawn", Some(Note::NotTranscribed)));
    assert_eq!(stage(&desk.people), Some(CallStage::Talking), "and the call goes on");
}

#[test]
fn what_was_answered_once_holds_for_the_next_call_and_its_sign_is_asked_for_again_after_a_loss() {
    let org = org("call-standing", &[]);
    rules(&org, json!({"standing": {"alice": "always", "bob": "always"}}));
    let (mut desk, media, _) = caller(&org);
    talk(&org, &mut desk, &media, false);
    desk.until("the sign is to be there", |people| people.call().unwrap().sign());
    assert_eq!(in_the_list(&desk.people), OnTheLine::IsTranscribed, "in the list too");
    assert!(!desk.people.call().unwrap().asks(), "nobody is asked twice");
    assert!(!sign(&org), "and nobody says that it is there before it is");
    // That it is there, the window knows, whoever does something in it now.
    desk.people.acts_for(Some(Remote::Agent("agent-alice".into(), Turn::Person)));
    desk.people.sign_seen(true);
    desk.people.acts_for(None);
    desk.until("the organization knows it", |_| sign(&org));
    assert!(asked_about(&org, "/sign")[0]["by_agent"].is_null());
    desk.people.sign_seen(false);
    desk.until("it knows that it cannot be seen", |_| !sign(&org));
    desk.people.sign_seen(true);
    desk.until("and that it can", |_| sign(&org));
    media.say(Heard::Out(Out::Lost));
    desk.until("another way in is taken", |_| media.engines() == 2 && !media.asked().is_empty());
    desk.until("the sign is told of anew", |_| sign(&org));
    let told: Vec<_> = asked_about(&org, "/sign").iter().map(|asked| asked["body"]["shown"] == true).collect();
    assert_eq!(told, [true, false, true, true]);
}

#[test]
fn an_answer_can_be_given_and_changed_without_a_call() {
    let org = org("call-account", &[]);
    let (mut desk, _media, _) = caller(&org);
    let key = desk.people.organizations()[0].key.clone();
    desk.until("it is known that nobody asked yet", |people| people.standing(&key).is_some_and(|standing| standing.available));
    assert_eq!(desk.people.standing(&key).unwrap().answer, None);
    for answer in [Standing::Always, Standing::Off] {
        desk.people.answer_standing(&key, answer);
        desk.until("it is kept", |people| people.standing(&key).unwrap().answer == Some(answer));
    }
    org.control("/__control/fail", json!({"method": "PUT", "path": "/transcription-consent", "times": 1}));
    desk.people.answer_standing(&key, Standing::Always);
    desk.until("it did not arrive", |people| people.standing_problem(&key).is_some());
    assert_eq!(desk.people.standing(&key).unwrap().answer, Some(Standing::Off), "what counts is what the organization has");

    // This one arrives, and nobody here hears so.
    org.control("/__control/fail", json!({"method": "PUT", "path": "/transcription-consent", "times": 1, "after": true}));
    desk.people.answer_standing(&key, Standing::Always);
    desk.until("it is looked up", |people| people.standing(&key).unwrap().answer == Some(Standing::Always));
    assert!(desk.people.standing_problem(&key).is_none(), "nothing is wrong then");
}

/// Two on their way at once could be taken in the other order, and then a yes
/// would outlive the no that came after it.
#[test]
fn what_they_decide_last_is_what_holds() {
    let org = org("call-mind", &[]);
    let (mut desk, _media, _) = caller(&org);
    let key = desk.people.organizations()[0].key.clone();
    desk.until("it is known that nobody asked yet", |people| people.standing(&key).is_some_and(|standing| standing.available));
    let told = || org.requests("PUT", "/v1/me/transcription-consent").iter().map(|asked| asked["body"]["answer"].clone()).collect::<Vec<_>>();
    org.control("/__control/hold", json!({"path": "/transcription-consent"}));
    for answer in [Standing::Always, Standing::Ask, Standing::Off] {
        desk.people.answer_standing(&key, answer);
    }
    desk.settle(Duration::from_millis(300));
    assert_eq!(told(), ["always"], "the next one waits until that is answered");
    org.control("/__control/release", json!({}));
    desk.until("the last one holds", |people| people.standing(&key).unwrap().answer == Some(Standing::Off));
    assert_eq!(told(), ["always", "off"], "and nobody is told what they passed over");
}

/// It is told only to a computer that they allowed.
#[test]
fn a_computer_that_was_just_allowed_learns_what_they_answered() {
    let org = org("call-allowed", &[]);
    rules(&org, json!({"standing": {"alice": "ask"}}));
    org.control("/__control/device", json!({"id": "dev_desktop", "set": {"private_from_ms": null}}));
    let mut desk = Desk::at(&org);
    let key = desk.people.organizations()[0].key.clone();
    desk.until("it waits", |people| people.organizations()[0].waits);
    desk.until("it was refused", |_| !org.requests("GET", "/v1/me/transcription-consent").is_empty());
    desk.settle(Duration::from_millis(300));
    assert!(desk.people.standing(&key).is_none());
    org.control("/__control/device", json!({"id": "dev_desktop", "set": {"private_from_ms": 0}}));
    desk.until("it is allowed", |people| !people.organizations()[0].waits);
    desk.until("what they answered is known", |people| people.standing(&key).is_some_and(|standing| standing.answer == Some(Standing::Ask)));
}

/// Guests call nobody, and nothing is said of it to them.
#[test]
fn a_guest_is_asked_nothing() {
    let org = org("call-guest", &[]);
    rules(&org, json!({"unwritten": "not_for_guests"}));
    let mut desk = Desk::at(&org);
    let key = desk.people.organizations()[0].key.clone();
    desk.until("it was asked for", |_| !org.requests("GET", "/v1/me/transcription-consent").is_empty());
    desk.settle(Duration::from_millis(300));
    assert!(desk.people.standing(&key).is_none());
}

#[test]
fn what_was_read_before_they_decided_changes_nothing() {
    let org = org("call-late-answer", &[]);
    org.control("/__control/hold", json!({"path": "GET /v1/me/transcription-consent"}));
    let (mut desk, _media, _) = caller(&org);
    let key = desk.people.organizations()[0].key.clone();
    desk.until("it is asked for", |_| !org.requests("GET", "/v1/me/transcription-consent").is_empty());
    desk.settle(Duration::from_millis(200));
    desk.people.answer_standing(&key, Standing::Always);
    desk.until("it is kept", |people| people.standing(&key).is_some_and(|standing| standing.answer == Some(Standing::Always)));
    org.control("/__control/release", json!({}));
    desk.settle(Duration::from_millis(300));
    assert_eq!(desk.people.standing(&key).unwrap().answer, Some(Standing::Always), "the late answer is from before that");
}

// ---- in the chat

#[test]
fn the_calls_of_a_chat_are_there_and_follow_what_happens() {
    let org = org("call-lines", &[]);
    for (at, state) in [(1_000, "missed"), (2_000, "ended")] {
        say(&org, "bob", "hello");
        org.control("/__control/call", json!({"by": "bob", "does": "past", "state": state, "ts_ms": at, "lasted_ms": 60_000}));
    }
    let (mut desk, media, _) = caller(&org);
    let bob = desk.open("bob");
    desk.until("they are there", |people| people.calls_in(&bob).len() == 2);
    assert!(desk.people.calls_in(&bob).windows(2).all(|two| two[0].created_ms < two[1].created_ms), "in the order of time");
    desk.changes.clear();
    talk(&org, &mut desk, &media, false);
    desk.people.hang_up();
    // The one before it has ended as well.
    desk.until("the new one is there too", |people| matches!(people.calls_in(&bob), [_, _, new] if new.state == CallState::Ended));
    assert!(desk.changes.contains(&PeopleChange::Conversation(bob.clone())));
}

/// The app starts while the organization is away.
#[test]
fn the_calls_of_a_chat_are_there_without_the_organization() {
    let org = org("call-lines-offline", &[]);
    say(&org, "bob", "hello");
    for (at, state) in [(1_000, "missed"), (2_000, "ended")] {
        org.control("/__control/call", json!({"by": "bob", "does": "past", "state": state, "ts_ms": at, "lasted_ms": 60_000}));
    }
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.until("they are there", |people| people.calls_in(&bob).len() == 2);
    let before = desk.people.calls_in(&bob).to_vec();
    desk.people.flush();
    drop(desk);

    org.control("/__control/offline", json!({}));
    let mut desk = Desk::at(&org);
    desk.people.open(&bob);
    desk.until("they are there again", |people| people.calls_in(&bob).len() == 2);
    assert_eq!(desk.people.calls_in(&bob), before);
    org.control("/__control/online", json!({}));
    org.control("/__control/call", json!({"by": "bob", "does": "past", "state": "declined", "ts_ms": 3_000}));
    desk.until("and what came since", |people| people.calls_in(&bob).len() == 3);
}

/// A call of which everything was recorded, and that is over.
fn recorded(org: &Host, desk: &mut Desk, media: &Media) {
    talk(org, desk, media, false);
    desk.people.sign_seen(true);
    desk.until("the sign is there", |_| sign(org));
    call(org, "bob", "sign");
    desk.until("it is written down", |_| kept(org)["transcript_state"] == "recording");
    desk.people.hang_up();
    desk.until("it is over", |_| kept(org)["state"] == "ended");
}

#[test]
fn what_was_recorded_can_be_deleted_while_its_text_is_waited_for() {
    let org = org("call-recording", &[]);
    rules(&org, json!({"standing": {"alice": "always", "bob": "always"}}));
    let (mut desk, media, _) = caller(&org);
    let bob = desk.open("bob");
    recorded(&org, &mut desk, &media);
    desk.until("its text is waited for", |people| people.calls_in(&bob).last().is_some_and(Call::waits_for_text));
    let id = desk.people.calls_in(&bob).last().unwrap().id.clone();
    // The first time nobody hears it.
    org.control("/__control/fail", json!({"method": "DELETE", "path": "/transcript", "status": 503, "error": "away"}));
    desk.changes.clear();
    desk.people.delete_transcript(&bob, &id);
    desk.until("it is still there", |people| !people.deletes_transcript(&id));
    assert!(desk.changes.iter().any(|change| matches!(change, PeopleChange::NotDone(why) if !why.is_empty())), "and the person is told");
    let drawn = desk.changes.iter().filter(|change| **change == PeopleChange::Conversation(bob.clone())).count();
    assert!(drawn >= 2, "the line changes when it is asked for, and again when it did not work: {drawn}");

    desk.people.delete_transcript(&bob, &id);
    desk.until("it is gone", |people| people.calls_in(&bob).last().is_some_and(|call| call.transcript.state == TranscriptState::Deleted));
    // No text comes of it any more.
    org.control("/__control/call", json!({"by": "bob", "does": "written", "said": [["bob", 3_000, "Shall we ship on Friday?"]]}));
    desk.settle(Duration::from_millis(300));
    assert_eq!((kept(&org)["transcript_state"].as_str(), &kept(&org)["transcript_artifact_id"]), (Some("deleted"), &Value::Null));
    assert!(desk.people.calls_in(&bob).last().unwrap().transcript.artifact.is_none());
}

#[test]
fn a_transcript_can_be_deleted_for_both() {
    let org = org("call-transcript", &[]);
    rules(&org, json!({"standing": {"alice": "always", "bob": "always"}}));
    let (mut desk, media, _) = caller(&org);
    let bob = desk.open("bob");
    recorded(&org, &mut desk, &media);
    org.control("/__control/call", json!({"by": "bob", "does": "written", "said": [["bob", 3_000, "Shall we ship on Friday?"]]}));
    desk.until("there is a transcript", |people| people.calls_in(&bob).last().is_some_and(|call| call.transcript.state == TranscriptState::Ready));
    let call = desk.people.calls_in(&bob).last().unwrap().clone();
    let (artifact, key) = (call.transcript.artifact.clone().unwrap(), desk.people.organizations()[0].key.clone());
    assert!(desk.people.call_of_transcript(&key, &artifact) == Some((bob.clone(), call.id.clone())));
    assert!(desk.people.call_of_transcript(&key, "art_other").is_none());
    // The first time nobody hears it.
    org.control("/__control/fail", json!({"method": "DELETE", "path": "/transcript", "status": 503, "error": "away"}));
    desk.people.delete_transcript(&bob, &call.id);
    assert!(desk.people.deletes_transcript(&call.id));
    desk.until("it is still there", |people| !people.deletes_transcript(&call.id));
    assert!(desk.changes.iter().any(|change| matches!(change, PeopleChange::NotDone(why) if !why.is_empty())), "and the person is told");
    assert_eq!(kept(&org)["transcript_state"], "ready");
    desk.people.delete_transcript(&bob, &call.id);
    desk.until("it is gone", |people| people.calls_in(&bob).last().is_some_and(|call| call.transcript.state == TranscriptState::Deleted));
    assert_eq!(kept(&org)["transcript_artifact_id"], Value::Null);
    assert!(desk.people.deletes_transcript(&call.id), "whoever did it knows why it is gone");
}
