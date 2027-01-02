//! Calls between the two people of a direct message. The server decides who may call, what state a
//! call is in and whether it is recorded. What they say and show goes through the media server,
//! which knows no more than what it is told here.
mod after;
mod config;
pub mod consent;
mod doctor;
pub mod livekit;
mod phone;
mod recording;
mod routes;
pub mod rules;
mod scribe;
mod standing;
mod store;
pub mod token;
mod transcript;
mod watch;

pub use config::configured;
pub use doctor::examine;
pub use phone::{ring, Ring};
pub use routes::{active, last, last_at, router};
pub use standing::joined;
pub use store::{current_terms, offered, LOCALITY};
pub use watch::{reconsider, run, sweep, watch, Errands};
