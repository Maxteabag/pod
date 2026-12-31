//! The transcriber of calls. It joins a call that both people agreed to have transcribed, writes
//! down what each of them says, and has text made of it afterwards by an engine that the operator
//! chose. Who may be heard, and when, the organization server decides. This follows.
pub mod capture;
pub mod clock;
pub mod doctor;
pub mod engine;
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

/// How many samples a second have. Speech engines take this.
pub const RATE: u32 = 16_000;
/// The same in a millisecond.
pub const PER_MS: i64 = 16;
