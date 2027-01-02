//! What the owner decides for themselves in an organization, where its policy leaves that to them.
//!
//! There are two questions. Whether e-mail addresses and phone numbers are taken out of what goes
//! there from this computer, the owner's words and their agents', and whether agents that work for
//! the owner alone may read what is published there. Until the owner says otherwise contact details
//! stay in, and those agents read. An organization that says nothing about one of them decides it
//! itself, the strict way, and its word holds at once, whatever was chosen here before.

use std::fs;
use std::io;
use std::path::Path;

use axum::extract::{Path as At, State};
use axum::routing::get;
use axum::{Json, Router};
use clarp_org::Scrub;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::Orgs;
use super::members::{Membership, write_private};
use super::routes::{beside, fields, org_of};
use super::server::OrgRefusal;
use super::who::{Asker, Wants};
use crate::bound_privacy::Reader;
use crate::edge::{ApiError, App};

/// Beside the policy, in the organization's folder.
const KEPT: &str = "settings.json";

/// What the owner chose. What is not named is as it is where they chose nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    /// E-mail addresses and phone numbers are taken out of what goes there.
    pub scrub_contact_info: bool,
    /// Agents that work for the owner alone may read what is published there.
    pub personal_agent_read: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scrub_contact_info: false,
            personal_agent_read: true,
        }
    }
}

impl Settings {
    /// Where nobody can tell any more what was chosen.
    const STRICT: Self = Self {
        scrub_contact_info: true,
        personal_agent_read: false,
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

/// Whether an organization's policy leaves each of the two to its members.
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

    /// Whether e-mail addresses and phone numbers stay in what goes there.
    fn keeps_contact_details(&self) -> bool {
        self.left_to_owner().contact_details && !self.chosen().scrub_contact_info
    }

    /// What is taken out of everything that goes there from this computer, whoever wrote it.
    pub(crate) fn scrub(&self) -> Scrub {
        match self.keeps_contact_details() {
            true => Scrub::AllButContactDetails,
            false => Scrub::Everything,
        }
    }

    /// Whether agents that work for the owner alone read what is published there.
    pub(crate) fn personal_agent_read(&self) -> bool {
        self.left_to_owner().personal_agent_read && self.chosen().personal_agent_read
    }

    /// What holds now, what the owner chose, and who decides.
    fn told(&self) -> Value {
        let (left, chosen) = (self.left_to_owner(), self.chosen());
        let decides = |left: bool| if left { "owner" } else { "organization" };
        let policy = |left: bool, strict: &str| json!(if left { "owner_decides" } else { strict });
        json!({
            "ok": true,
            "org_id": self.org_id(),
            "scrub_contact_info": !self.keeps_contact_details(),
            "personal_agent_read": self.personal_agent_read(),
            "chosen": chosen,
            "policy": {
                "contact_details": policy(left.contact_details, "scrub"),
                "personal_agent_read": policy(left.personal_agent_read, "never"),
            },
            "decided_by": {
                "scrub_contact_info": decides(left.contact_details),
                "personal_agent_read": decides(left.personal_agent_read),
            },
        })
    }
}

impl Orgs {
    /// Writes down what the owner chose, and goes by it from then on.
    fn choose(&self, member: &Membership, asked: &Map<String, Value>) -> Result<(), OrgRefusal> {
        let mut settings = member
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = chosen(*settings, member.left_to_owner(), asked)?;
        let kept = |why: String| OrgRefusal::new(503, "not_kept", why);
        if let Some(folder) = self.folder(&member.org_id()) {
            crate::crash_hook::ensure_private_dir(&folder).map_err(|why| kept(why.to_string()))?;
            let bytes = serde_json::to_vec_pretty(&next).map_err(|why| kept(why.to_string()))?;
            write_private(&folder.join(KEPT), &bytes).map_err(|why| kept(why.to_string()))?;
        }
        *settings = next;
        Ok(())
    }
}

/// The settings with what is asked for, where the organization leaves that to the owner. What is
/// as strict as the organization can be is never refused.
fn chosen(
    mut settings: Settings,
    left: Left,
    asked: &Map<String, Value>,
) -> Result<Settings, OrgRefusal> {
    if asked.is_empty() {
        let why = "Say what to change: scrub_contact_info or personal_agent_read.";
        return Err(OrgRefusal::new(400, "empty_update", why));
    }
    for (name, value) in asked {
        let Some(on) = value.as_bool() else {
            let why = format!("{name} has to be true or false.");
            return Err(OrgRefusal::new(400, "invalid_request", why));
        };
        let forbids = |what: &str| {
            let why = format!("The organization decides this for everybody in it: {what}.");
            OrgRefusal::new(409, "org_policy_forbids", why)
        };
        match name.as_str() {
            "scrub_contact_info" => {
                if !on && !left.contact_details {
                    return Err(forbids("contact details are taken out of what is shared"));
                }
                settings.scrub_contact_info = on;
            }
            "personal_agent_read" => {
                if on && !left.personal_agent_read {
                    return Err(forbids("only agents that work for it read what is there"));
                }
                settings.personal_agent_read = on;
            }
            _ => {
                let why = format!("There is no setting {name}.");
                return Err(OrgRefusal::new(400, "invalid_request", why));
            }
        }
    }
    Ok(settings)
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
    Ok(Json(org_of(&app, &org_id)?.told()))
}

/// `PATCH /orgs/{org_id}/settings` `{scrub_contact_info, personal_agent_read}`: the owner in
/// person, and no agent on their word, nor one that has an app of theirs do it.
async fn change(
    State(app): State<App>,
    At(org_id): At<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    if asker.who_asks(&app).await?.0 != Reader::Owner {
        let why = "Only the owner in person changes this, from an app or from a terminal of their \
                   own.";
        return Err(OrgRefusal::new(403, "owner_only", why).into());
    }
    let asked = fields(&body)?;
    let member = org_of(&app, &org_id)?;
    let (orgs, of) = (app.org.clone(), member.clone());
    let scrubs = asked.get("scrub_contact_info") == Some(&json!(true));
    beside(move || orgs.choose(&of, &asked)).await?;
    let mut told = member.told();
    if scrubs {
        told["note"] = json!(
            "What is shared already stays as it is there. From now on contact details are taken \
             out of what is changed or shared."
        );
    }
    Ok(Json(told))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
