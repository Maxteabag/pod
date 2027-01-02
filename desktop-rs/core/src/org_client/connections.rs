//! The organizations this computer is connected to. One is on screen, and the
//! others keep their own account and session beside it.
//!
//! An organization is an ID at an address. A server can claim any ID, so an ID
//! alone never selects a session. settings.json keeps the list, without
//! secrets, under `org/connections`; the keys for a single organization name
//! the one on screen, which is also what a version that knows only one reads.

use std::fmt;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use url::Url;

use crate::chat_key::UserId;
use crate::json::{Object, string};
use crate::settings::{Settings, replace};

use super::http::encode_segment;
use super::{
    ORG_ACCESS_TOKEN_KEY, ORG_BASE_URL_KEY, ORG_DEVICE_ID_KEY, ORG_ID_KEY,
    ORG_NAME_KEY, ORG_REFRESH_TOKEN_KEY, ORG_ROLE_KEY, ORG_SCIM_TOKEN_KEY, ORG_USER_ID_KEY,
    OrgAuthSession, OrgRefreshResult, address_or_default, keeps_secrets, normalize_org_base_url,
};

#[cfg(test)]
mod tests;

pub const ORG_CONNECTIONS_KEY: &str = "org/connections";

/// How many colours tell organizations apart.
pub const ORG_COLORS: usize = 8;

/// The one form of an address: without an account, a default port, a query or
/// a closing slash. A path stays, since a server can live under one.
pub fn canonical_origin(base_url: &str) -> String {
    let typed = normalize_org_base_url(base_url);
    let Ok(mut url) = Url::parse(&typed) else { return typed };
    if !url.has_host() {
        return typed;
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    normalize_org_base_url(url.as_str())
}

/// Which organization: its ID and the address that vouches for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OrgKey {
    pub org_id: String,
    pub origin: String,
}

impl OrgKey {
    pub fn new(org_id: &str, base_url: &str) -> Self {
        Self { org_id: org_id.trim().to_owned(), origin: canonical_origin(base_url) }
    }

    /// The name one of its secrets has in the credential store. The address is
    /// part of it: another server that claims the ID gets a name of its own.
    pub fn credential(&self, name: &str) -> String {
        let mut origin = String::with_capacity(self.origin.len());
        for byte in self.origin.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~:/[]%".contains(&byte) {
                origin.push(byte as char);
            } else {
                origin.push_str(&format!("%{byte:02X}"));
            }
        }
        format!("org.{}.{name}@{origin}", encode_segment(&self.org_id))
    }
}

/// `org-alpha@https://alpha.example.test`: what a control or a command names.
impl fmt::Display for OrgKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", encode_segment(&self.org_id), self.origin)
    }
}

/// One organization, the member's account there and its session.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct OrgConnection {
    pub base_url: String,
    pub access_token: String,
    pub refresh_token: String,
    pub org_name: String,
    pub org_id: String,
    pub user_id: String,
    pub role: String,
    pub device_id: String,
    pub scim_token: String,
    /// Below `ORG_COLORS`, for as long as the member belongs to it.
    pub color: Option<usize>,
}

/// Without the secrets: this ends up in messages.
impl fmt::Debug for OrgConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrgConnection")
            .field("key", &self.key())
            .field("user_id", &self.user_id)
            .field("role", &self.role)
            .field("device_id", &self.device_id)
            .field("color", &self.color)
            .field("has_session", &self.has_session())
            .finish_non_exhaustive()
    }
}

impl OrgConnection {
    pub fn key(&self) -> OrgKey {
        OrgKey::new(&self.org_id, &self.base_url)
    }

    /// Whether an account belongs to it. Otherwise it is only an address.
    pub fn is_member(&self) -> bool {
        !self.user_id.is_empty()
    }

    pub fn has_secrets(&self) -> bool {
        !self.access_token.is_empty() || !self.refresh_token.is_empty() || !self.scim_token.is_empty()
    }

    /// Whether the member is signed in. An older version joined at any
    /// address; where others can read what is sent, that counts no more.
    pub fn has_session(&self) -> bool {
        !self.access_token.trim().is_empty() && keeps_secrets(&self.effective_base_url())
    }

    pub fn effective_base_url(&self) -> String {
        address_or_default(&self.base_url)
    }

    /// Takes the secrets as an older version stored them, all in one entry.
    pub fn apply_secrets_json(&mut self, raw: &str) -> bool {
        let Ok(Value::Object(kept)) = serde_json::from_str::<Value>(raw) else { return false };
        self.access_token = string(&kept, "access_token");
        self.refresh_token = string(&kept, "refresh_token");
        self.scim_token = string(&kept, "scim_token");
        true
    }

    pub fn is_org_admin(&self) -> bool {
        matches!(self.role.as_str(), "org_owner" | "org_admin")
    }

    pub fn is_org_owner(&self) -> bool {
        self.role == "org_owner"
    }

    /// Whether a session of `other` is also this one's.
    pub fn same_account(&self, other: &Self) -> bool {
        self.is_member()
            && self.key() == other.key()
            && self.user_id == other.user_id
            && self.device_id == other.device_id
    }

    fn take_session(&mut self, from: &Self) {
        self.access_token.clone_from(&from.access_token);
        self.refresh_token.clone_from(&from.refresh_token);
        self.scim_token.clone_from(&from.scim_token);
    }

    fn from_entry(entry: &Object) -> Self {
        Self {
            base_url: normalize_org_base_url(&string(entry, "base_url")),
            org_id: string(entry, "org_id"),
            org_name: string(entry, "name"),
            user_id: string(entry, "user_id"),
            role: string(entry, "role"),
            device_id: string(entry, "device_id"),
            color: entry.get("color").and_then(Value::as_u64).and_then(|color| color.try_into().ok()),
            ..Self::default()
        }
    }

    fn entry(&self) -> Object {
        let base = normalize_org_base_url(&self.base_url);
        let fields = [
            ("org_id", Value::from(self.org_id.as_str())),
            ("base_url", Value::from(base)),
            ("name", Value::from(self.org_name.as_str())),
            ("user_id", Value::from(self.user_id.as_str())),
            ("role", Value::from(self.role.as_str())),
            ("device_id", Value::from(self.device_id.as_str())),
            ("color", Value::from(self.color)),
        ];
        fields.map(|(key, value)| (key.to_owned(), value)).into_iter().collect()
    }

    /// The organization on screen, and the only one an older version knew. It
    /// kept the secrets here too.
    fn on_screen(settings: &Settings) -> Self {
        let text = |key| settings.string(key, "");
        let mut found = Self {
            base_url: normalize_org_base_url(&text(ORG_BASE_URL_KEY)),
            access_token: text(ORG_ACCESS_TOKEN_KEY),
            refresh_token: text(ORG_REFRESH_TOKEN_KEY),
            org_name: text(ORG_NAME_KEY),
            org_id: text(ORG_ID_KEY),
            user_id: text(ORG_USER_ID_KEY),
            role: text(ORG_ROLE_KEY),
            device_id: text(ORG_DEVICE_ID_KEY),
            scim_token: text(ORG_SCIM_TOKEN_KEY),
            color: None,
        };
        if found.base_url.is_empty() && (found.is_member() || found.has_secrets()) {
            found.base_url = address_or_default("");
        }
        found
    }

    fn show(&self, values: &mut Map<String, Value>) {
        let base = normalize_org_base_url(&self.base_url);
        for (key, value) in [
            (ORG_BASE_URL_KEY, base.as_str()),
            (ORG_NAME_KEY, &self.org_name),
            (ORG_ID_KEY, &self.org_id),
            (ORG_USER_ID_KEY, &self.user_id),
            (ORG_ROLE_KEY, &self.role),
            (ORG_DEVICE_ID_KEY, &self.device_id),
            // Never in plain text, and not left over from an older version.
            (ORG_ACCESS_TOKEN_KEY, ""),
            (ORG_REFRESH_TOKEN_KEY, ""),
            (ORG_SCIM_TOKEN_KEY, ""),
        ] {
            replace(values, key, (!value.is_empty()).then(|| Value::from(value)));
        }
    }
}

/// Whose account this computer has in an organization. They may have to sign
/// in again.
pub fn member_in(settings: &Settings, org: &OrgKey) -> Option<UserId> {
    let listed = entries(settings.values()).into_iter().map(|entry| OrgConnection::from_entry(&entry));
    let found = listed.chain([OrgConnection::on_screen(settings)]).find(|known| known.is_member() && known.key() == *org)?;
    UserId::new(&found.user_id)
}

/// Every organization, in the order they were joined.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgConnections {
    /// The one on screen. Without an account it is an address somebody looks
    /// at, and gone when they look elsewhere.
    pub active: OrgConnection,
    /// Memberships only.
    others: Vec<OrgConnection>,
    /// How many of them come before the one on screen.
    place: usize,
}

impl From<OrgConnection> for OrgConnections {
    fn from(active: OrgConnection) -> Self {
        Self { active, ..Self::default() }
    }
}

impl OrgConnections {
    pub fn load(settings: &Settings) -> Self {
        let mut others: Vec<OrgConnection> = Vec::new();
        for entry in entries(settings.values()) {
            let listed = OrgConnection::from_entry(&entry);
            if listed.is_member() && !listed.base_url.is_empty() && !others.iter().any(|c| c.key() == listed.key()) {
                others.push(listed);
            }
        }
        let mut active = OrgConnection::on_screen(settings);
        let key = active.key();
        // Without an account, the address alone says which one it is.
        let at = others.iter().position(|c| c.key() == key || (!active.is_member() && c.key().origin == key.origin));
        let place = at.unwrap_or(others.len());
        if at.is_some() {
            let listed = others.remove(place);
            if active.is_member() {
                active.color = listed.color;
            } else if listed.key() != key {
                active = listed;
            }
        }
        let mut found = Self { active, others, place };
        found.color_all();
        found
    }

    /// Reads the list again. An account that is still the same keeps the
    /// session it has here. True when the settings held one in plain text, as
    /// an older version left it: `save` takes it out of them.
    pub fn reload(&mut self, settings: &Settings) -> bool {
        let before = std::mem::replace(self, Self::load(settings));
        let plain = self.active.has_secrets();
        for known in before.all() {
            self.restore(known);
        }
        plain
    }

    /// Gives an account without a session the one that was kept for it. An
    /// older version may not have stored whose it is.
    pub fn restore(&mut self, kept: &OrgConnection) -> bool {
        let waiting = self
            .find_mut(&kept.key())
            .filter(|c| !c.has_session() && c.user_id == kept.user_id && c.device_id == kept.device_id);
        let Some(waiting) = waiting else { return false };
        waiting.take_session(kept);
        waiting.has_secrets()
    }

    /// Writes the one on screen: its account to the list, and that it is the
    /// one on screen. The rest of the list stays as the file has it.
    pub fn save(&mut self, settings: &mut Settings) {
        self.write(None, None, settings);
    }

    fn write(&mut self, left: Option<OrgKey>, gone: Option<OrgKey>, settings: &mut Settings) {
        self.color_all();
        let left = left.and_then(|key| self.others.iter().find(|c| c.key() == key));
        let change = |values: &mut Map<String, Value>| {
            let mut list = entries(values);
            let key_of = |entry: &Object| OrgConnection::from_entry(entry).key();
            let ended = (!self.active.is_member()).then(|| self.active.key());
            list.retain(|entry| {
                let key = Some(key_of(entry));
                key != gone && key != ended
            });
            for changed in left.into_iter().chain([&self.active]).filter(|c| c.is_member()) {
                match list.iter_mut().find(|entry| key_of(entry) == changed.key()) {
                    Some(entry) => *entry = changed.entry(),
                    None => list.push(changed.entry()),
                }
            }
            let list: Vec<_> = list.into_iter().map(Value::Object).collect();
            replace(values, ORG_CONNECTIONS_KEY, (!list.is_empty()).then_some(Value::Array(list)));
            self.active.show(values);
        };
        let mut next = settings.values().clone();
        change(&mut next);
        if next != *settings.values() {
            settings.edit(change);
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &OrgConnection> {
        let (before, after) = self.others.split_at(self.place.min(self.others.len()));
        let active = (!self.active.base_url.is_empty()).then_some(&self.active);
        before.iter().chain(active).chain(after)
    }

    pub fn get(&self, key: &OrgKey) -> Option<&OrgConnection> {
        self.all().find(|c| c.key() == *key)
    }

    fn find_mut(&mut self, key: &OrgKey) -> Option<&mut OrgConnection> {
        std::iter::once(&mut self.active).chain(&mut self.others).find(|c| c.key() == *key)
    }

    /// The membership at an address, also when it was made before the
    /// organization's ID was known.
    pub fn member_at(&self, origin: &str, user_id: &str, org_id: &str) -> Option<&OrgConnection> {
        let origin = canonical_origin(origin);
        self.all().find(|c| {
            c.is_member() && c.user_id == user_id && c.key().origin == origin && (org_id.is_empty() || c.org_id == org_id)
        })
    }

    /// Brings another membership on screen. The one that leaves keeps its
    /// session, and an address without an account is dropped.
    pub fn switch_to(&mut self, key: &OrgKey, settings: &mut Settings) -> bool {
        if self.active.key() == *key || !self.others.iter().any(|c| c.key() == *key) {
            return false;
        }
        let left = self.leave();
        if let Some(next) = self.take(key) {
            self.active = next;
        }
        self.write(left, None, settings);
        true
    }

    /// Shows an address: the membership there, or a page to sign in on.
    pub fn go_to(&mut self, base_url: &str, settings: &mut Settings) -> bool {
        let base_url = normalize_org_base_url(base_url);
        let origin = canonical_origin(&base_url);
        if origin.is_empty() || self.active.key().origin == origin {
            return false;
        }
        if let Some(known) = self.others.iter().map(OrgConnection::key).find(|key| key.origin == origin) {
            return self.switch_to(&known, settings);
        }
        let left = self.leave();
        self.active.base_url = base_url;
        self.write(left, None, settings);
        true
    }

    /// A session somebody just got. An account that was signed in to the same
    /// organization before gives way to it.
    pub fn sign_in(
        &mut self,
        base_url: &str,
        org_id: &str,
        name: &str,
        session: &OrgAuthSession,
        settings: &mut Settings,
    ) {
        let mut next = OrgConnection {
            base_url: address_or_default(base_url),
            org_id: org_id.trim().to_owned(),
            org_name: name.trim().to_owned(),
            user_id: session.user.id.clone(),
            role: session.user.role.clone(),
            device_id: session.device_id.clone(),
            access_token: session.access_token.clone(),
            refresh_token: session.refresh_token.clone(),
            ..Default::default()
        };
        // The page may have asked the address who it is already.
        if next.org_id.is_empty() && self.active.key().origin == next.key().origin {
            next.org_id.clone_from(&self.active.org_id);
        }
        let key = next.key();
        let (left, known) = if self.active.key() == key {
            (None, Some(std::mem::take(&mut self.active)))
        } else {
            (self.leave(), self.take(&key))
        };
        if let Some(known) = known {
            next.color = known.color;
            if next.org_name.is_empty() {
                next.org_name = known.org_name;
            }
            if next.user_id == known.user_id {
                next.scim_token = known.scim_token;
            }
        }
        self.active = next;
        self.write(left, None, settings);
    }

    /// Ends the session on screen and returns it as it was. The page stays, so
    /// that the member can sign in there again.
    pub fn sign_out(&mut self, settings: &mut Settings) -> OrgConnection {
        let page = OrgConnection {
            base_url: self.active.base_url.clone(),
            org_id: self.active.org_id.clone(),
            org_name: self.active.org_name.clone(),
            ..Default::default()
        };
        self.place = self.others.len();
        let left = std::mem::replace(&mut self.active, page);
        self.write(None, None, settings);
        left
    }

    /// Takes an organization off this computer, and returns it with the session
    /// that is still to be ended there. When it was on screen, the next one is.
    pub fn forget(&mut self, key: &OrgKey, settings: &mut Settings) -> Option<OrgConnection> {
        let gone = if self.active.key() == *key {
            let next = self.others.get(self.place).or(self.others.last()).map(OrgConnection::key);
            let gone = std::mem::take(&mut self.active);
            if let Some(next) = next.and_then(|next| self.take(&next)) {
                self.active = next;
            }
            gone
        } else {
            let at = self.others.iter().position(|c| c.key() == *key)?;
            self.place -= usize::from(at < self.place);
            self.others.remove(at)
        };
        self.write(None, Some(key.clone()), settings);
        Some(gone)
    }

    /// Clears the screen. A membership goes back to its place in the list.
    fn leave(&mut self) -> Option<OrgKey> {
        let left = std::mem::take(&mut self.active);
        let kept = left.is_member().then(|| left.key());
        if kept.is_some() {
            self.others.insert(self.place.min(self.others.len()), left);
        }
        self.place = self.others.len();
        kept
    }

    /// Takes a membership out of the list, to be shown at the same place.
    fn take(&mut self, key: &OrgKey) -> Option<OrgConnection> {
        self.place = self.others.iter().position(|c| c.key() == *key)?;
        Some(self.others.remove(self.place))
    }

    /// Takes the ID and name the server on screen gives. False when somebody
    /// is signed in and the server now claims to be another organization.
    pub fn identify(&mut self, org_id: &str, name: &str, settings: &mut Settings) -> bool {
        let (org_id, name) = (org_id.trim(), name.trim());
        let before = self.active.clone();
        if before.is_member() && !before.org_id.is_empty() && !org_id.is_empty() && before.org_id != org_id {
            return false;
        }
        if !org_id.is_empty() {
            self.active.org_id = org_id.to_owned();
        }
        if !name.is_empty() {
            self.active.org_name = name.to_owned();
        }
        let (old, key) = (before.key(), self.active.key());
        if old != key && self.active.is_member() {
            // Another account of the same organization gives way, as in `sign_in`.
            if let Some(at) = self.others.iter().position(|c| c.key() == key) {
                self.others.remove(at);
                self.place -= usize::from(at < self.place);
            }
        }
        self.write(None, (old != key).then_some(old), settings);
        true
    }

    /// Puts renewed access where it was asked for: the refresh token that was
    /// spent must still be the one held there.
    pub fn renew(&mut self, key: &OrgKey, spent: &str, renewed: OrgRefreshResult) -> bool {
        if spent.is_empty() || renewed.access_token.trim().is_empty() || renewed.refresh_token.trim().is_empty() {
            return false;
        }
        let Some(held) = self.find_mut(key).filter(|c| c.refresh_token == spent) else { return false };
        held.access_token = renewed.access_token;
        held.refresh_token = renewed.refresh_token;
        true
    }

    /// The organization takes this session no longer, and gives no new access
    /// for it. The membership stays, to sign in there again.
    pub fn expire(&mut self, key: &OrgKey, refused: &str) -> bool {
        let Some(held) = self.find_mut(key).filter(|c| c.refresh_token == refused) else { return false };
        held.access_token.clear();
        held.refresh_token.clear();
        true
    }

    /// A colour for every membership, and one of its own while there are
    /// enough. The ID chooses it first, so that it is mostly the same on every
    /// computer.
    fn color_all(&mut self) {
        let mut used = [false; ORG_COLORS];
        let place = self.place.min(self.others.len());
        let (before, after) = self.others.split_at_mut(place);
        let active = self.active.is_member().then_some(&mut self.active);
        let mut waiting = Vec::new();
        for connection in before.iter_mut().chain(active).chain(after) {
            match connection.color {
                Some(color) if color < ORG_COLORS && (!used[color] || used.iter().all(|used| *used)) => used[color] = true,
                _ => waiting.push(connection),
            }
        }
        for connection in waiting {
            let first = usize::from(Sha256::digest(connection.org_id.as_bytes())[0]) % ORG_COLORS;
            let free = (0..ORG_COLORS).map(|step| (first + step) % ORG_COLORS).find(|color| !used[*color]);
            let color = free.or(connection.color.filter(|color| *color < ORG_COLORS)).unwrap_or(first);
            used[color] = true;
            connection.color = Some(color);
        }
    }
}

/// The saved list. A row that cannot be read is no organization.
fn entries(values: &Map<String, Value>) -> Vec<Object> {
    let list = values.get(ORG_CONNECTIONS_KEY).and_then(Value::as_array);
    list.into_iter().flatten().filter_map(|entry| entry.as_object().cloned()).collect()
}
