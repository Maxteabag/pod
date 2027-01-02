//! Which chat something belongs to: a pane, a draft, an unread mark, a call.
//!
//! An agent's chat lives on a Host, which knows it by its session. A
//! teammate's chat lives in an organization, and no Host may learn who that is
//! or what is written there. The two are therefore different types: a function
//! that talks to a Host takes a [`Session`], and nothing turns a teammate into
//! one. A [`UserId`] has no way to become text outside this crate, where only
//! the organization's own requests and this computer's saved state read it.
//!
//! ```compile_fail
//! # use clarp_core::chat_key::{Session, UserId};
//! fn stop_agent(_: &Session) {}
//! stop_agent(&UserId::new("usr_bob").unwrap());
//! ```
//! ```compile_fail
//! # use clarp_core::chat_key::UserId;
//! let named: String = UserId::new("usr_bob").unwrap().to_string();
//! ```
//! ```compile_fail
//! # use clarp_core::chat_key::UserId;
//! let text: &str = &UserId::new("usr_bob").unwrap();
//! ```

use std::borrow::Borrow;
use std::collections::HashMap;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::json::{Object, string};
use crate::org_client::OrgKey;
use crate::panes::Content;

/// How the window names a teammate's chat, followed by a number that means
/// nothing outside this run of the app ([`Handles`]).
const HANDLE: &str = "teammate:";

/// Whether the window's text names a teammate's chat: what no Host is told.
pub fn names_teammate(text: &str) -> bool {
    text.starts_with(HANDLE)
}

/// How the window names an artifact an organization keeps, followed by a
/// number that means nothing outside this run of the app.
pub const SHARED: &str = "shared:";

/// Whether the window's text names an artifact an organization keeps.
pub fn names_shared(text: &str) -> bool {
    text.starts_with(SHARED)
}

/// Whether the window's text names what no Host has and none is asked about:
/// a teammate's chat, or an artifact of an organization.
pub fn only_here(text: &str) -> bool {
    names_teammate(text) || names_shared(text)
}

/// How the window names the pane that holds the artifact panel.
const ARTIFACT: &str = "artifact:panel";

/// A chat on a Host, by the name its Host has for it: an agent's session, a
/// room of two agents (`pair:…`), or either on another paired Host
/// (`@server/…`). Empty where no such chat is meant, which everything that
/// takes one reads as "nothing to do".
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Session(Arc<str>);

impl Session {
    /// Empty for text that names a teammate's chat, so that it opens and
    /// sends nothing.
    pub fn new(text: &str) -> Self {
        Self(if names_teammate(text) { "" } else { text }.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new("")
    }
}

impl Deref for Session {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for Session {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// A map keyed by sessions can be asked with the text a Host sent.
impl Borrow<str> for Session {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl PartialEq<str> for Session {
    fn eq(&self, other: &str) -> bool {
        &*self.0 == other
    }
}

impl PartialEq<&str> for Session {
    fn eq(&self, other: &&str) -> bool {
        &*self.0 == *other
    }
}

impl PartialEq<String> for Session {
    fn eq(&self, other: &String) -> bool {
        &*self.0 == other.as_str()
    }
}

impl PartialEq<Session> for str {
    fn eq(&self, other: &Session) -> bool {
        other == self
    }
}

impl PartialEq<Session> for &str {
    fn eq(&self, other: &Session) -> bool {
        other == *self
    }
}

impl PartialEq<Session> for String {
    fn eq(&self, other: &Session) -> bool {
        other == self
    }
}

/// A name for something, from which nobody reads what it is.
fn name_of(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    hex(hasher.finalize())
}

impl OrgKey {
    /// What this computer files under for the organization.
    pub fn local_name(&self) -> String {
        name_of(&["organization", &self.org_id, &self.origin])[..24].to_owned()
    }
}

/// A person in one organization, by the ID it has for them. Two organizations
/// can use the same ID, so it says who somebody is only beside an [`OrgKey`].
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UserId(Arc<str>);

impl UserId {
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_graphic())).then(|| Self(text.into()))
    }

    /// For the organization that gave the ID, and for what this computer saves.
    pub(crate) fn wire(&self) -> &str {
        &self.0
    }
}

/// Tells two people apart in a message without saying who they are.
impl fmt::Debug for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UserId(#{})", &hex(Sha256::digest(self.0.as_bytes()))[..8])
    }
}

/// One chat: with an agent, or with a teammate.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChatKey {
    Agent(Session),
    Teammate { org: OrgKey, user: UserId },
}

impl ChatKey {
    /// The agent's chat, or none for an empty session.
    pub fn agent(session: &Session) -> Option<Self> {
        (!session.is_empty()).then(|| Self::Agent(session.clone()))
    }

    /// What a Host knows the chat by: empty for a teammate's.
    pub fn session(&self) -> Session {
        match self {
            Self::Agent(session) => session.clone(),
            Self::Teammate { .. } => Session::default(),
        }
    }

    pub fn is_teammate(&self) -> bool {
        matches!(self, Self::Teammate { .. })
    }

    /// Where this computer keeps the chat's draft in its settings. An agent's
    /// is under its Host (`host`, the address or the paired Host's ID) as it
    /// always was. A teammate's is under the organization and the member who
    /// is signed in there, `me`: whoever signs in after them finds nothing.
    pub fn draft_scope(&self, host: &str, me: Option<&UserId>) -> String {
        match self {
            Self::Agent(session) => crate::settings::draft_scope_key(host, session),
            Self::Teammate { org, user } => {
                let of_org = org.local_name();
                let draft = name_of(&["draft", &of_org, me.map_or("", UserId::wire), user.wire()]);
                format!("composerDrafts/{of_org}{}", &draft[of_org.len()..])
            }
        }
    }

    /// What this computer files under for a teammate's chat, which says
    /// neither the organization nor the person. It begins with the
    /// organization's, so that all of it is found when the person leaves.
    /// None for an agent's, whose things are filed under its Host.
    pub fn local_name(&self) -> Option<String> {
        let Self::Teammate { org, user } = self else { return None };
        let of_org = org.local_name();
        let person = name_of(&["teammate", &of_org, user.wire()]);
        Some(format!("{of_org}{}", &person[of_org.len()..]))
    }

    /// As a saved layout holds it. A teammate has fields of their own beside
    /// an empty session, which an older version reads as a pane without a chat.
    pub(crate) fn save(&self, into: &mut Object) {
        match self {
            Self::Agent(session) => {
                into.insert("session".into(), json!(session.as_str()));
            }
            Self::Teammate { org, user } => {
                into.insert("session".into(), json!(""));
                into.insert("teammate".into(), json!({"org": org.org_id, "origin": org.origin, "user": user.wire()}));
            }
        }
    }

    pub(crate) fn saved(from: &Value) -> Option<Self> {
        if let Some(teammate) = from.get("teammate").and_then(Value::as_object) {
            let org = OrgKey::new(&string(teammate, "org"), &string(teammate, "origin"));
            let user = UserId::new(&string(teammate, "user"))?;
            return (!org.org_id.is_empty() && !org.origin.is_empty()).then_some(Self::Teammate { org, user });
        }
        Self::agent(&Session::new(from.get("session").and_then(Value::as_str).unwrap_or_default()))
    }
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The names the window's markup has for chats. It can only hold text: an
/// agent's chat is its session there, and a teammate's a number given in this
/// run of the app, which names nobody.
#[derive(Debug, Default)]
pub struct Handles {
    teammates: Vec<ChatKey>,
    numbers: HashMap<ChatKey, usize>,
}

impl Handles {
    /// What a pane shows, empty for one without a chat.
    pub fn content(&mut self, content: &Content) -> String {
        match content {
            Content::Empty => String::new(),
            Content::Chat(chat) => self.text(chat),
            Content::Artifact => ARTIFACT.to_owned(),
        }
    }

    pub fn text(&mut self, chat: &ChatKey) -> String {
        match chat {
            ChatKey::Agent(session) => session.to_string(),
            ChatKey::Teammate { .. } => {
                let number = self.numbers.get(chat).copied().unwrap_or_else(|| {
                    self.teammates.push(chat.clone());
                    self.numbers.insert(chat.clone(), self.teammates.len() - 1);
                    self.teammates.len() - 1
                });
                format!("{HANDLE}{number}")
            }
        }
    }

    /// The chat the markup means. Text that names none opens nothing.
    pub fn read(&self, text: &str) -> Option<ChatKey> {
        match text.strip_prefix(HANDLE) {
            Some(number) => self.teammates.get(number.parse::<usize>().ok()?).cloned(),
            None if text == ARTIFACT => None,
            None => ChatKey::agent(&Session::new(text)),
        }
    }
}
