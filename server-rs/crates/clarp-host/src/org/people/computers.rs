//! The computers that somebody is signed in with at an organization, as its administrators see them,
//! and one of them signed out.
//!
//! The owner does it with their own sign-in there, which has to be an administrator's. An agent does
//! it for them where they told it to in their own chat with it, and not of its own accord: which
//! computers a colleague has is nothing to look at without being asked to.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::routing::{delete, get};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::edge::{ApiError, App, path_segment};
use crate::org::ask::SAY_SO;
use crate::org::doer::Doer;
use crate::org::join::joined;
use crate::org::members::Membership;
use crate::org::routes::{beside, by_others};
use crate::org::server::{OrgRefusal, Server};
use crate::org::who::{Asker, Wants};

/// What is told of a computer: what it is known by and called there, whether the organization runs
/// it, and on which device it was let in.
const TOLD: [&str; 4] = ["host_id", "name", "managed", "let_in_by"];

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/orgs/{org_id}/members/{user_id}/hosts", get(list))
        .route(
            "/orgs/{org_id}/members/{user_id}/hosts/{host_id}",
            delete(sign_out),
        )
}

/// The way of whoever asks to the server, as the administrator that the owner is there.
async fn way(app: &App, org_id: &str, asker: &Asker) -> Result<Server, OrgRefusal> {
    asker.may(app, Wants::Into(org_id))?;
    asker.is_confirmed(app).await?;
    let org: Arc<Membership> = joined(&app.org, org_id)?;
    let doer = Doer::of(app, asker).await?;
    if doer.has_to_ask() {
        let why = "An administrator looks at somebody's computers and signs them out, and an agent \
                   of theirs only where they told it to in their own chat with it. Ask your owner \
                   there.";
        return Err(OrgRefusal::new(403, "owner_only", why));
    }
    let by = doer.on_behalf(app, &org).await?;
    let orgs = app.org.clone();
    beside(move || {
        if !org.card()?.member_hosts {
            return Err(OrgRefusal::outdated());
        }
        Ok(orgs.device(&org)?.on_behalf(by))
    })
    .await
}

fn of(user_id: &str) -> String {
    format!("/v1/users/{}/hosts", path_segment(user_id))
}

/// `GET /orgs/{org_id}/members/{user_id}/hosts`: the computers that somebody there is signed in
/// with.
async fn list(
    State(app): State<App>,
    Path((org_id, user_id)): Path<(String, String)>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    let server = way(&app, &org_id, &asker).await?;
    let path = of(&user_id);
    let said = beside(move || server.get(&path)).await?;
    let hosts = said["hosts"].as_array().into_iter().flatten();
    let told = |host: &Value| {
        let named = TOLD.iter().map(|name| (*name, host[*name].clone()));
        json!(named.collect::<std::collections::BTreeMap<_, _>>())
    };
    let said = json!({
        "org_id": org_id, "user_id": user_id, "hosts": hosts.map(told).collect::<Vec<_>>(),
    });
    Ok(Json(by_others(&asker, said)))
}

/// `DELETE /orgs/{org_id}/members/{user_id}/hosts/{host_id}`: signs one of them out. One that joined
/// by itself is out completely.
async fn sign_out(
    State(app): State<App>,
    Path((org_id, user_id, host_id)): Path<(String, String, String)>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    let server = way(&app, &org_id, &asker).await?;
    let path = format!("{}/{}", of(&user_id), path_segment(&host_id));
    beside(move || server.delete(&path)).await?;
    let mut said = json!({
        "ok": true, "org_id": org_id, "user_id": user_id, "host_id": host_id,
    });
    if asker.0.agent_id().is_some() {
        said["note"] = json!(SAY_SO);
    }
    Ok(Json(said))
}
