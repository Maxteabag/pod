//! Chats with teammates, without a network: how a chat's rows follow what the
//! organization says, what is still to be sent, and what this computer keeps.

mod outbox;
mod store;
mod talk;

pub use outbox::{Outbox, Outgoing, OutgoingFile};
pub use store::{Place, Saved};
pub use talk::{SAVED_MESSAGES, Talk, agents_name};
