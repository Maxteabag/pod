//! What the owner decides for themselves in an organization, where its policy leaves that to them.
//!
//! There are five per-organization settings on this Host:
//! - `scrub_contact_info`: e-mail addresses and phone numbers are taken out of what goes there.
//! - `scrub_secrets`: known kinds of keys, tokens, invitations and home paths are taken out of
//!   what goes there (starts `true`; follows `/v1/me` `settings.before_sharing` until chosen here).
//! - `personal_agent_read`: agents that work for the owner alone may read what is published there.
//! - `room_full_access`: a turn that a teammate's message starts in a room or chat runs in the
//!   agent's own conversation with full access (starts `false`; omitted on managed Hosts).
//! - `org_agents_reach_owner`: agents that work for this organization may reach the owner's own
//!   things — location, calendar, recordings, connected accounts, and the owner's other agents
//!   (starts `false`; omitted on managed Hosts).
//!
//! An organization that says nothing about `contact_details` or `personal_agent_read` decides it
//! itself, the strict way, and its word holds at once, whatever was chosen here before. The owner
//! in person, or a verified agent in the owner's own turn, changes them at once; an agent acting
//! outside the owner's own turn asks the owner on a card.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use axum::extract::{Path as At, State};
use axum::routing::get;
use axum::{Json, Router};
use clarp_kernel::artifacts::decisions::{Ask, ForAgent};
use clarp_org::Scrub;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::Orgs;
use super::ask::{SAY_SO, WAITS, asked as ask_card, asks};
use super::members::{Membership, write_private};
use super::routes::{beside, fields, org_of};
use super::says;
use super::server::OrgRefusal;
use super::who::{Asker, Wants};
use crate::bound_privacy::{Change, Reader, asked_no_more};
use crate::edge::{ApiError, App};

/// Beside the policy, in the organization's folder.
const KEPT: &str = "settings.json";

/// What the owner chose. What is not named is as it is where they chose nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    /// E-mail addresses and phone numbers are taken out of what goes there.
    pub scrub_contact_info: bool,
    /// Known kinds of keys, tokens, invitations and home paths are taken out of what goes there.
    /// `None` means not explicitly chosen on this Host yet (follows `/v1/me` `before_sharing`,
    /// defaulting to `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrub_secrets: Option<bool>,
    /// Agents that work for the owner alone may read what is published there.
    pub personal_agent_read: bool,
    /// A turn started by a teammate's message in a room or chat runs with full access.
    pub room_full_access: bool,
    /// Agents of this organization may reach the owner's own things.
    pub org_agents_reach_owner: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scrub_contact_info: false,
            scrub_secrets: None,
            personal_agent_read: true,
            room_full_access: false,
            org_agents_reach_owner: false,
        }
    }
}

impl Settings {
    /// Where nobody can tell any more what was chosen.
    const STRICT: Self = Self {
        scrub_contact_info: true,
        scrub_secrets: Some(true),
        personal_agent_read: false,
        room_full_access: false,
        org_agents_reach_owner: false,
    };
}

/// What was chosen for the organization with this folder.
pub(super) fn read(folder: &Path) -> Settings {
    match fs::read(folder.join(KEPT)) {
        Ok(bytes) => settings_in(&bytes).unwrap_or(Settings::STRICT),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Settings::default(),
        Err(_) => Settings::STRICT,
    }
}

/// Only what names its fields says what was chosen: a list of nothing would read as nothing.
fn settings_in(bytes: &[u8]) -> Option<Settings> {
    let named: Map<String, Value> = serde_json::from_slice(bytes).ok()?;
    serde_json::from_value(Value::Object(named)).ok()
}

pub(super) fn forget(folder: &Path) {
    let _ = fs::remove_file(folder.join(KEPT));
}

/// Whether an organization's policy leaves each of the policy-governed switches to its members.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Left {
    contact_details: bool,
    personal_agent_read: bool,
}

impl Membership {
    fn left_to_owner(&self) -> Left {
        let bundle = self.state.bundle();
        bundle.map_or_else(Left::default, |bundle| Left {
            contact_details: bundle.contact_details.0,
            personal_agent_read: bundle.personal_agent_read.0,
        })
    }

    fn chosen(&self) -> Settings {
        *self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn server_before_sharing(&self) -> Option<bool> {
        *self
            .before_sharing
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Notes what `/v1/me` says for `settings.before_sharing` (`Some(true)` = clean,
    /// `Some(false)` = keep).
    pub(super) fn set_before_sharing(&self, clean: Option<bool>) {
        *self
            .before_sharing
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = clean;
    }

    /// Whether e-mail addresses and phone numbers stay in what goes there.
    fn keeps_contact_details(&self) -> bool {
        self.left_to_owner().contact_details && !self.chosen().scrub_contact_info
    }

    /// Whether known keys, tokens, invitations and home paths are taken out of what goes there.
    pub(crate) fn scrub_secrets(&self) -> bool {
        self.chosen()
            .scrub_secrets
            .or_else(|| self.server_before_sharing())
            .unwrap_or(true)
    }

    /// What is taken out of everything that goes there from this computer, whoever wrote it.
    pub(crate) fn scrub(&self) -> Scrub {
        match (self.scrub_secrets(), self.keeps_contact_details()) {
            (true, false) => Scrub::Everything,
            (true, true) => Scrub::AllButContactDetails,
            (false, false) => Scrub::ContactDetailsOnly,
            (false, true) => Scrub::Nothing,
        }
    }

    /// Whether agents that work for the owner alone read what is published there.
    pub(crate) fn personal_agent_read(&self) -> bool {
        self.left_to_owner().personal_agent_read && self.chosen().personal_agent_read
    }

    /// Whether teammate turns in rooms and chats run with full access on this Host.
    pub(crate) fn room_full_access(&self, managed: bool) -> bool {
        !managed && self.chosen().room_full_access
    }

    /// Whether agents of this organization may reach the owner's own things on this Host.
    pub(crate) fn agents_reach_owner(&self, managed: bool) -> bool {
        !managed && self.chosen().org_agents_reach_owner
    }

    /// What holds now, what the owner chose, and who decides. On a managed Host,
    /// `room_full_access` and `org_agents_reach_owner` are omitted.
    fn told(&self, managed: bool) -> Value {
        let (left, chosen) = (self.left_to_owner(), self.chosen());
        let decides = |left: bool| if left { "owner" } else { "organization" };
        let policy = |left: bool, strict: &str| json!(if left { "owner_decides" } else { strict });
        let scrub_secrets = self.scrub_secrets();
        let mut chosen_map = json!({
            "scrub_contact_info": chosen.scrub_contact_info,
            "scrub_secrets": scrub_secrets,
            "personal_agent_read": chosen.personal_agent_read,
        });
        let mut decided_by = json!({
            "scrub_contact_info": decides(left.contact_details),
            "scrub_secrets": "owner",
            "personal_agent_read": decides(left.personal_agent_read),
        });
        let mut out = json!({
            "ok": true,
            "org_id": self.org_id(),
            "scrub_contact_info": !self.keeps_contact_details(),
            "scrub_secrets": scrub_secrets,
            "personal_agent_read": self.personal_agent_read(),
            "policy": {
                "contact_details": policy(left.contact_details, "scrub"),
                "personal_agent_read": policy(left.personal_agent_read, "never"),
            },
        });
        if !managed {
            out["room_full_access"] = json!(self.room_full_access(false));
            out["org_agents_reach_owner"] = json!(self.agents_reach_owner(false));
            chosen_map["room_full_access"] = json!(chosen.room_full_access);
            chosen_map["org_agents_reach_owner"] = json!(chosen.org_agents_reach_owner);
            decided_by["room_full_access"] = json!("owner");
            decided_by["org_agents_reach_owner"] = json!("owner");
        }
        out["chosen"] = chosen_map;
        out["decided_by"] = decided_by;
        out
    }
}

impl Orgs {
    /// Whether teammate turns in rooms and chats of `org_id` run with full access on this Host.
    pub(crate) fn room_full_access(&self, app: &App, org_id: &str) -> bool {
        let managed = crate::features::package_control::managed(app);
        !managed && self.reach(org_id).is_some_and(|org| org.room_full_access(false))
    }

    /// Whether agents of `org_id` may reach the owner's own things on this Host.
    pub(crate) fn agents_reach_owner_with(
        &self,
        config: &crate::config::Config,
        org_id: &str,
    ) -> bool {
        let managed = crate::features::package_control::managed_with(config, self);
        !managed
            && self
                .reach(org_id)
                .is_some_and(|org| org.agents_reach_owner(false))
    }

    /// Keeps `scrub_secrets` in step when `/v1/events` reports `me_updated` (`change: "settings"`).
    pub(super) fn sync_before_sharing(
        &self,
        member: &Membership,
        clean: bool,
    ) -> Result<(), OrgRefusal> {
        member.set_before_sharing(Some(clean));
        let mut settings = member
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if settings.scrub_secrets == Some(clean) {
            return Ok(());
        }
        let mut next = *settings;
        next.scrub_secrets = Some(clean);
        self.write_settings(member, next)?;
        *settings = next;
        Ok(())
    }

    /// Writes down what the owner chose, and goes by it from then on.
    fn choose(
        &self,
        member: &Membership,
        managed: bool,
        asked: &Map<String, Value>,
    ) -> Result<(), OrgRefusal> {
        let mut settings = member
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = chosen(*settings, member.left_to_owner(), managed, asked)?;
        self.write_settings(member, next)?;
        *settings = next;
        Ok(())
    }

    fn write_settings(&self, member: &Membership, next: Settings) -> Result<(), OrgRefusal> {
        let kept = |why: String| OrgRefusal::new(503, "not_kept", why);
        if let Some(folder) = self.folder(&member.org_id()) {
            crate::crash_hook::ensure_private_dir(&folder).map_err(|why| kept(why.to_string()))?;
            let bytes = serde_json::to_vec_pretty(&next).map_err(|why| kept(why.to_string()))?;
            write_private(&folder.join(KEPT), &bytes).map_err(|why| kept(why.to_string()))?;
        }
        Ok(())
    }
}

/// Parses and validates a requested settings patch into canonical `(name, bool)` pairs.
fn parse_changes(asked: &Map<String, Value>) -> Result<BTreeMap<String, bool>, OrgRefusal> {
    if asked.is_empty() {
        let why = "Say what to change: scrub_contact_info, scrub_secrets, personal_agent_read, \
                   room_full_access or org_agents_reach_owner.";
        return Err(OrgRefusal::new(400, "empty_update", why));
    }
    let mut parsed = BTreeMap::new();
    for (name, value) in asked {
        let Some(on) = value.as_bool() else {
            let why = format!("{name} has to be true or false.");
            return Err(OrgRefusal::new(400, "invalid_request", why));
        };
        parsed.insert(name.clone(), on);
    }
    Ok(parsed)
}

/// The settings with what is asked for, where the organization and Host mode leave that to the
/// owner. What is as strict as the organization can be is never refused.
fn chosen(
    mut settings: Settings,
    left: Left,
    managed: bool,
    asked: &Map<String, Value>,
) -> Result<Settings, OrgRefusal> {
    let changes = parse_changes(asked)?;
    let forbids = |what: &str| {
        let why = format!("The organization decides this for everybody in it: {what}.");
        OrgRefusal::new(409, "org_policy_forbids", why)
    };
    let host_managed = |name: &str| {
        let why = format!(
            "This Host is managed by an organization: {name} is not available on a managed Host."
        );
        OrgRefusal::new(409, "host_is_managed", why)
    };
    for (name, on) in changes {
        match name.as_str() {
            "scrub_contact_info" => {
                if !on && !left.contact_details {
                    return Err(forbids("contact details are taken out of what is shared"));
                }
                settings.scrub_contact_info = on;
            }
            "scrub_secrets" => {
                settings.scrub_secrets = Some(on);
            }
            "personal_agent_read" => {
                if on && !left.personal_agent_read {
                    return Err(forbids("only agents that work for it read what is there"));
                }
                settings.personal_agent_read = on;
            }
            "room_full_access" => {
                if managed {
                    return Err(host_managed("room_full_access"));
                }
                settings.room_full_access = on;
            }
            "org_agents_reach_owner" => {
                if managed {
                    return Err(host_managed("org_agents_reach_owner"));
                }
                settings.org_agents_reach_owner = on;
            }
            _ => {
                let why = format!("There is no setting {name}.");
                return Err(OrgRefusal::new(400, "invalid_request", why));
            }
        }
    }
    Ok(settings)
}

/// Applies a change that the owner approved on a card.
pub(super) async fn apply(
    app: &App,
    org_id: &str,
    changes: &BTreeMap<String, bool>,
) -> Result<(), OrgRefusal> {
    let member = org_of(app, org_id)?;
    let managed = crate::features::package_control::managed(app);
    let asked: Map<String, Value> = changes
        .iter()
        .map(|(k, &v)| (k.clone(), json!(v)))
        .collect();
    let orgs = app.org.clone();
    beside(move || orgs.choose(&member, managed, &asked)).await
}

pub(super) fn routes() -> Router<App> {
    Router::new().route("/orgs/{org_id}/settings", get(show).patch(change))
}

/// `GET /orgs/{org_id}/settings`: what holds there now, and who decides it.
async fn show(
    State(app): State<App>,
    At(org_id): At<String>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let managed = crate::features::package_control::managed(&app);
    Ok(Json(org_of(&app, &org_id)?.told(managed)))
}

/// `PATCH /orgs/{org_id}/settings`: the owner in person (from an own confirmed device or
/// terminal), or a verified agent in the owner's own turn, changes these at once. An agent acting
/// outside the owner's own turn — or through an owner's app — puts a card.
async fn change(
    State(app): State<App>,
    At(org_id): At<String>,
    principal: Option<axum::Extension<crate::edge::Principal>>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let asker = asker.who_asks(&app).await?;
    if let Some(device) = principal
        .as_ref()
        .and_then(|axum::Extension(who)| crate::own_device::not_theirs_yet(&app, who))
    {
        return Err(crate::own_device::refused(&app, &device).await.into());
    }
    asker.may(&app, Wants::Into(&org_id))?;
    let asked = fields(&body)?;
    let member = org_of(&app, &org_id)?;
    let managed = crate::features::package_control::managed(&app);
    // Validate up front so no card is ever raised for an invalid or policy-forbidden request.
    chosen(member.chosen(), member.left_to_owner(), managed, &asked)?;
    let changes = parse_changes(&asked)?;
    let in_person = asker.0 == Reader::Owner;
    if !in_person && !asker.is_told_to(&app).await? {
        let agent = asker.agent(&app).ok_or_else(|| {
            let why = "Only the owner in person, or a verified agent from its own turn, changes \
                       this.";
            OrgRefusal::new(403, "owner_only", why)
        })?;
        let persona = asks(&app, &asker);
        let called = app.org.called(&org_id);
        let summary: Vec<String> = changes
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        let told_agent = ForAgent {
            question: format!(
                "{persona} asks to change settings for {org_id}: {}.",
                summary.join(", ")
            ),
            ..ForAgent::default()
        };
        let card = Ask {
            by_host: true,
            ..says::changes_settings(&persona, called.as_deref(), &changes).ask(told_agent)
        };
        let change = Change::OrgSettings {
            org_id: org_id.clone(),
            changes,
        };
        let pending = ask_card(&app, &asker, &agent.record, change, card).await?;
        let mut told = member.told(managed);
        told["asked"] = pending;
        told["note"] = json!(WAITS);
        return Ok(Json(told));
    }
    let (orgs, of) = (app.org.clone(), member.clone());
    let scrubs_contact = asked.get("scrub_contact_info") == Some(&json!(true));
    let scrubs_secrets = asked.get("scrub_secrets") == Some(&json!(true));
    beside(move || orgs.choose(&of, managed, &asked)).await?;
    asked_no_more(&app, |pending| match pending {
        Change::OrgSettings {
            org_id: org,
            changes: card_changes,
        } if org == &org_id => card_changes.keys().all(|key| changes.contains_key(key)),
        _ => false,
    })
    .await;
    let mut told = member.told(managed);
    let mut notes: Vec<&str> = Vec::new();
    if scrubs_contact && scrubs_secrets {
        notes.push(
            "What is shared already stays as it is there. From now on contact details, keys and \
             tokens are taken out of what is changed or shared.",
        );
    } else if scrubs_contact {
        notes.push(
            "What is shared already stays as it is there. From now on contact details are taken \
             out of what is changed or shared.",
        );
    } else if scrubs_secrets {
        notes.push(
            "What is shared already stays as it is there. From now on known keys, tokens, \
             invitations and home paths are taken out of what is changed or shared.",
        );
    }
    if !in_person {
        notes.push(SAY_SO);
    }
    if !notes.is_empty() {
        told["note"] = json!(notes.join(" "));
    }
    Ok(Json(told))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod behavior_tests;
