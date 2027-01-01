//! The transcriber of calls. It joins a call that both people agreed to have transcribed, writes
//! down what each of them says, and has text made of it afterwards by an engine that the operator
//! chose. Who may be heard, and when, the organization server decides. This follows.
pub mod capture;
pub mod clock;
pub mod doctor;
pub mod engine;
pub mod goodbye;
pub mod language;
pub mod peer;
pub mod picture;
pub mod presence;
pub mod recording;
pub mod server;
pub mod speech;
pub mod tone;
pub mod transcribe;
pub mod written;

use livekit::RoomOptions;

/// How many samples a second have. Speech engines take this.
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
