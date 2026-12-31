//! What an agent of a Host gets to know without asking for each thing: all that is new, in one
//! answer, and what it asked to be told of as it happens. Neither opens anything to it.
use org::*;
use scene::*;
use serde_json::{json, Value};

#[path = "people/org.rs"]
mod org;
#[path = "agent_feed/pull.rs"]
mod pull;
#[path = "agent_feed/scene.rs"]
mod scene;
#[path = "agent_feed/subscriptions.rs"]
mod subscriptions;
