//! One artifact that is shared with a link.
//!
//! The sender's Host seals a snapshot of it and uploads the sealed bytes; the receiver's Host
//! takes them and opens the seal. Whoever keeps them in between sees their size and nothing of
//! what they are: the key stands only in the part of the link after `#`, which is sent to nobody.
//!
//! Here are the link ([`Link`]), what is made from its key ([`Secrets`]) and the sealed form
//! ([`seal`], [`Opened`]). What a photo or a film says beside what it shows is taken out before
//! ([`bare`]). Nothing here asks a server or knows a folder.

pub mod bare;
mod content;
mod link;
mod seal;

pub use content::{File, MANIFEST_MOST, Manifest, SEALED_MOST, VERSION};
pub use link::{Link, NotALink, Secrets, Token, hash};
pub use seal::{Opened, Unopened, Unsealed, seal, sealed_len};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
