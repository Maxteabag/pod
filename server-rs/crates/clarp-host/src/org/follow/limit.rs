//! How often what an agent follows gives it a turn, and how long agents go on among themselves
//! there, where its owner says so. Neither is set from the start: it has a turn for whatever is new,
//! and agents come to an end after as many changes in a row as in a room.

use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use clarp_org::DEFAULT_MAX_HOPS;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::Notify;

use super::routes::named;
use super::{KIND, Subscription, is_back, too_many};
use crate::agent::Unavailable;
use crate::bound_privacy::Reader;
use crate::edge::{ApiError, App};
use crate::kept::{Key, Kind, fits};
use crate::org::rooms::{self, allows_more};
use crate::org::routes::{fields, text};
use crate::org::server::OrgRefusal;
use crate::org::who::{Asker, Wants};

/// The kind they are kept under, one record for each agent that has one in an organization: what it
/// follows comes and goes, and this stays.
const LIMITS: &str = "org-follow-limits";
pub(super) const KEPT: Kind = Kind::book(LIMITS, Key::Plain, fits::<Limit>).when_read();

/// What holds for everything that an agent follows in an organization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Limit {
    pub org_id: String,
    pub agent_id: String,
    /// So many turns in an hour at most. `None`: as many as there is something new for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub an_hour: Option<u32>,
    /// So many changes in a row by agents, before a person has a part in it again. `None`: as many
    /// as where its owner says nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hops: Option<u64>,
}

impl Limit {
    fn none(org_id: &str, agent_id: &str) -> Self {
        Self {
            org_id: org_id.to_owned(),
            agent_id: agent_id.to_owned(),
            an_hour: None,
            max_hops: None,
        }
    }

    fn key(&self) -> String {
        key(&self.org_id, &self.agent_id)
    }

    /// Whether the other one is the same agent's, in the same organization.
    pub(crate) fn is_for_the_same_as(&self, other: &Self) -> bool {
        self.key() == other.key()
    }

    /// The record of it, for when its agent goes along to another computer.
    pub(crate) fn row(&self) -> Result<(&'static str, String, Vec<u8>), Unavailable> {
        let bytes = serde_json::to_vec(self).map_err(|why| Unavailable::new(why.to_string()))?;
        Ok((LIMITS, self.key(), bytes))
    }

    pub(crate) fn gone(&self) -> (&'static str, String) {
        (LIMITS, self.key())
    }

    pub(super) fn turns(&self) -> Option<usize> {
        self.an_hour.and_then(|turns| usize::try_from(turns).ok())
    }

    /// Whether agents can do more by this one than by the one before.
    fn allows_more_than(&self, was: &Self) -> bool {
        let hops = was.max_hops.or(Some(DEFAULT_MAX_HOPS));
        allows_more(was.an_hour, self.an_hour)
            || (self.max_hops != was.max_hops && allows_more(hops, self.max_hops))
    }
}

fn key(org_id: &str, agent_id: &str) -> String {
    format!("{org_id}/{agent_id}")
}

/// The limits of all agents here.
pub(super) async fn all(app: &App) -> Result<Vec<Limit>, Unavailable> {
    let kept = app.fleet.kept_listed(LIMITS).await?.into_iter();
    let limits = kept.filter_map(|(_, bytes)| serde_json::from_slice(&bytes).ok());
    Ok(limits.collect())
}

/// The one of this agent there.
pub(super) async fn of(app: &App, org_id: &str, agent_id: &str) -> Result<Limit, Unavailable> {
    let kept = app.fleet.kept_book(LIMITS, key(org_id, agent_id)).await?;
    let limit = kept.and_then(|kept| serde_json::from_slice(&kept).ok());
    Ok(limit.unwrap_or_else(|| Limit::none(org_id, agent_id)))
}

async fn keep(app: &App, limit: &Limit) -> Result<(), Unavailable> {
    let is_one = limit.an_hour.is_some() || limit.max_hops.is_some();
    let bytes = is_one.then(|| serde_json::to_vec(limit)).transpose();
    let bytes = bytes.map_err(|why| Unavailable::new(why.to_string()))?;
    app.fleet.keep(LIMITS, limit.key(), bytes).await
}

/// Forgets those that `gone` names: their agents follow nothing there any more.
pub(super) async fn forget(app: &App, gone: impl Fn(&Limit) -> bool) -> Result<(), Unavailable> {
    let mut all = all(app).await?;
    all.retain(gone);
    let gone = all.iter().map(|limit| (LIMITS, limit.key())).collect();
    app.fleet.change_together(Vec::new(), gone).await
}

/// Waits for as long as the owner's limit leaves the agent of this one no turn. Answers whether it
/// had to: what there is to be looked at may be another by then. `anew` ends the wait, and the
/// limit is read once more.
pub(super) async fn had_to_wait(
    app: &App,
    of: &Subscription,
    anew: &Notify,
) -> Result<bool, Unavailable> {
    let mut had_to = false;
    loop {
        let most = self::of(app, &of.org_id, &of.agent_id).await?.turns();
        let Some(until) = app.org.follows().waits(&of.agent_id, most) else {
            return Ok(had_to);
        };
        if !std::mem::replace(&mut had_to, true) {
            let why = "it was woken as often in this hour as its owner allows: what is new waits";
            too_many(app, of, why).await;
        }
        let _ = tokio::time::timeout(until, anew.notified()).await;
    }
}

// ---- setting one ---------------------------------------------------------------------------------

pub(super) fn routes() -> Router<App> {
    Router::new().route("/orgs/{org_id}/subscriptions/limit", post(set))
}

/// A number that somebody asks for. `None`: it is not named, and stays as it is. `Some(None)`:
/// there is to be none.
fn number(asked: &Map<String, Value>, name: &str) -> Result<Option<Option<u32>>, OrgRefusal> {
    let number = match asked.get(name) {
        None => return Ok(None),
        Some(Value::Null) => return Ok(Some(None)),
        Some(number) => number.as_u64().and_then(|one| u32::try_from(one).ok()),
    };
    number.map(|one| Some(Some(one))).ok_or_else(invalid)
}

fn invalid() -> OrgRefusal {
    let why = "Say how many turns there are to be in an hour at most (an_hour), after how many \
               changes in a row by agents a person is waited for (max_hops), or both: a whole number, \
               and null where the owner wants no number of their own.";
    OrgRefusal::new(400, "invalid_limit", why)
}

/// `POST /orgs/{org_id}/subscriptions/limit` `{session, an_hour, max_hops}`: how many turns an agent
/// has in an hour at most for what it follows there, and after how many changes in a row by agents
/// it waits for a person. What is not named stays as it is. An agent sets either for itself, and
/// never higher than it is. Their owner sets them as they like: in an app that is theirs and that no
/// agent uses, or in a turn of an agent's that they began.
async fn set(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let by = asker.who_acts(&app);
    by.may(&app, Wants::Into(&org_id))?;
    let asked = fields(&body)?;
    let (an_hour, max_hops) = (number(&asked, "an_hour")?, number(&asked, "max_hops")?);
    if an_hour.is_none() && max_hops.is_none() {
        return Err(invalid().into());
    }
    let itself = by.agent(&app);
    let agent = named(&app, itself.as_ref(), &text(&asked, "session"))?;
    let (session, agent_id) = (&agent.record.session, &agent.record.agent_id);
    rooms::may_sit(&app, &agent.record, &org_id)?;
    let by_owner = by.0 == Reader::Owner || by.is_told_to(&app).await?;
    if !by_owner && by.0.agent_id() != Some(agent_id.as_str()) {
        let why = "An agent sets this for itself, and for another one only where its owner asks it \
                   to in its own chat.";
        return Err(OrgRefusal::new(403, "owner_only", why).into());
    }
    let limit = {
        let _one = app.org.follows().changing.lock().await;
        let was = of(&app, &org_id, agent_id)
            .await
            .map_err(OrgRefusal::from)?;
        let limit = Limit {
            an_hour: an_hour.map_or(was.an_hour, |turns| turns.filter(|turns| *turns > 0)),
            max_hops: max_hops.map_or(was.max_hops, |hops| hops.map(u64::from)),
            ..was.clone()
        };
        if limit.allows_more_than(&was) {
            if !by_owner {
                let why = "That is more than holds now, and only the owner raises or lifts a \
                           limit: in an app, or by asking an agent of theirs for it in its own \
                           chat.";
                return Err(OrgRefusal::new(403, "owners_limit", why).into());
            }
            asker.is_confirmed(&app).await?;
        }
        keep(&app, &limit).await.map_err(OrgRefusal::from)?;
        limit
    };
    // What waits for a turn is looked at by the new one.
    if let Err(why) = is_back(&app, agent_id).await {
        app.fleet.unread(KIND, &why.0);
    }
    Ok(Json(json!({
        "ok": true,
        "org_id": org_id,
        "session": session,
        "turns_an_hour": limit.an_hour,
        "max_hops": limit.max_hops,
    })))
}
