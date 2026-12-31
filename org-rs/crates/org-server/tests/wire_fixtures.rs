//! Every example in `contract/org/fixtures` against the real server. Its request is sent and the
//! answer compared, so that an example that is wrong fails here, and not in somebody's client.
use idp::Idp;
use org::*;
use serde_json::{json, Value};
use wire::Wire;

#[path = "people/idp.rs"]
mod idp;
#[path = "people/org.rs"]
mod org;
#[path = "wire_fixtures/people.rs"]
mod people;
#[path = "wire_fixtures/wire.rs"]
mod wire;
