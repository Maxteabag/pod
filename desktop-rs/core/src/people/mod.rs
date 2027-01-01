//! Chats with teammates, without a network: how a chat's rows follow what the
//! organization says, what is still to be sent, and what this computer keeps.

mod attached;
mod outbox;
mod store;
mod talk;
mod transcribing;

pub use attached::{Attachment, Attachments};
pub use outbox::{Outbox, Outgoing, OutgoingFile};
pub use store::{Place, Saved};
pub use talk::{SAVED_MESSAGES, Talk, agents_name, wrote_for};
pub use transcribing::{Asked, CALL_TEXT, Note, Question, Telling, ToSend, Transcribing};
