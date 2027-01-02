//! What the window shows of teammates, worked out without the window.
//!
//! Teammates' and agents' chats stand in one list in one order. They come
//! from different places, [`clarp_engine::people`] and the roster, and meet
//! here as places in that list, so that neither is ever made into the other.

mod account;
mod calls;
mod devices;
mod kept;
mod list;
mod new_chat;
mod pane;
mod profile;
mod search;
mod transcript;

/// Whether `typed` finds somebody of this name. Their organization looks for
/// each word by itself, wherever it stands, and what it finds is shown.
pub fn is_called(name: &str, typed: &str) -> bool {
    let name = name.to_lowercase();
    typed.to_lowercase().split_whitespace().all(|word| name.contains(word))
}

pub use account::{Belonging, Outcome, belongs, leaving, outcome, profile_note, settles_in, signing_out};
pub use calls::{CallLine, Shown, asked_for_call, call_kind, call_line, call_note, call_status, missed_call, standing_choices, standing_note, transcribe_choices, transcribe_setting, transcript_deleted};
pub use devices::{OwnDevice, own_devices, starts_fresh, waiting};
pub use kept::{Kept, PutOff};
pub use list::{Count, Line, Place, counts, in_scope, line, matches, merge};
pub use new_chat::listed;
pub use search::{hit_line, hit_snippet};
pub use pane::{Standing, Status, status, team_member};
pub use profile::{Choice, Offer, Seat, device_note, invitation, mute_choices, mute_label, muted_until, offers, readers, seats, stop_label};
pub use transcript::{Beside, WRITTEN, answering, call_row, rows};
