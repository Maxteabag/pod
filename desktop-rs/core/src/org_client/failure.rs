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

/// A sign-in is over for good: this device was signed out, somebody else has
/// used its last renewal, or nobody has used it for too long.
const SIGN_IN_OVER: [&str; 3] = ["refresh_token_revoked", "refresh_token_reused", "invalid_refresh_token"];

fn code_in(body: &str) -> String {
    match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(reply)) => string(&reply, "error"),
        _ => String::new(),
    }
}

impl OrgFailure {
    /// A file is gone from this computer, or cannot be read, so nobody was
    /// asked to take it.
    pub fn no_file() -> Self {
        Self::here("file_missing")
    }

    /// This computer could not write it down, so nobody was asked to take it.
    pub fn not_kept() -> Self {
        Self::here("not_kept")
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
        let code = code_in(body);
        // Signing in again does not help somebody who was taken out.
        if status == 401 && code != REMOVED {
            return Self::SignedOut;
        }
        Self::Refused { status, code, body: body.to_owned() }
    }

    /// Whether new access was refused because the sign-in is over for good. A
    /// machine on the way can refuse a request too. It has no word for this.
    pub fn ends_sign_in(status: u16, body: &str) -> bool {
        status == 401 && SIGN_IN_OVER.contains(&code_in(body).as_str())
    }

    pub fn is(&self, wanted: &str) -> bool {
        matches!(self, Self::Refused { code, .. } if code == wanted)
    }

    /// Whether the same request, unchanged, can still go through later. Where
    /// somebody has to make room first, nobody is left waiting for that.
    pub fn passes(&self) -> bool {
        match self {
            Self::Unreachable => true,
            Self::SignedOut => false,
            Self::Refused { status, .. } => matches!(status, 408 | 429 | 500..) && !self.is("disk_low"),
        }
    }

    /// Whether the organization itself has answered, and would answer the same
    /// again. What stands between here and there has no word of its own.
    pub fn is_decided(&self) -> bool {
        match self {
            Self::Unreachable => false,
            Self::SignedOut => true,
            Self::Refused { code, .. } => !self.passes() && !code.is_empty(),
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

    /// Whether the call it is about is over, or is none of this person's.
    pub fn ends_call(&self) -> bool {
        ["call_over", "call_not_found", "room_forbidden"].iter().any(|code| self.is(code))
    }

    /// Whether an artifact is closed to this person, for good or because it is
    /// not there any more.
    pub fn closes_artifact(&self) -> bool {
        ["forbidden", "artifact_not_found"].iter().any(|code| self.is(code))
    }

    /// Whether it was refused to an agent of the person's, who may do it
    /// themselves.
    pub fn refuses_agents(&self) -> bool {
        ["agents_may_not", "host_may_not"].iter().any(|code| self.is(code))
    }

    /// What it says to the person who asked.
    pub fn sentence(&self) -> String {
        match self {
            // i18n: Organization, a request did not reach the organization's service
            Self::Unreachable => tr!("Your organization couldn’t be reached. Check your connection and try again."),
            Self::SignedOut => format_api_error(401, ""),
            Self::Refused { status, code, body } => said(code, body).unwrap_or_else(|| format_api_error(*status, body)),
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

/// Whether the yes of the person is all that is missing.
fn asks_them(body: &str) -> bool {
    serde_json::from_str::<Value>(body).is_ok_and(|reply| reply["ask_owner"] == true)
}

pub(super) fn said(code: &str, body: &str) -> Option<String> {
    Some(match code {
        "stale_revision" | "revision_conflict" => changed_elsewhere(),
        // i18n: a shared artifact's versions, the one that was to be brought back is not kept
        "revision_not_found" | "revision_not_kept" => tr!("This version isn’t kept any more."),
        // i18n: a version of one's own artifact was to be brought back, which those who read the artifact never had
        "revision_local_only" => tr!("Only you can see this version. Stop sharing before you restore it."),
        // i18n: a shared artifact, access to it ended or it was deleted
        "artifact_not_found" => tr!("This isn’t shared with you any more."),
        // i18n: sharing an artifact, somebody else changed who can read it at the same time
        "sharing_conflict" => tr!("Who can read this was changed at the same time."),
        // i18n: sharing an artifact that belongs to somebody else
        "not_artifact_owner" => tr!("Only its owner can change who can read this."),
        // i18n: sharing an artifact, a chosen person has left the organization
        "unknown_member" => tr!("Somebody you chose isn’t in the organization any more."),
        // i18n: sharing an artifact, external guests of the organization were to be allowed to change it
        "guest_view_only" => tr!("Guests can read this, but they can’t change it."),
        // i18n: sharing an artifact that was sent in a chat of two people
        "dm_scope_fixed" => tr!("This belongs to a chat. Only the people in it can read it."),
        // i18n: sharing the written record of a call
        "transcript_fixed" => tr!("Only the people who were in the call can read this."),
        // i18n: sharing an artifact that has too much in it
        "payload_too_large" | "content_too_long" => tr!("This is too large for your organization."),
        // i18n: sharing one's own artifact, which one organization at a time can have
        "already_shared" => tr!("This is shared in another organization already. Stop that first."),
        // i18n: sharing one's own artifact, one that asks a question or works on its own computer alone
        "not_shareable" => tr!("Artifacts of this kind can’t be shared."),
        // i18n: sharing one's own artifact, a picture, recording or other file that it shows was deleted
        "file_gone" => tr!("A file of this isn’t there any more, so it can’t be shared."),
        // i18n: sharing one's own artifact, it shows a file that belongs to another agent
        "file_of_another" => tr!("This shows a file of another agent, so it can’t be shared."),
        // i18n: one's own artifact was to be shared no more, and was opened to others again from another device
        "shared_again" => tr!("This is still shared: it was shared again from another device just now."),
        // i18n: sharing one's own artifact, the computer that keeps it does not belong to the organization
        "org_not_joined" => tr!("The computer that keeps this isn’t in the organization."),
        // i18n: sharing one's own artifact, the organization no longer takes the sign-in of the computer that keeps it
        "org_sign_in_refused" => tr!("The computer that keeps this has to join the organization again."),
        // i18n: sharing one's own artifact from a device with limited access to the computer that keeps it
        "owner_only" => tr!("Only the owner of this computer can do this."),
        // i18n: sharing one's own artifact from a computer that an agent connected to the one that keeps it, and nobody has said yet whose it is
        "device_unconfirmed" => tr!("An agent connected this computer. Confirm on a device you already use that it’s yours, then try again."),
        // i18n: a setting of one's own computer that the organization has decided for all its members
        "org_policy_forbids" => tr!("Your organization decides this for everyone."),
        "invalid_display_name" => name_rule(),
        // i18n: Account, the organization refused the text a person wrote about themselves
        "invalid_bio" => tr!("This text about you is too long, or it has characters that can’t be seen."),
        // i18n: Account, the chosen file is no picture the organization takes; JPEG, PNG and WebP are file formats
        "unsupported_image" => tr!("Choose a JPEG, PNG or WebP picture."),
        // i18n: Account, the chosen picture is over the organization's limit
        "image_too_large" => tr!("This picture is too large. Choose a smaller one."),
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
        // i18n: a teammate's chat, a message or a file that was to be sent could not be written down here: this computer's disk is full
        "not_kept" => tr!("This computer couldn’t save this. Free up some space and try again."),
        // i18n: a teammate's chat, a file is over the organization's size limit
        "media_too_large" => tr!("This file is too large for your organization."),
        // i18n: a teammate's chat or sharing an artifact, the disk on which the organization keeps everything is nearly full
        "disk_low" => tr!("Your organization’s storage is full. One of its administrators has to make room."),
        // i18n: a teammate's chat, the computer an agent runs on is not connected to the organization
        "host_not_found" => tr!("The agent’s computer isn’t connected to this organization."),
        // i18n: an agent was to do something for you in an organization, which it may do once you have said yes to it
        "agents_may_not" if asks_them(body) => tr!("Your agent has to ask you first."),
        // i18n: an agent was to share something of yours, and you are asked about it in the chat with that agent first
        "asks_first" => tr!("This waits for your answer in your agent’s chat."),
        // i18n: an agent was to do something for you in an organization, and you don't let your agents do that there
        "agents_may_not" => tr!("You don’t let your agents do this."),
        // i18n: an agent was to do something for you in an organization, from a computer whose agents don't act for you there
        "host_may_not" => tr!("The agents on this computer don’t act for you."),
        // i18n: a teammate's chat, an agent was to write there although the agents in it were stopped
        "room_stopped" => tr!("Agents are stopped in this chat."),
        // i18n: a teammate's chat, the question whether an agent may join was answered already
        "seat_answered" => tr!("This has been answered already."),
        // i18n: calling a teammate, who talks with somebody else. It is not said with whom
        "busy" => tr!("This person is in another call."),
        // i18n: calling a teammate while you are in a call on another device
        "already_in_call" => tr!("You are already in a call."),
        // i18n: calling a teammate who did not answer several times in a row
        "too_many_calls" => tr!("Wait a minute before you call again."),
        // i18n: calling a teammate in an organization that has not set up calls
        "calls_unavailable" => tr!("Your organization has no calls yet."),
        // i18n: a call with a teammate, it ended before it was answered or entered
        "call_over" | "call_not_found" => tr!("This call is over."),
        // i18n: a call with a teammate, you answered it on your phone or another computer
        "answered_elsewhere" => tr!("You answered on another device."),
        // i18n: a call with a teammate, to have it turned into text you have to answer once what that means
        "consent_unanswered" => tr!("Answer first whether your calls may be transcribed."),
        // i18n: a call with a teammate, you have said that your calls are not to be turned into text
        "transcription_off" => tr!("You turned transcription off."),
        // i18n: a call with a teammate, the organization does not turn calls into text
        "transcription_unavailable" => tr!("Your organization doesn’t transcribe calls."),
        // i18n: the question whether calls may be turned into text, which a newer app asks with other words
        "consent_text_outdated" => tr!("Update Pod to answer this."),
        // i18n: the text of a call, one of the two people in it has deleted it
        "transcript_deleted" | "transcript_not_found" => tr!("This transcript was deleted."),
        _ => return None,
    })
}

pub(super) fn name_rule() -> String {
    // i18n: Account, rule for a person's name
    tr!("A name has 1 to 80 visible characters.")
}

pub(super) fn bio_rule(most: usize) -> String {
    // i18n: Account, rule for the text a person writes about themselves; {} is a number such as 280
    tr!("A bio has up to {} visible characters.", most)
}
