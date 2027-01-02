//! Every example in `contract/org/fixtures` against the real server. Its request is sent and the
//! answer compared, so that an example that is wrong fails here, and not in somebody's client.
use idp::Idp;
use org::*;
use serde_json::{json, Value};
use std::fs;
use wire::Wire;

#[path = "wire_fixtures/calls.rs"]
mod calls;
#[path = "wire_fixtures/dms.rs"]
mod dms;
#[path = "wire_fixtures/feed.rs"]
mod feed;
#[path = "people/idp.rs"]
mod idp;
#[path = "push/key.rs"]
mod key;
#[path = "calls/line.rs"]
mod line;
#[path = "people/org.rs"]
mod org;
#[path = "wire_fixtures/people.rs"]
mod people;
#[path = "push/phones.rs"]
mod phones;
#[path = "wire_fixtures/refs.rs"]
mod refs;
#[path = "calls/sfu.rs"]
mod sfu;
#[path = "wire_fixtures/wire.rs"]
mod wire;

#[tokio::test]
async fn the_examples_of_people_and_direct_messages() {
    let mut wire = Wire::new("people-v1");
    people::member_profiles(&mut wire).await;
    wire.anew();
    dms::two_people_talk(&mut wire).await;
    dms::nobody_else_does(&mut wire).await;
    dms::all_her_agents_read(&mut wire).await;
    dms::a_phone_is_stolen(&mut wire).await;
    wire.anew();
    dms::two_people_talk(&mut wire).await;
    dms::one_of_them_leaves(&mut wire).await;
    wire.anew();
    dms::an_agent_does_it_for_her(&mut wire).await;
    wire.anew();
    dms::something_is_shared_from_it(&mut wire).await;
    wire.anew();
    dms::an_agent_goes_on_elsewhere(&mut wire).await;
    wire.anew();
    dms::they_talk_in_a_group(&mut wire).await;
    wire.anew();
    people::the_next_device_is_let_in(&mut wire).await;
    wire.is_complete();
}

#[tokio::test]
async fn the_examples_of_what_an_agent_is_told() {
    let mut wire = Wire::new("agent-feed-v1");
    feed::an_agent_keeps_up(&mut wire).await;
    wire.is_complete();
}

#[tokio::test]
async fn the_examples_of_what_the_owner_leaves_to_the_members() {
    let mut wire = Wire::new("policy-v1");
    people::the_owner_leaves_it_to_them(&mut wire).await;
    wire.is_complete();
}

#[tokio::test]
async fn the_examples_of_calls() {
    let mut wire = Wire::new("calls-v1");
    wire.has_calls();
    calls::two_people_call(&mut wire).await;
    calls::some_calls_go_another_way(&mut wire).await;
    calls::somebody_joins_below_the_text(&mut wire).await;
    calls::a_call_that_nothing_rings_for(&mut wire).await;
    calls::some_calls_are_not_made(&mut wire).await;
    calls::nothing_comes_of_a_recording(&mut wire).await;
    wire.is_complete();
}

#[tokio::test]
async fn the_examples_of_pushes_that_only_the_phone_can_read() {
    let mut wire = Wire::new("sealed-push-v1");
    wire.has_calls();
    calls::phones_that_gave_a_key(&mut wire).await;
    wire.is_complete();
}

#[tokio::test]
async fn the_examples_of_pushes_to_android_phones() {
    let mut wire = Wire::new("android-push-v1");
    wire.has_calls();
    calls::android_phones(&mut wire).await;
    wire.is_complete();
}

#[tokio::test]
async fn the_examples_of_shared_artifacts() {
    let mut wire = Wire::new("artifact-refs-v1");
    refs::alice_shares_a_podcast(&mut wire).await;
    refs::two_change_it_at_once(&mut wire).await;
    refs::she_decides_who_it_is_for(&mut wire).await;
    refs::what_is_said_between_two(&mut wire).await;
    refs::she_leaves(&mut wire).await;
    wire.is_complete();
}

#[test]
fn what_the_simulated_callers_say_is_what_the_list_has_of_it() {
    let dir = wire::fixtures().join("calls-v1/speech");
    let list: Value = serde_json::from_slice(&fs::read(dir.join("speech.json")).unwrap()).unwrap();
    let lines = list["lines"].as_object().unwrap();
    for (name, line) in lines {
        let sound = fs::read(dir.join(format!("{name}.flac"))).unwrap();
        assert_eq!(line["sha256"], org_core::sha256_hex(&sound), "{name}");
    }
    let sounds = fs::read_dir(&dir).unwrap();
    let sounds = sounds.filter(|file| {
        let file = file.as_ref().unwrap().path();
        file.extension().is_some_and(|kind| kind == "flac")
    });
    assert_eq!(sounds.count(), lines.len());
    for turn in list["turns"].as_array().unwrap() {
        assert!(lines.contains_key(turn["line"].as_str().unwrap()), "{turn}");
    }
}
