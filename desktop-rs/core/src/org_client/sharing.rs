//! Who can read an artifact of an organization. All of it is written at once,
//! on top of what was read, so two people never undo each other without
//! knowing.

use serde_json::{Map, Value, json};

use crate::chat_key::UserId;
use crate::json::{Object, array, boolean, string};

use super::failure::OrgFailure;
use super::http::encode_segment;
use super::parse::number;
use super::{OrgApiBuilder, OrgApiRequest, OrgArtifactSummary};

/// What somebody may do with an artifact.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ArtifactRole {
    /// Reads it, and what it was before.
    #[default]
    View,
    /// Also changes it and brings its versions back.
    Edit,
    /// Also says who can read it.
    Owner,
}

impl ArtifactRole {
    /// A word nobody knows allows no more than reading.
    pub(crate) fn read(word: &str) -> Self {
        match word {
            "owner" => Self::Owner,
            "edit" => Self::Edit,
            _ => Self::View,
        }
    }

    fn wire(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Edit | Self::Owner => "edit",
        }
    }
}

/// Who can read an artifact without being named.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Audience {
    /// Nobody: only its owner and those who are named.
    #[default]
    Named,
    Everyone,
    /// By the short name of the group.
    Group(String),
    /// The people of the chat or room it belongs to. That cannot be changed.
    Room,
}

impl Audience {
    pub fn read(scope: &str) -> Option<Self> {
        match scope {
            "private" => Some(Self::Named),
            "org" => Some(Self::Everyone),
            _ if scope.starts_with("room:") => Some(Self::Room),
            _ => scope.strip_prefix("group:").filter(|group| !group.is_empty()).map(|group| Self::Group(group.to_owned())),
        }
    }

    fn wire(&self) -> String {
        match self {
            // Nobody asks for a room: its server refuses it.
            Self::Named | Self::Room => "private".to_owned(),
            Self::Everyone => "org".to_owned(),
            Self::Group(group) => format!("group:{group}"),
        }
    }
}

/// Somebody who is named among those who can read an artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactReader {
    pub user: UserId,
    pub name: String,
    pub role: ArtifactRole,
}

/// Those who are named, without the owner.
pub(super) fn readers(row: &Object, owner: Option<&UserId>) -> Vec<ArtifactReader> {
    let reader = |row: &Value| {
        let row = row.as_object()?;
        let user = UserId::new(&string(row, "user_id"))?;
        Some(ArtifactReader { user, name: string(row, "display_name"), role: ArtifactRole::read(&string(row, "role")) })
    };
    array(row, "members").iter().filter_map(reader).filter(|reader| Some(&reader.user) != owner).collect()
}

pub(super) fn readers_to_json(readers: &[ArtifactReader]) -> Value {
    readers.iter().map(|reader| json!({"user_id": reader.user.wire(), "display_name": reader.name, "role": reader.role.wire()})).collect()
}

/// What everybody the artifact is open to may do. Before servers said so,
/// they could change it.
fn audience_role(row: &Object) -> ArtifactRole {
    if row.contains_key("scope_role") { ArtifactRole::read(&string(row, "scope_role")) } else { ArtifactRole::Edit }
}

/// What the person asking may do. Nothing where nobody says so, and where
/// they cannot even read it any more.
fn my_role(row: &Object) -> Option<ArtifactRole> {
    row.get("my_role").and_then(Value::as_str).map(ArtifactRole::read)
}

/// What an artifact says of its sharing beside its scope and those named.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Rights {
    pub audience_role: ArtifactRole,
    pub revision: u64,
    pub can_manage: bool,
    pub my_role: Option<ArtifactRole>,
}

impl Rights {
    pub fn of(artifact: &Object) -> Self {
        let row = artifact.get("sharing").and_then(Value::as_object).unwrap_or(artifact);
        Self {
            audience_role: audience_role(row),
            revision: number(row, "sharing_revision"),
            can_manage: boolean(row, "can_manage"),
            my_role: my_role(row),
        }
    }

    pub fn to_json(&self) -> Value {
        let mine = self.my_role.map(|role| if role == ArtifactRole::Owner { "owner" } else { role.wire() });
        json!({
            "scope_role": self.audience_role.wire(), "sharing_revision": self.revision, "can_manage": self.can_manage, "my_role": mine,
        })
    }
}

/// `GET /v1/artifacts/{id}/sharing`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sharing {
    pub artifact_id: String,
    pub owner: Option<UserId>,
    pub audience: Audience,
    /// What everybody in the audience may do.
    pub audience_role: ArtifactRole,
    /// All of them for its owner. Everybody else is told of themselves.
    pub readers: Vec<ArtifactReader>,
    pub revision: u64,
    pub can_manage: bool,
    /// None: the person asking cannot read it any more.
    pub my_role: Option<ArtifactRole>,
}

impl Sharing {
    /// What an artifact says of it without being asked. Nothing where that
    /// does not tell who can read it.
    pub fn of(artifact: &OrgArtifactSummary) -> Option<Self> {
        Some(Self {
            artifact_id: artifact.artifact_id.clone(),
            owner: UserId::new(&artifact.owner_user_id),
            audience: Audience::read(&artifact.scope)?,
            audience_role: artifact.audience_role,
            readers: artifact.readers.clone(),
            revision: artifact.sharing_revision,
            can_manage: artifact.can_manage,
            my_role: artifact.my_role,
        })
    }
}

/// Nothing where nobody could say who can read it.
pub fn parse_sharing(row: &Object) -> Option<Sharing> {
    let owner = UserId::new(&string(row, "owner_user_id"));
    Some(Sharing {
        artifact_id: string(row, "artifact_id"),
        audience: Audience::read(&string(row, "scope"))?,
        audience_role: audience_role(row),
        readers: readers(row, owner.as_ref()),
        owner,
        revision: number(row, "sharing_revision"),
        can_manage: boolean(row, "can_manage"),
        my_role: my_role(row),
    })
}

/// Who could read it when somebody else had changed that first.
pub fn sharing_after_conflict(failure: &OrgFailure) -> Option<Sharing> {
    let OrgFailure::Refused { code, body, .. } = failure else { return None };
    let Ok(Value::Object(said)) = serde_json::from_str(body) else { return None };
    // One's own computer puts it beside the refusal.
    let now = said.get("sharing").and_then(Value::as_object).unwrap_or(&said);
    (code == "sharing_conflict").then(|| parse_sharing(now)).flatten()
}

/// Everybody who can read an artifact from now on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharingChange {
    pub audience: Audience,
    pub audience_role: ArtifactRole,
    pub readers: Vec<(UserId, ArtifactRole)>,
    /// The revision it was made from.
    pub expected: u64,
}

impl SharingChange {
    /// As it is now, to begin with.
    pub fn of(now: &Sharing) -> Self {
        Self {
            audience: now.audience.clone(),
            audience_role: now.audience_role,
            readers: now.readers.iter().map(|reader| (reader.user.clone(), reader.role)).collect(),
            expected: now.revision,
        }
    }

    /// Whether it lets anybody do anything else.
    pub fn differs(&self, now: &Sharing) -> bool {
        let sorted = |mut readers: Vec<(UserId, ArtifactRole)>| {
            readers.sort_by(|a, b| a.0.cmp(&b.0));
            readers
        };
        let was = Self::of(now);
        // Nobody is let in by the audience of a private one, so its role says nothing.
        let role = |change: &Self| (change.audience != Audience::Named).then_some(change.audience_role);
        self.audience != was.audience || role(self) != role(&was) || sorted(self.readers.clone()) != sorted(was.readers)
    }

    /// Whether nobody gets to do more, now or by coming into a group later.
    /// Of somebody who is named anew nobody here knows what they could do.
    pub fn only_takes_away(&self, now: &Sharing) -> bool {
        let same = self.audience == now.audience || now.audience == Audience::Everyone;
        let narrower = self.audience == Audience::Named || (same && self.audience_role <= now.audience_role);
        let had = |user: &UserId, role: ArtifactRole| now.readers.iter().any(|reader| reader.user == *user && role <= reader.role);
        narrower && self.readers.iter().all(|(user, role)| had(user, *role))
    }

    /// Who is meant, as an organization and one's own computer both read it.
    pub fn fields(&self) -> Map<String, Value> {
        let members: Vec<Value> =
            self.readers.iter().map(|(user, role)| json!({"user_id": user.wire(), "role": role.wire()})).collect();
        let mut fields = Map::new();
        fields.insert("scope".into(), json!(self.audience.wire()));
        fields.insert("scope_role".into(), json!(self.audience_role.wire()));
        fields.insert("members".into(), json!(members));
        fields
    }

    /// The same, on top of what was read.
    pub fn body(&self) -> Value {
        let mut fields = self.fields();
        fields.insert("expected_sharing_revision".into(), json!(self.expected));
        Value::Object(fields)
    }
}

fn path(id: &str) -> String {
    format!("/v1/artifacts/{}/sharing", encode_segment(id))
}

impl OrgApiBuilder {
    pub fn sharing(&self, id: &str) -> OrgApiRequest {
        self.send("GET", &path(id), None)
    }

    pub fn set_sharing(&self, id: &str, change: &SharingChange) -> OrgApiRequest {
        self.send("PUT", &path(id), Some(change.body()))
    }
}
