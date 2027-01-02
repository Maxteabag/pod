//! The recorder of calls. It joins a call that both people agreed to have recorded, writes down what
//! each of them says, and makes the files afterwards that the two of them can play. Who may be
//! heard, and when, the organization server decides. This follows.
pub mod assemble;
pub mod capture;
pub mod clock;
pub mod doctor;
pub mod flac;
pub mod goodbye;
pub mod peer;
pub mod picture;
pub mod presence;
pub mod recording;
pub mod server;
pub mod tone;

use livekit::RoomOptions;

/// How many samples a second has. Whatever makes text of speech takes this.
pub const RATE: u32 = 16_000;
/// The same in a millisecond.
pub const PER_MS: i64 = 16;

/// How everybody here goes into a room: with one connection for what they send, and another one for
/// what they get. If it is left the choice, the library has one for both, and in version 0.15.0 that
/// goes wrong now and then without a word. Whoever turns on their camera while they see the other
/// one may see no more of them. And if two tracks come right after each other, the second one may
/// never be asked for.
#[must_use]
pub fn two_connections() -> RoomOptions {
    let mut options = RoomOptions::default();
    options.single_peer_connection = false;
    options
}
