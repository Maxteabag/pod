//! Where this computer keeps what it knows of an organization's people: one
//! folder for each account, so that everything goes when the account does.
//! No name of a file says who it is about.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::chat_key::UserId;
use crate::json::{Object, array, object};
use crate::org_client::{DirectChat, OrgKey, OrgMember, OrgProfile, chat_to_json, parse_direct_chats, parse_member, parse_profile};

/// The folder of one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place(PathBuf);

fn digest(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    hasher.finalize().iter().take(20).map(|byte| format!("{byte:02x}")).collect()
}

impl Place {
    pub fn new(root: &Path, org: &OrgKey, me: &UserId) -> Self {
        Self(root.join(digest(&[&org.org_id, &org.origin, me.wire()])))
    }

    pub fn folder(&self) -> &Path {
        &self.0
    }

    /// The chats and the people in them.
    pub fn list(&self) -> PathBuf {
        self.0.join("people.json")
    }

    pub fn outbox(&self) -> PathBuf {
        self.0.join("outbox.json")
    }

    pub fn talk(&self, with: &UserId) -> PathBuf {
        self.0.join(format!("{}{}.json", Self::TALKS, digest(&[with.wire()])))
    }

    /// A version of somebody's picture. Its earlier ones begin with
    /// [`Place::pictures_of`].
    pub fn picture(&self, of: &UserId, version: &str) -> PathBuf {
        self.0.join(format!("{}{}", self.pictures_of(of), digest(&[version])))
    }

    /// How the name of each chat's file begins.
    pub const TALKS: &'static str = "chat-";

    /// The files that wait with drafts.
    pub fn attached(&self) -> PathBuf {
        self.0.join("attached.json")
    }

    /// Which call this computer is in, as [`CallId::saved`] has it. An app
    /// that was gone for a moment finds its way back by it.
    ///
    /// [`CallId::saved`]: crate::org_client::CallId::saved
    pub fn call(&self) -> PathBuf {
        self.0.join("call.json")
    }

    /// How the name of each copy of a file begins that is to be sent.
    pub const FILES: &'static str = "file-";

    /// The copy of a file that is to be sent, by a name it is given.
    pub fn file(&self, id: &str) -> PathBuf {
        self.0.join(format!("{}{}", Self::FILES, digest(&[id])))
    }

    pub fn pictures_of(&self, of: &UserId) -> String {
        format!("picture-{}-", digest(&[of.wire()]))
    }
}

/// What the list and the pages about people show before a server answers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Saved {
    pub me: Option<OrgProfile>,
    pub chats: Vec<DirectChat>,
    pub members: Vec<OrgMember>,
}

fn member_to_json(member: &OrgMember) -> Object {
    let row = json!({
        "user_id": member.user.wire(), "display_name": member.name, "bio": member.bio, "role": member.role,
        "status": if member.active { "active" } else { "inactive" },
        "kind": if member.person { "human" } else { "service" },
        "groups": member.groups, "profile_revision": member.revision,
        "avatar_url": member.picture.as_ref().map(|version| crate::org_client::picture_link(version)),
    });
    row.as_object().cloned().unwrap_or_default()
}

impl Saved {
    pub fn to_json(&self) -> Value {
        let me = self.me.as_ref().map(|me| {
            let mut row = member_to_json(&me.member);
            row.insert("email".into(), json!(me.email));
            row
        });
        json!({
            "me": me,
            "dms": self.chats.iter().map(chat_to_json).collect::<Vec<_>>(),
            "members": self.members.iter().map(member_to_json).collect::<Vec<_>>(),
        })
    }

    pub fn from_json(saved: &Value) -> Self {
        let Some(saved) = saved.as_object() else { return Self::default() };
        Self {
            me: parse_profile(&object(saved, "me")),
            chats: parse_direct_chats(saved),
            members: array(saved, "members").iter().filter_map(|row| parse_member(row.as_object()?)).collect(),
        }
    }
}
