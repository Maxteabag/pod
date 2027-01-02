//! The sound and the pictures of a call between two people.
//!
//! Who calls whom, and whether a call rings or is over, is the organization's
//! to say. What is here only carries a call that was entered with a
//! [`WayIn`], and says what becomes of that.
//!
//! The library that does it runs in a process of its own ([`Process`]): all
//! its rooms share their threads, and leaving one can hang. The app then ends
//! that process, and takes a new one for the next call.

#[cfg(feature = "fake")]
pub mod fake;
#[cfg(feature = "media")]
pub mod media;
#[cfg(any(feature = "media", test))]
mod points;
mod process;
#[cfg(any(feature = "media", test))]
mod pulse;
#[cfg(any(feature = "media", test))]
mod voice;
#[cfg(any(feature = "media", test))]
mod wishes;
mod wire;

use std::sync::Arc;

pub use clarp_core::org_client::WayIn;
pub use process::{PATIENCE, Process};
pub use wire::{read_frame, write_heard, write_picture};

/// What the app asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Join { way_in: WayIn, muted: bool, camera: bool },
    Mute(bool),
    /// Whether this person hears anything.
    Speaker(bool),
    Camera(bool),
    Leave,
}

/// What becomes of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Heard {
    /// This device is in, or is in again.
    In,
    /// Its connection broke. It is looked for again without being asked to.
    Reconnecting,
    /// What the other person does. Nothing while they are not in the call.
    Them(Option<Them>),
    /// How loud each of the two is, from 0 to 1.
    Levels { mine: f32, theirs: f32 },
    /// Whether this device sends pictures. It can have no camera.
    Camera(bool),
    Trouble(Trouble),
    /// There is a microphone again.
    Microphone,
    /// This device is out, and nothing follows.
    Out(Out),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Them {
    /// Their microphone is off, or they have none in the call.
    pub muted: bool,
    pub camera: bool,
    /// Nothing comes of them any more, and this device's line is well. They
    /// may be back at once: that they are gone is not known yet.
    pub lost: bool,
}

/// Something is missing, and the call goes on without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    NoMicrophone,
    NoSpeaker,
    NoCamera,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    Left,
    /// The organization closed the call.
    Closed,
    /// Somebody else came in under this person's name.
    Replaced,
    /// It was in, and the connection did not come back.
    Lost,
    /// It never got in.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whose {
    Mine,
    Theirs,
}

/// Rows of points from the top, each red, green and blue.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub points: Vec<u8>,
}

/// Without what is on it.
impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({} x {})", self.width, self.height)
    }
}

/// One call's sound and pictures, for as long as it goes on. It is asked from
/// the UI thread, never waits, and calls the app's `wake` when there is
/// something to hear or to see.
pub trait CallEngine {
    fn ask(&mut self, what: Ask);
    fn next(&mut self) -> Option<Heard>;
    /// The newest picture, if it was not taken yet.
    fn picture(&mut self, whose: Whose) -> Option<Picture>;
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Makes an engine for one call. Nothing where that cannot be.
pub type Begin = Box<dyn Fn(Wake) -> Option<Box<dyn CallEngine>>>;
