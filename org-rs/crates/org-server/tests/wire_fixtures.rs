//! Every example in `contract/org/fixtures` against the real server. Its request is sent and the
//! answer compared, so that an example that is wrong fails here, and not in somebody's client.
use idp::Idp;
use org::*;
use org_core::calls::Locality;
use serde_json::{json, Value};
use wire::Wire;

#[path = "wire_fixtures/calls.rs"]
mod calls;
#[path = "wire_fixtures/dms.rs"]
mod dms;
#[path = "people/idp.rs"]
mod idp;
#[path = "calls/line.rs"]
mod line;
#[path = "people/org.rs"]
mod org;
#[path = "wire_fixtures/people.rs"]
mod people;
#[path = "push/phones.rs"]
mod phones;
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
    dms::a_phone_is_lost(&mut wire).await;
    wire.anew();
    dms::two_people_talk(&mut wire).await;
    dms::one_of_them_leaves(&mut wire).await;
    wire.is_complete();
}

#[tokio::test]
async fn the_examples_of_calls() {
    let mut wire = Wire::new("calls-v1");
    wire.has_calls(Some(Locality::Local));
    calls::two_people_call(&mut wire).await;
    calls::some_calls_go_another_way(&mut wire).await;
    calls::some_calls_are_not_made(&mut wire).await;
    wire.is_complete();
}
