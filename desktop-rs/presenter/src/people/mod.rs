//! What the window shows of teammates, worked out without the window.
//!
//! Teammates' and agents' chats stand in one list in one order. They come
//! from different places, [`clarp_engine::people`] and the roster, and meet
//! here as places in that list, so that neither is ever made into the other.

mod kept;
mod list;
mod pane;
mod transcript;

pub use kept::{Kept, PutOff};
pub use list::{Count, Line, Place, counts, in_scope, line, matches, merge};
pub use pane::{Standing, Status, status};
pub use transcript::{Beside, WRITTEN, rows};
