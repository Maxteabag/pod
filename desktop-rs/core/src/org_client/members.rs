//! The people of an organization: one's own profile there, the directory of
//! its members, and the devices one is signed in on.

use std::fmt;

use serde_json::{Map, Value, json};
use url::Url;

use crate::chat_key::UserId;
use crate::json::{Object, array, boolean, integer, object, string};

use super::failure::{bio_rule, name_rule};
use super::http::encode_segment;
use super::parse::{opt_string, string_vec};
use super::{OrgApiBuilder, OrgApiRequest, OrgPeerCard, OwnSettings, parse_own_settings};

/// Characters a name can have.
pub const NAME_LIMIT: usize = 80;
/// Characters a bio can have where the organization does not say it.
const BIO_LIMIT: usize = 280;

/// What a server can do beyond rooms and artifacts, as it says itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OrgAbilities {
    pub profiles: bool,
    pub direct_messages: bool,
    pub calls: bool,
    pub transcripts: bool,
    pub artifact_refs: bool,
    /// A copy of something from a chat can be given to others.
    pub artifact_copies: bool,
    /// A computer stays in when the device on which it was allowed is signed
    /// out, unless that one is lost or stolen.
    pub spares_computers: bool,
    /// It hears which agent does something in an app, and whose words led to
    /// that. What nobody says of it, it takes for the person's own.
    pub hears_agents: bool,
    /// The largest file it takes, where it says so.
    pub media_bytes: Option<u64>,
    /// How many characters somebody can say about themselves, where it says
    /// so.
    pub bio_chars: Option<usize>,
}

impl OrgAbilities {
    pub fn bio_limit(&self) -> usize {
        self.bio_chars.unwrap_or(BIO_LIMIT)
    }
}

impl OrgPeerCard {
    pub fn abilities(&self) -> OrgAbilities {
        let can = |what: &str| self.capabilities.iter().any(|named| named == what);
        OrgAbilities {
            profiles: can("member_profiles"),
            direct_messages: can("direct_messages"),
            calls: can("calls"),
            transcripts: can("call_transcripts"),
            artifact_refs: can("artifact_refs"),
            artifact_copies: can("artifact_copies"),
            spares_computers: can("stolen_devices"),
            hears_agents: can("acts_by_agent"),
            media_bytes: self.media_bytes,
            bio_chars: self.bio_chars.and_then(|most| usize::try_from(most).ok()),
        }
    }
}

/// A person as the other members see them.
#[derive(Clone, PartialEq, Eq)]
pub struct OrgMember {
    pub user: UserId,
    pub name: String,
    pub bio: String,
    pub role: String,
    pub groups: Vec<String>,
    /// False for somebody who has left.
    pub active: bool,
    /// False for a member that is a service and has no chat.
    pub person: bool,
    /// Which version of their picture is theirs now, if they have one.
    pub picture: Option<String>,
    pub revision: i64,
}

impl OrgMember {
    /// Somebody the organization does not have.
    pub fn nobody(user: UserId) -> Self {
        let (name, bio, role) = Default::default();
        Self { user, name, bio, role, groups: Vec::new(), active: false, person: true, picture: None, revision: 0 }
    }
}

/// Without who they are: this ends up in messages.
impl fmt::Debug for OrgMember {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrgMember")
            .field("user", &self.user)
            .field("role", &self.role)
            .field("active", &self.active)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

/// One's own profile. A change of it names the revision it was made from.
#[derive(Clone, PartialEq, Eq)]
pub struct OrgProfile {
    pub member: OrgMember,
    pub email: String,
    /// None where the organization does not know them.
    pub settings: Option<OwnSettings>,
}

impl fmt::Debug for OrgProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrgProfile").field("member", &self.member).finish_non_exhaustive()
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProfileChange {
    pub name: Option<String>,
    pub bio: Option<String>,
}

impl ProfileChange {
    pub fn is_empty(&self) -> bool {
        self.name.is_none() && self.bio.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgMemberPage {
    pub members: Vec<OrgMember>,
    /// Where the next page begins, if there is one.
    pub next: Option<String>,
}

/// A device one is signed in on.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct OrgDevice {
    pub id: String,
    pub name: String,
    /// `app`, `host` or `unknown`.
    pub kind: String,
    /// The one that asks.
    pub current: bool,
    pub approved: bool,
    /// From when on it may read direct messages: 0 for all of them, none
    /// until it is allowed to.
    pub private_from_ms: Option<i64>,
    pub created_at: i64,
}

impl fmt::Debug for OrgDevice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrgDevice")
            .field("kind", &self.kind)
            .field("current", &self.current)
            .field("approved", &self.approved)
            .finish_non_exhaustive()
    }
}

impl OrgDevice {
    /// Whether somebody has to allow it to read direct messages.
    pub fn waits(&self) -> bool {
        self.kind == "app" && !self.approved
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberChange {
    Profile,
    Role,
    Joined,
    Left,
    /// Something a later server has a word for.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgMemberChange {
    pub user: UserId,
    pub revision: i64,
    pub change: MemberChange,
}

pub(super) fn member_change(data: &Object) -> Option<OrgMemberChange> {
    Some(OrgMemberChange {
        user: UserId::new(&string(data, "user_id"))?,
        revision: integer(data, "profile_revision"),
        change: match string(data, "change").as_str() {
            "profile" => MemberChange::Profile,
            "role" => MemberChange::Role,
            "joined" => MemberChange::Joined,
            "left" => MemberChange::Left,
            _ => MemberChange::Other,
        },
    })
}

/// What is not seen, or turns around what is beside it: one name could pass
/// for another by it. The server refuses the same ones. The joiner inside an
/// emoji is not among them.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// The name as it will be saved, or what is wrong with it.
pub fn check_name(text: &str) -> Result<String, String> {
    let name = text.trim();
    let fits = (1..=NAME_LIMIT).contains(&name.chars().count()) && !name.chars().any(hidden);
    if fits { Ok(name.to_owned()) } else { Err(name_rule()) }
}

/// The bio as it will be saved. It can have lines, and be empty. `most`: how
/// many characters the organization takes.
pub fn check_bio(text: &str, most: usize) -> Result<String, String> {
    let bio = text.trim().replace("\r\n", "\n");
    let odd = |c: char| hidden(c) && !matches!(c, '\n' | '\t');
    if bio.chars().count() <= most && !bio.chars().any(odd) { Ok(bio) } else { Err(bio_rule(most)) }
}

// ---- answers

/// The address of a picture as [`parse_member`] reads it, for what this
/// computer saves.
pub(crate) fn picture_link(version: &str) -> String {
    format!("?v={}", encode_segment(version))
}

/// `v` of `/v1/members/{id}/avatar?v=…`. Only that is taken from the address:
/// where to ask for a picture is never the server's to say.
fn picture(obj: &Object, revision: i64) -> Option<String> {
    let link = opt_string(obj, "avatar_url")?;
    let base = Url::parse("https://picture.invalid").ok()?;
    let version = base.join(&link).ok().and_then(|url| {
        url.query_pairs().find(|(key, value)| key == "v" && !value.is_empty()).map(|(_, value)| value.into_owned())
    });
    Some(version.unwrap_or_else(|| revision.to_string()))
}

pub fn parse_member(obj: &Object) -> Option<OrgMember> {
    let user = opt_string(obj, "user_id").or_else(|| opt_string(obj, "id"))?;
    let revision = integer(obj, "profile_revision");
    Some(OrgMember {
        user: UserId::new(&user)?,
        name: string(obj, "display_name"),
        bio: string(obj, "bio"),
        role: string(obj, "role"),
        groups: string_vec(obj, "groups"),
        // An older server says `active` instead.
        active: match opt_string(obj, "status") {
            Some(status) => status == "active",
            None => obj.get("active").is_none_or(|active| active == &Value::Bool(true)),
        },
        person: opt_string(obj, "kind").is_none_or(|kind| kind == "human"),
        picture: picture(obj, revision),
        revision,
    })
}

pub fn parse_profile(obj: &Object) -> Option<OrgProfile> {
    Some(OrgProfile { member: parse_member(obj)?, email: string(obj, "email"), settings: parse_own_settings(obj) })
}

pub fn parse_members(obj: &Object) -> OrgMemberPage {
    let members = array(obj, "members").iter().filter_map(|row| parse_member(row.as_object()?)).collect();
    OrgMemberPage { members, next: opt_string(obj, "next_after") }
}

fn device(obj: &Object) -> Option<OrgDevice> {
    Some(OrgDevice {
        id: opt_string(obj, "device_id")?,
        name: string(obj, "name"),
        kind: string(obj, "kind"),
        current: boolean(obj, "current"),
        approved: boolean(obj, "approved"),
        private_from_ms: obj.get("private_from_ms").and_then(Value::as_i64),
        created_at: integer(obj, "created_at"),
    })
}

pub fn parse_device(obj: &Object) -> Option<OrgDevice> {
    device(&object(obj, "device"))
}

pub fn parse_devices(obj: &Object) -> Vec<OrgDevice> {
    array(obj, "devices").iter().filter_map(|row| device(row.as_object()?)).collect()
}

// ---- requests

impl OrgApiBuilder {
    pub(super) fn get(&self, url: String) -> OrgApiRequest {
        OrgApiRequest { method: "GET", url, headers: self.bearer_headers(None), body: None }
    }

    pub(super) fn send(&self, method: &'static str, path: &str, body: Option<Value>) -> OrgApiRequest {
        OrgApiRequest { method, url: self.endpoint(path), headers: self.bearer_headers(None), body }
    }

    /// A request whose body is a file of this type. The client sends the
    /// bytes beside it.
    pub(super) fn upload(&self, method: &'static str, url: String, content_type: &str) -> OrgApiRequest {
        let mut headers = self.bearer_headers(None);
        headers.push(("Content-Type".to_owned(), content_type.to_owned()));
        OrgApiRequest { method, url, headers, body: None }
    }

    /// `revision` is the one the change was made from: somebody may have
    /// changed the profile on another device since.
    pub fn change_profile(&self, change: &ProfileChange, revision: i64) -> OrgApiRequest {
        let mut body = Map::new();
        for (field, value) in [("display_name", &change.name), ("bio", &change.bio)] {
            if let Some(value) = value {
                body.insert(field.into(), json!(value));
            }
        }
        let mut request = self.send("PATCH", "/v1/me", Some(Value::Object(body)));
        request.headers.push(("If-Match".to_owned(), format!("\"{revision}\"")));
        request
    }

    pub fn upload_picture(&self, content_type: &str) -> OrgApiRequest {
        self.upload("PUT", self.endpoint("/v1/me/avatar"), content_type)
    }

    pub fn remove_picture(&self) -> OrgApiRequest {
        self.send("DELETE", "/v1/me/avatar", None)
    }

    /// The members whose name has `query` in it, by name. `limit` 0 leaves the
    /// size of a page to the server.
    pub fn members(&self, query: &str, after: Option<&str>, limit: usize) -> OrgApiRequest {
        self.get(self.endpoint_with_query("/v1/members", &[
            ("q", query.trim().to_owned()),
            ("limit", some(limit)),
            ("after", after.unwrap_or_default().to_owned()),
        ]))
    }

    pub fn member(&self, user: &UserId) -> OrgApiRequest {
        self.get(self.endpoint(&format!("/v1/members/{}", encode_segment(user.wire()))))
    }

    /// `version` is [`OrgMember::picture`]. It is part of the address, so that
    /// a new picture is never answered with a saved old one.
    pub fn member_picture(&self, user: &UserId, version: &str) -> OrgApiRequest {
        let path = format!("/v1/members/{}/avatar", encode_segment(user.wire()));
        self.get(self.endpoint_with_query(&path, &[("v", version.to_owned())]))
    }

    pub fn my_devices(&self) -> OrgApiRequest {
        self.get(self.endpoint("/v1/me/devices"))
    }

    /// Lets another device of the same person read direct messages.
    pub fn approve_device(&self, device_id: &str) -> OrgApiRequest {
        self.send("POST", &format!("/v1/me/devices/{}/approve", encode_segment(device_id)), Some(json!({})))
    }

    /// Lets this device read direct messages from now on, where there is no
    /// other device that could allow it to read them all.
    pub fn start_fresh(&self) -> OrgApiRequest {
        self.send("POST", "/v1/me/devices/start-fresh", Some(json!({})))
    }

    /// Ends a device's sign-in. The computers that were allowed on it stay in,
    /// unless it is `stolen`: whoever has it could have allowed one.
    pub fn sign_out_device(&self, device: &str, stolen: bool) -> OrgApiRequest {
        let why = if stolen { "?stolen=true" } else { "" };
        self.send("DELETE", &format!("/v1/devices/{}{why}", encode_segment(device)), None)
    }
}

/// A number the server may leave out: 0 is none.
pub(super) fn some(count: usize) -> String {
    if count == 0 { String::new() } else { count.to_string() }
}
