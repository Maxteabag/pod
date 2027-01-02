//! The privileged directory has a stricter contract than the shared room directory.
use super::{OrgApiBuilder, OrgApiRequest, OrgInviteCreated, normalize_org_base_url, parse_org_join_link};
use serde_json::{Value, json};
use url::Url;

pub const ROLES: [&str; 5] = [
    "member",
    "group_admin",
    "org_admin",
    "external_guest",
    "org_owner",
];

/// Whether somebody may do more in the organization as `role` than as `other`.
/// What one may do that nobody here knows could be anything.
pub fn is_above(role: &str, other: &str) -> bool {
    let rank = |role: &str| ["external_guest", "member", "group_admin", "org_admin", "org_owner"].iter().position(|known| *known == role);
    rank(role).is_none_or(|its| Some(its) > rank(other))
}

pub struct Invite {
    pub email: String,
    pub name: String,
    pub role: String,
    pub groups: Vec<String>,
    pub rooms: Vec<String>,
}

impl Invite {
    pub fn body(&self) -> Option<Value> {
        if self.email.trim().is_empty()
            || self.name.trim().is_empty()
            || self.role == "org_owner"
            || !ROLES.contains(&self.role.as_str())
        {
            return None;
        }
        let mut body = json!({"email":self.email.trim(),"display_name":self.name.trim(),
            "role":self.role,"groups":self.groups});
        // Preserve explicit room assignments for guests on existing servers.
        if !self.rooms.is_empty() {
            body["room_ids"] = json!(self.rooms);
        }
        Some(body)
    }
}

/// A shareable base has no credentials, query or fragment that might be
/// mistakenly included in a recipient's link.
pub fn destination(base: &str, org_id: &str) -> Option<String> {
    let base = normalize_org_base_url(base);
    let url = Url::parse(&base).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || org_id.trim().is_empty()
    {
        return None;
    }
    Some(base)
}

/// Only the authenticated destination may receive this code. Never append to
/// a returned URL (it may already have a destination or use the old scheme).
pub fn share_link(base: &str, org_id: &str, code: &str) -> Option<String> {
    let base = destination(base, org_id)?;
    if code.trim().is_empty() {
        return None;
    }
    let mut link = Url::parse("pod://org-join").ok()?;
    link.query_pairs_mut()
        .append_pair("org_id", org_id)
        .append_pair("code", code)
        .append_pair("url", &base);
    Some(link.into())
}

/// The organization's page for joining. Some mail programs take `pod://`
/// links out, and leave this one. Its code stands where a browser keeps it.
fn page_link(value: &Value, org_id: &str, code: &str) -> Option<String> {
    let link = value["join_page_url"].as_str().filter(|link| link.starts_with("http"))?;
    let read = parse_org_join_link(link);
    (read.server_url.is_some() && read.code == code && read.org_id.as_deref() == Some(org_id)).then(|| link.to_owned())
}

pub fn created(value: &Value, base: &str, org_id: &str) -> Option<OrgInviteCreated> {
    let code = required(value, "code")?;
    Some(OrgInviteCreated {
        invite_id: required(value, "invite_id")?,
        join_url: page_link(value, org_id, &code).or_else(|| share_link(base, org_id, &code))?,
        code,
    })
}

#[derive(Clone, Debug)]
pub enum Change {
    Active(bool),
    Role(String),
}

impl Change {
    pub fn body(&self) -> Option<Value> {
        match self {
            Self::Active(active) => Some(json!({"active":active})),
            Self::Role(role) if ROLES.contains(&role.as_str()) => Some(json!({"role":role})),
            _ => None,
        }
    }

    /// Whether `member` may do more in the organization after it. Somebody who
    /// had left comes in again like somebody new.
    pub fn gives_rights(&self, member: &Member) -> bool {
        let now = &member.person.role;
        match self {
            Self::Role(role) => is_above(role, now),
            Self::Active(active) => *active && !member.active && is_above(now, "member"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub email: String,
    pub role: String,
    pub groups: Vec<String>,
}

fn required(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

fn optional(value: &Value, key: &str) -> Option<Option<String>> {
    match &value[key] {
        Value::Null => Some(None),
        _ => required(value, key).map(Some),
    }
}

impl Person {
    fn parse(v: &Value) -> Option<Self> {
        Some(Self {
            id: required(v, "id")?,
            name: v["display_name"].as_str()?.into(),
            email: v["email"].as_str()?.into(),
            role: required(v, "role")?,
            groups: v["groups"]
                .as_array()?
                .iter()
                .map(|s| s.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Member {
    pub person: Person,
    pub active: bool,
    pub created_at: i64,
    pub host_id: Option<String>,
    pub host_name: Option<String>,
}

impl Member {
    pub fn parse(v: &Value) -> Option<Self> {
        Some(Self {
            person: Person::parse(v)?,
            active: v["active"].as_bool()?,
            created_at: v["created_at"].as_i64()?,
            host_id: optional(v, "managed_host_id")?,
            host_name: optional(v, "managed_host_name")?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Invitation {
    pub person: Person,
    pub status: String,
    pub expires_at: i64,
}

impl Invitation {
    pub fn parse(v: &Value) -> Option<Self> {
        let status = required(v, "status")?;
        if !matches!(
            status.as_str(),
            "pending" | "accepted" | "expired" | "revoked"
        ) {
            return None;
        }
        Some(Self {
            person: Person::parse(v)?,
            status,
            expires_at: v["expires_at"].as_i64()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    User(String),
    Group(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enforcement {
    Soft,
    Hard,
}

impl Target {
    pub fn body(&self, amount: f64, mode: Enforcement) -> Option<Value> {
        let (key, id) = match self {
            Self::User(id) => ("user_id", id),
            Self::Group(id) => ("group_slug", id),
        };
        if id.trim().is_empty() || !amount.is_finite() || amount < 0. {
            return None;
        }
        let enforcement = match mode {
            Enforcement::Soft => "soft",
            Enforcement::Hard => "hard",
        };
        Some(json!({(key):id,"monthly_usd":amount,"enforcement":enforcement}))
    }
}

#[derive(Debug, Clone)]
pub struct Budget {
    pub target: Target,
    pub monthly: f64,
    pub spent: f64,
    pub mode: Enforcement,
    pub exceeded: bool,
}

impl Budget {
    pub fn parse(v: &Value) -> Option<Self> {
        let target = match (optional(v, "user_id")?, optional(v, "group_slug")?) {
            (Some(id), None) => Target::User(id),
            (None, Some(slug)) => Target::Group(slug),
            _ => return None,
        };
        let mode = match v["enforcement"].as_str()? {
            "soft" => Enforcement::Soft,
            "hard" => Enforcement::Hard,
            _ => return None,
        };
        Some(Self {
            target,
            mode,
            monthly: v["monthly_usd"].as_f64().filter(|n| *n >= 0.)?,
            spent: v["spent_usd"].as_f64()?,
            exceeded: v["exceeded"].as_bool()?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Usage {
    pub user_id: String,
    pub group: Option<String>,
    pub service: String,
    pub input: i64,
    pub output: i64,
    pub cached: i64,
    pub usd: f64,
    pub nok: f64,
}

impl Usage {
    pub fn parse(v: &Value) -> Option<Self> {
        Some(Self {
            user_id: required(v, "user_id")?,
            group: optional(v, "group_slug")?,
            service: required(v, "service")?,
            input: v["input_units"].as_i64()?,
            output: v["output_units"].as_i64()?,
            cached: v["cached_units"].as_i64()?,
            usd: v["cost_usd"].as_f64()?,
            nok: v["cost_nok"].as_f64()?,
        })
    }
}

impl OrgApiBuilder {
    pub fn console_request(
        &self,
        method: &'static str,
        path: &str,
        id: Option<&str>,
        body: Option<Value>,
    ) -> Option<OrgApiRequest> {
        let headers = self.bearer_headers(None);
        if headers.is_empty() {
            return None;
        }
        let mut url = Url::parse(&self.endpoint(path)).ok()?;
        if let Some(id) = id {
            if id.trim().is_empty() || matches!(id, "." | "..") {
                return None;
            }
            url.path_segments_mut().ok()?.push(id);
        }
        Some(OrgApiRequest {
            method,
            url: url.into(),
            headers,
            body,
        })
    }
}
