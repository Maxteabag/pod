//! Why an organization did not do what one of its people asked for.

use std::fmt;

use serde_json::Value;

use crate::json::string;
use crate::media::NoPicture;
use crate::tr;

use super::{changed_elsewhere, format_api_error};

/// A refusal keeps the server's code to decide by and says it in words. Its
/// message can name people, so it is never written to a log.
#[derive(Clone, PartialEq, Eq)]
pub enum OrgFailure {
    /// No answer arrived. The same request may be sent again.
    Unreachable,
    /// The session there has ended.
    SignedOut,
    Refused { status: u16, code: String, body: String },
}

/// Its account is not active any more.
const REMOVED: &str = "user_inactive";

impl OrgFailure {
    /// A file is gone from this computer, or cannot be read, so nobody was
    /// asked to take it.
    pub fn no_file() -> Self {
        Self::here("file_missing")
    }

    /// A file is over the organization's limit, so nobody was asked to take it.
    pub fn too_large() -> Self {
        Self::here("media_too_large")
    }

    /// The chosen file is no picture for a profile, so nobody was asked to
    /// take it.
    pub fn no_picture(why: NoPicture) -> Self {
        Self::here(match why {
            NoPicture::Unreadable => "unsupported_image",
            NoPicture::TooLarge => "image_too_large",
        })
    }

    /// The organization took this person out, which is known without asking.
    pub fn removed() -> Self {
        Self::here(REMOVED)
    }

    fn here(code: &str) -> Self {
        Self::Refused { status: 0, code: code.into(), body: String::new() }
    }

    pub fn read(status: u16, body: &str) -> Self {
        let code = match serde_json::from_str::<Value>(body) {
            Ok(Value::Object(reply)) => string(&reply, "error"),
            _ => String::new(),
        };
        // Signing in again does not help somebody who was taken out.
        if status == 401 && code != REMOVED {
            return Self::SignedOut;
        }
        Self::Refused { status, code, body: body.to_owned() }
    }

    pub fn is(&self, wanted: &str) -> bool {
        matches!(self, Self::Refused { code, .. } if code == wanted)
    }

    /// Whether the same request, unchanged, can still go through later.
    pub fn passes(&self) -> bool {
        match self {
            Self::Unreachable => true,
            Self::SignedOut => false,
            Self::Refused { status, .. } => matches!(status, 408 | 429 | 500..),
        }
    }

    /// Whether the organization has taken this person out. Nothing of it stays
    /// on this computer then.
    pub fn removes_member(&self) -> bool {
        self.is(REMOVED)
    }

    /// Whether the chat itself is closed to this person, so that what this
    /// computer saved of it goes too.
    pub fn closes_chat(&self) -> bool {
        ["room_forbidden", "room_not_found"].iter().any(|code| self.is(code))
    }

    /// Whether an artifact is closed to this person, for good or because it is
    /// not there any more.
    pub fn closes_artifact(&self) -> bool {
        ["forbidden", "artifact_not_found"].iter().any(|code| self.is(code))
    }

    /// What it says to the person who asked.
    pub fn sentence(&self) -> String {
        match self {
            // i18n: Organization, a request did not reach the organization's service
            Self::Unreachable => tr!("Your organization couldn’t be reached. Check your connection and try again."),
            Self::SignedOut => format_api_error(401, ""),
            Self::Refused { status, code, body } => said(code).unwrap_or_else(|| format_api_error(*status, body)),
        }
    }
}

/// Without the message: this ends up in logs.
impl fmt::Debug for OrgFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable => f.write_str("Unreachable"),
            Self::SignedOut => f.write_str("SignedOut"),
            Self::Refused { status, code, .. } => write!(f, "Refused({status} {code})"),
        }
    }
}

fn said(code: &str) -> Option<String> {
    Some(match code {
        "stale_revision" => changed_elsewhere(),
        "invalid_display_name" => name_rule(),
        "invalid_bio" => bio_rule(),
        // i18n: Account, the chosen file is no picture the organization takes; JPEG, PNG and WebP are file formats
        "unsupported_image" => tr!("Choose a JPEG, PNG or WebP picture."),
        // i18n: Account, the chosen picture is over the organization's limit
        "image_too_large" => tr!("This picture is too large. It can have up to 5 MB and 40 megapixels."),
        // i18n: a teammate's chat, the person asking is an external guest of the organization
        "guest_forbidden" => tr!("Guests can’t write to people in this organization."),
        // i18n: a teammate's chat, somebody tried to open one with themselves
        "invalid_peer" => tr!("A chat needs another person."),
        // i18n: Account and a teammate's chat, the organization has taken you out
        REMOVED => tr!("You don’t belong to this organization any more."),
        // i18n: a teammate's profile or chat, the person was removed from the organization
        "member_not_found" => tr!("This person isn’t in the organization any more."),
        // i18n: a teammate's chat, a message could not be sent because the person has left
        "peer_inactive" => tr!("This person has left the organization."),
        // i18n: a teammate's chat, this computer has not been allowed to read direct messages yet
        "device_not_approved" | "approved_device_exists" => tr!("Allow this computer on a device you already use."),
        // i18n: a teammate's chat, the organization needs a newer version of this app
        "app_update_required" => tr!("Update Pod to read direct messages."),
        // i18n: a teammate's chat, the sign-in in use is a computer's and not a person's
        "person_required" => tr!("Sign in as yourself to do this."),
        // i18n: a teammate's chat, access to it has ended
        "room_forbidden" | "room_not_found" => tr!("You can’t open this chat any more."),
        // i18n: a teammate's chat, a file of it can no longer be opened
        "media_forbidden" => tr!("You can’t open this file any more."),
        // i18n: a teammate's chat, a file could not be attached because the sender may not read it
        "artifact_not_readable" => tr!("You can only send files that you can open yourself."),
        // i18n: a teammate's chat, a file that was to be sent is gone or can't be read
        "file_missing" => tr!("This file isn’t on this computer any more."),
        // i18n: a teammate's chat, a file is over the organization's size limit
        "media_too_large" => tr!("This file is too large for your organization."),
        // i18n: a teammate's chat, the computer an agent runs on is not connected to the organization
        "host_not_found" => tr!("The agent’s computer isn’t connected to this organization."),
        // i18n: a teammate's chat, the question whether an agent may join was answered already
        "seat_answered" => tr!("This has been answered already."),
        _ => return None,
    })
}

pub(super) fn name_rule() -> String {
    // i18n: Account, rule for a person's name
    tr!("A name has 1 to 80 visible characters.")
}

pub(super) fn bio_rule() -> String {
    // i18n: Account, rule for the text a person writes about themselves
    tr!("A bio has up to 280 visible characters.")
}
