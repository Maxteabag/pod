//! Who can read an artifact: the sign on its card, and the sheet where its
//! owner decides. It is the same for what one's own computer keeps and for
//! what only an organization has.

use clarp_core::chat_key::UserId;
use clarp_core::i18n::{self, format};
use clarp_core::org_client::{ArtifactRole, Audience, CopiedFrom, OrgMember, Sharing};
use clarp_core::own_sharing::{OwnShare, ShareState, TakenOut};
use clarp_core::tr;
use clarp_core::versions::Author;

use crate::org_governance::readable_slug;
use crate::people::is_called;

mod names;
mod page;
mod sheet;
pub use names::namesakes;
pub use page::{Note, Offer, Page, Person, Seen, told};
pub use sheet::{Next, Reach, Reader, Sheet, audience_label, whoever_looks};

// i18n-screen: sharing an artifact

/// The sign on what others can read too. An artifact that nobody else can
/// read has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mark {
    /// Who can read it, for whoever looks closer. Empty once nobody can: then
    /// there are only the words.
    pub label: String,
    /// What the person has to know. Mostly there is nothing.
    pub words: String,
}

/// The sign on what an organization has. `owner`: the name of whoever it
/// belongs to, where that is somebody else.
pub fn mark(organization: &str, sharing: &Sharing, owner: &str) -> Option<Mark> {
    Some(Mark { label: label(organization, sharing, owner)?, words: String::new() })
}

/// The sign on what one's own computer has. `sharing`: who can read it, once
/// that is known. `other`: who changed it at the same time as the person.
pub fn own_mark(organization: &str, share: &OwnShare, sharing: Option<&Sharing>, owner: &str, other: Option<&Author>) -> Option<Mark> {
    if share.state == ShareState::Stopping && share.artifact_id.is_empty() {
        // It was never there, and will not be.
        return None;
    }
    let words = match share.state {
        // A change that is on its way is nobody's concern.
        ShareState::Live | ShareState::Sending { failed: false } => String::new(),
        // i18n: sign on a shared artifact: others can't see it, or its last change, because the organization was not reached
        ShareState::Sending { failed: true } => tr!("Not sent yet"),
        ShareState::Conflict { .. } => changed_too(other),
        ShareState::Stopping => will_stop(),
        // i18n: a chat with a teammate, in place of something they shared with you and then took back
        ShareState::Revoked => tr!("No longer shared with you"),
    };
    if share.state == ShareState::Revoked {
        return Some(Mark { label: String::new(), words });
    }
    // Nobody can read there what the organization does not have yet.
    let there = !share.artifact_id.is_empty();
    let label = match sharing.filter(|_| there) {
        Some(sharing) => label(organization, sharing, owner),
        None => there.then(|| somewhere(organization)),
    };
    match label {
        None if words.is_empty() => None,
        label => Some(Mark { label: label.unwrap_or_else(|| words.clone()), words }),
    }
}

fn will_stop() -> String {
    // i18n: of an artifact that was to be shared no more while the organization could not be reached
    tr!("Still shared, will stop when connected")
}

fn changed_too(other: Option<&Author>) -> String {
    match other {
        // i18n: sign on a shared artifact: you and {} (a person or an agent) changed the same words; you have to choose
        Some(author @ (Author::Member(name) | Author::Agent { name, .. })) if !name.is_empty() => tr!("Changed by {} too", crate::history::who(author)),
        // i18n: sign on a shared artifact: you changed the same words on this computer and on another device; you have to choose
        Some(Author::Me) => tr!("Changed elsewhere too"),
        // i18n: sign on a shared artifact: you and another person changed the same words; you have to choose
        _ => tr!("Changed by somebody else too"),
    }
}

fn label(organization: &str, sharing: &Sharing, owner: &str) -> Option<String> {
    // Whoever is in a chat sees who reads what stands in it.
    if sharing.audience == Audience::Room {
        return None;
    }
    // An older organization only says for whom it is, and can name nobody.
    let mine = sharing.my_role.is_none_or(|role| role == ArtifactRole::Owner);
    let nobody = sharing.audience == Audience::Named && sharing.readers.is_empty();
    if organization.is_empty() && !(nobody && mine) {
        return Some(somewhere(organization));
    }
    if !mine {
        // i18n: sign on an artifact that somebody shared with you; {0} is that person, {1} the organization's name
        return Some(if owner.is_empty() { somewhere(organization) } else { tr!("Shared by {0} in {1}", owner, organization) });
    }
    let readers = &sharing.readers[..];
    Some(match (&sharing.audience, readers) {
        // i18n: sign on an artifact you shared; {} is the organization's name
        (Audience::Everyone, _) => tr!("Shared with everyone in {}", organization),
        // i18n: sign on an artifact you shared; {0} is a person or a group, {1} the organization's name
        (Audience::Group(group), []) => tr!("Shared with {0} in {1}", readable_slug(group), organization),
        // i18n: sign on an artifact you shared; {0} is a group, {n} how many people were added besides, {1} the organization's name
        (Audience::Group(group), more) => tr!("Shared with {0} and {n} more person in {1}" | "Shared with {0} and {n} more people in {1}" % more.len(), readable_slug(group), organization),
        (_, []) => return None,
        // i18n: sign on an artifact you shared; {0} is a person or a group, {1} the organization's name
        (_, [only]) if !only.name.is_empty() => tr!("Shared with {0} in {1}", only.name, organization),
        // i18n: sign on an artifact you shared; {n} is how many people were added, {} the organization's name
        (_, all) => tr!("Shared with {n} person in {}" | "Shared with {n} people in {}" % all.len(), organization),
    })
}

fn somewhere(organization: &str) -> String {
    if organization.is_empty() {
        // i18n: sign on an artifact that your computer shares in an organization which this app isn't signed in to
        return tr!("Shared in an organization");
    }
    // i18n: sign on a shared artifact while it is not known with whom; {} is the organization's name
    tr!("Shared in {}", organization)
}

/// What say the person has in who reads an artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Say {
    /// Nobody else could read it, or those of the chat do that it belongs to.
    Nothing,
    /// Somebody else decides, and the person can see what.
    Look,
    Decide,
    /// It lies in a chat of two people, which stays closed to everybody else.
    /// Others can be given a copy.
    Copy,
}

impl Say {
    /// Of what an organization has, as far as it is known who reads it.
    pub fn of(sharing: Option<&Sharing>) -> Self {
        match sharing {
            Some(sharing) if sharing.audience != Audience::Room => if sharing.can_manage { Self::Decide } else { Self::Look },
            _ => Self::Nothing,
        }
    }

    /// Of what one's own computer could share, or does. `somewhere`: the
    /// person is signed in to an organization.
    pub fn of_own(share: Option<&OwnShare>, somewhere: bool) -> Self {
        match share {
            Some(share) if share.role != ArtifactRole::Owner => Self::Look,
            None if !somewhere => Self::Nothing,
            _ => Self::Decide,
        }
    }

    /// What leads there, in a menu.
    pub fn label(self) -> String {
        match self {
            Self::Nothing => String::new(),
            // i18n: menu of an artifact that somebody else shares: opens the list of people who can read it
            Self::Look => tr!("Who can read this"),
            // i18n: menu of an artifact: opens the sheet where you say who can read it (verb)
            Self::Decide => tr!("Share…"),
            // i18n: menu of something that was sent in a chat with a teammate: opens the sheet where you give others a copy of it (verb)
            Self::Copy => tr!("Share a copy…"),
        }
    }
}

/// What somebody may do with an artifact.
pub fn role_label(role: ArtifactRole) -> String {
    match role {
        // i18n: sharing an artifact, beside a person: they can read it and its earlier versions
        ArtifactRole::View => tr!("Can view"),
        // i18n: sharing an artifact, beside a person: they can also change it
        ArtifactRole::Edit => tr!("Can edit"),
        // i18n: sharing an artifact, beside the person it belongs to
        ArtifactRole::Owner => tr!("artifact" => "Owner"),
    }
}

/// Where a copy of something came from, and whether all of it is in there: a
/// sentence on each line. `name`: what somebody is called, and nothing where
/// that is not known.
pub fn copied(from: &CopiedFrom, me: &UserId, name: impl Fn(&UserId) -> String) -> String {
    let (mine, two) = (from.by == *me || from.with.as_ref() == Some(me), [Some(&from.by), from.with.as_ref()]);
    let others: Vec<String> = two.into_iter().flatten().filter(|user| *user != me).map(name).filter(|name| !name.is_empty()).collect();
    let chat = match &others[..] {
        // i18n: of an artifact that is a copy of something from a chat; {} is the person you have that chat with
        [other] if mine => tr!("Copied from your chat with {}", other),
        // i18n: of an artifact that is a copy of something from a chat of two other people; {0} is the one who shared it, {1} the other one
        [by, with] => tr!("Copied from {0}’s chat with {1}", by, with),
        // i18n: of an artifact that is a copy of something from a chat of two people whose names aren't known
        _ => tr!("Copied from a chat"),
    };
    // i18n: of an artifact that is a copy, under where it came from: whoever shared it took something out of it, or wrote something else there
    let parts = from.changed.then(|| tr!("Parts were changed or left out"));
    std::iter::once(chat).chain(parts).collect::<Vec<_>>().join("\n")
}

/// Who can be added, of those that were `found`: those the person `talks` to
/// first, as they talked last, and the others as they were found. What is
/// typed is looked for at once, before the organization has answered.
/// Whoever has it in their chat with the person is found, and not suggested.
pub fn suggestions<'a>(sheet: &Sheet, typed: &str, found: &'a [OrgMember], talks: &[UserId]) -> Vec<&'a OrgMember> {
    let typed = typed.trim();
    let has_it = |user: &UserId| typed.is_empty() && sheet.copied_with() == Some(user);
    let mut free: Vec<&OrgMember> = found
        .iter()
        .filter(|member| sheet.can_add(&member.user) && !has_it(&member.user) && is_called(&member.name, typed))
        .collect();
    // The order of the others stays as it is.
    free.sort_by_key(|member| talks.iter().position(|user| *user == member.user).unwrap_or(talks.len()));
    free
}

/// What a computer takes out of what it shares, as the person knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Private {
    Email,
    Phone,
    Key,
    Invitation,
    Path,
    Other,
}

impl Private {
    const ALL: [Self; 6] = [Self::Email, Self::Phone, Self::Key, Self::Invitation, Self::Path, Self::Other];

    fn of(kind: &str) -> Self {
        match kind {
            "email_address" => Self::Email,
            "international_phone" => Self::Phone,
            "private_key" | "bearer_token" | "org_token" | "api_secret_key" | "github_token" | "slack_token" | "aws_access_key" => Self::Key,
            "org_invitation" => Self::Invitation,
            "local_home_path" => Self::Path,
            _ => Self::Other,
        }
    }

    fn counted(self, n: u64) -> String {
        match self {
            // i18n: what was left out of a shared version; part of a list
            Self::Email => tr!("{n} email address" | "{n} email addresses" % n),
            // i18n: what was left out of a shared version; part of a list
            Self::Phone => tr!("{n} phone number" | "{n} phone numbers" % n),
            // i18n: what was left out of a shared version: a key, token or other sign-in secret; part of a list
            Self::Key => tr!("{n} key" | "{n} keys" % n),
            // i18n: what was left out of a shared version: a link that lets somebody into an organization; part of a list
            Self::Invitation => tr!("{n} invitation" | "{n} invitations" % n),
            // i18n: what was left out of a shared version: where a file lies in your home folder; part of a list
            Self::Path => tr!("{n} path on your computer" | "{n} paths on your computer" % n),
            // i18n: what was left out of a shared version, of a kind the app has no word for; part of a list
            Self::Other => tr!("{n} other private detail" | "{n} other private details" % n),
        }
    }

    fn several(self) -> String {
        match self {
            // i18n: what was left out of a shared version, without a number; part of a list
            Self::Email => tr!("email addresses"),
            // i18n: what was left out of a shared version, without a number; part of a list
            Self::Phone => tr!("phone numbers"),
            // i18n: what was left out of a shared version, without a number: keys, tokens and other sign-in secrets; part of a list
            Self::Key => tr!("keys"),
            // i18n: what was left out of a shared version, without a number: links that let somebody into an organization; part of a list
            Self::Invitation => tr!("invitations"),
            // i18n: what was left out of a shared version, without a number: where files lie in your home folder; part of a list
            Self::Path => tr!("paths on your computer"),
            // i18n: what was left out of a shared version, without a number, of kinds the app has no word for; part of a list
            Self::Other => tr!("other private details"),
        }
    }
}

/// What others do not see of it. None where they see all of it. It names what
/// is looked for and found, and promises nothing of anything else.
pub fn left_out(taken: &TakenOut) -> Option<String> {
    if taken.is_nothing() {
        return None;
    }
    let of = |one: Private| taken.kinds.iter().filter(move |(kind, _)| Private::of(kind) == one).map(|(_, count)| *count);
    let found: Vec<Private> = Private::ALL.into_iter().filter(|one| of(*one).next().is_some()).collect();
    let counted: Option<Vec<String>> = found.iter().map(|one| Some(one.counted(of(*one).sum::<Option<u64>>()?))).collect();
    let list = |items: &[String]| format::and_list(i18n::current(), items);
    let told = match counted.filter(|counted| !counted.is_empty()) {
        // i18n: after sharing an artifact; {} is a list such as "2 email addresses and 1 key". The second form is for several things
        Some(counted) => tr!("{} was left out of the shared version." | "{} were left out of the shared version." % taken.count, list(&counted)),
        None if found.is_empty() => {
            // i18n: after sharing an artifact; {n} is how many keys, addresses and the like were taken out
            tr!("{n} private detail was left out of the shared version." | "{n} private details were left out of the shared version." % taken.count)
        }
        None => {
            let what: Vec<String> = found.iter().map(|one| one.several()).collect();
            // i18n: after sharing an artifact; {n} is how many keys, addresses and the like were taken out, {} names them, such as "email addresses and keys"
            tr!("{n} private detail was left out of the shared version: {}." | "{n} private details were left out of the shared version: {}." % taken.count, list(&what))
        }
    };
    // i18n: after sharing an artifact, behind what was left out of what others see
    Some(format!("{told} {}", tr!("Your own copy is unchanged.")))
}
