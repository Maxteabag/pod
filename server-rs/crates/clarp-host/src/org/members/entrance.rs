//! Whether an organization's server lets this computer in, with the sign-in it has there.
//!
//! What others there made was fetched for somebody who belongs there. From the moment the server
//! refuses the sign-in none of it is given out, and after a restart neither: which sign-in was
//! refused is written down in the organization's folder. Where the server says that the member or
//! this computer is gone there, what was fetched is removed as well. What this computer's agents
//! wrote and is not there yet stays: it is theirs.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clarp_org::sha256_hex;

use super::{held, write_private};
use crate::org::artifacts;

/// The sign-in that was refused, by its digest, in the organization's folder.
const KEPT: &str = "refused";

/// Why a server lets a sign-in in no more that was good: it was taken back, or who or what it is
/// of is gone there. One it does not know may still be good: a server that was set up from an older
/// copy of its records has not heard of it yet.
const GONE: [&str; 5] = [
    "token_revoked_or_expired",
    "device_revoked",
    "host_inactive",
    "user_inactive",
    "user_not_found",
];

pub(in crate::org) struct Entrance {
    /// The organization's folder in the Host's data. Not set: in memory alone.
    folder: Option<PathBuf>,
    /// Is held while what was fetched of it is changed.
    fetched: Arc<Mutex<()>>,
    now: Mutex<Now>,
}

struct Now {
    /// What this computer signs in with, by its digest.
    sign_in: String,
    refused: bool,
}

impl Entrance {
    /// As it was written down for this sign-in.
    pub(super) fn of(folder: Option<PathBuf>, fetched: Arc<Mutex<()>>, sign_in: &str) -> Self {
        let sign_in = sha256_hex(sign_in.as_bytes());
        let kept = folder.as_ref().map(|folder| folder.join(KEPT));
        let kept = kept.and_then(|kept| fs::read_to_string(kept).ok());
        let refused = kept.is_some_and(|kept| kept == sign_in);
        Self {
            folder,
            fetched,
            now: Mutex::new(Now { sign_in, refused }),
        }
    }

    pub(in crate::org) fn is_refused(&self) -> bool {
        held(&self.now).refused
    }

    /// This computer signs in with this from here on, and its server took it.
    pub(super) fn signs_in(&self, sign_in: &str) {
        held(&self.now).sign_in = sha256_hex(sign_in.as_bytes());
        self.is_given(sign_in);
    }

    /// The server took this sign-in. Answers whether it had refused it before.
    pub(super) fn is_given(&self, sign_in: &str) -> bool {
        let mut now = held(&self.now);
        if now.sign_in != sha256_hex(sign_in.as_bytes()) {
            return false;
        }
        if let Some(folder) = self.folder.as_ref().filter(|_| now.refused) {
            let _ = fs::remove_file(folder.join(KEPT));
        }
        std::mem::take(&mut now.refused)
    }

    /// The server refused this sign-in, for the reason with this `code`. Blocks.
    pub(in crate::org) fn refuses(&self, sign_in: &str, code: &str) {
        let mut now = held(&self.now);
        // By now this computer signs in with another one.
        if now.sign_in != sha256_hex(sign_in.as_bytes()) {
            return;
        }
        let news = !std::mem::replace(&mut now.refused, true);
        let Some(folder) = &self.folder else {
            return;
        };
        if news
            && let Err(why) = crate::crash_hook::ensure_private_dir(folder)
                .and_then(|()| write_private(&folder.join(KEPT), now.sign_in.as_bytes()))
        {
            eprintln!("clarp-host: that a sign-in is refused was not kept: {why}");
        }
        if GONE.contains(&code) {
            let _one = held(&self.fetched);
            artifacts::forget_fetched(folder);
        }
    }
}

/// Nothing is known any more of whether this organization refused a sign-in.
pub(super) fn forget(folder: &std::path::Path) {
    let _ = fs::remove_file(folder.join(KEPT));
}
