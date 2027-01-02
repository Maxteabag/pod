//! The edge: what the apps say to the Host over HTTP, in the contract's words.
//!
//! A handler here does three things: reads the request, asks the fleet or an agent, and writes
//! the answer in the types of `clarp-protocol`. It holds no state of its own and decides
//! nothing about an agent.

mod prelude;
use prelude::*;

// The route groups are composed in app.rs.
mod agents;
mod auth;
mod caches;
mod capabilities;
mod commands;
pub(crate) use commands::send as send_from_widget;
mod conversation;
mod devices;
mod events;
mod guards;
mod jobs;
mod make_agent;
mod own_ask;
mod server_info;
mod turn_queue;
mod types;

// What the sliced sections offer the rest of the Host is still reached at `crate::edge::...`
// (`Principal`, `ApiError`'s callers, ...), each item with the visibility it has in its file.
pub(crate) use agents::*;
pub use auth::*;
pub use caches::*;
pub(crate) use commands::*;
use conversation::*;
use events::*;
pub(crate) use jobs::shown_jobs;
pub use make_agent::*;
pub(crate) use own_ask::{own_ask, path_segment};
pub(crate) use server_info::*;

pub(crate) use devices::{
    IssueRequest, active_devices, ask_about_device, confirm_pairing, issue_pairing, public_devices,
    revoke_pairing,
};
use guards::{declared_framing, has_owner_token, json_body, looked_at_only, run_tool};
pub(crate) use guards::{no_route, too_large};
use types::ErrorBody;
pub(crate) use types::body_text;
pub use types::{ApiError, Asker, Door};

// The contract, the features and which of them this Host has as it is set up.
use capabilities::features;
pub use capabilities::{FEATURES, HOST_CONTRACT, MIN_IOS_CONTRACT};

mod app;
pub use app::{App, Parts, router};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
