//! Joining an organization, leaving it and inviting somebody to it, for whoever here asks for that.
//!
//! All three are the owner's to decide. In an app or a terminal of theirs they do them at once, and
//! so does an agent that they told to in their own chat with it. One that asks of its own accord, or
//! because of what somebody else wrote, has them asked on a card.
//!
//! Who takes an invitation agrees to more than that: the sound of calls there is recorded. That is
//! for the owner to read and to say yes to. So an agent has them asked for it also where they told
//! it to join.

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use clarp_kernel::artifacts::decisions::{Ask, ByName, CardSaid, ForAgent};
use clarp_privacy::policy::Belonging;
use serde_json::{Map, Value, json};

use super::ask::{SAY_SO, WAITS, asked_by, asks};
use super::doer::{Doer, agreed_to, asked_as};
use super::join::{Way, invitation, invite, join, joined, leave};
use super::left::{self, Become};
use super::members::no_member_sign_in;
use super::routes::{beside, fields, row, text};
use super::server::{OnBehalf, OrgRefusal};
use super::who::{Asker, Wants};
use super::{artifacts, rooms, says};
use crate::bound_privacy::{Asked, Change, asked_no_more};
use crate::edge::{ApiError, App};

/// Puts the question to the owner in the chat of whoever asks for it. `question` is that for agents,
/// and `elsewhere` what is said of the card where it says too much. Answers what whoever asks is told.
async fn ask(
    app: &App,
    doer: &Doer,
    (question, card, elsewhere): (String, CardSaid, Option<ByName>),
    what: Belonging,
) -> Result<Value, OrgRefusal> {
    let agent = doer.by.agent(app);
    let agent = agent.ok_or_else(|| {
        let why = "Only the owner does this, or an agent of theirs that asks them.";
        OrgRefusal::new(403, "owner_only", why)
    })?;
    let told = ForAgent {
        question,
        ..ForAgent::default()
    };
    let card = Ask {
        by_host: true,
        by_name: elsewhere,
        ..card.ask(told)
    };
    let asked = asked_by(app, &agent, Change::Belonging(what), card).await?;
    Ok(json!({ "ok": true, "asked": asked, "note": WAITS }))
}

/// Whoever asked for the same on a card before asks no more.
async fn is_done(app: &App, what: &Belonging) {
    let same = move |asked: &Change| matches!(asked, Change::Belonging(one) if is_same(one, what));
    asked_no_more(app, same).await;
}

fn is_same(one: &Belonging, other: &Belonging) -> bool {
    match (one, other) {
        // However somebody came in there, this computer is in.
        (Belonging::Join { url, .. }, Belonging::Join { url: other, .. }) => url == other,
        (Belonging::Leave { org_id, .. }, Belonging::Leave { org_id: other, .. }) => {
            org_id == other
        }
        _ => one == other,
    }
}

// ---- joining one ---------------------------------------------------------------------------------

/// `POST /orgs`: joins one, by an invitation's link or an address with a code or a token.
pub(super) async fn join_one(
    State(app): State<App>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    asker.may(&app, Wants::Belong)?;
    asker.is_confirmed(&app).await?;
    if crate::features::package_control::managed(&app) {
        let why = "This Host is managed by an organization: which ones it belongs to is decided \
                   there.";
        return Err(OrgRefusal::new(409, "host_is_managed", why).into());
    }
    let asked = fields(&body)?;
    let way = Way::read(&asked)?;
    let doer = Doer::of(&app, &asker).await?;
    if doer.has_to_ask() || (!doer.in_person && way.is_invitation()) {
        let persona = asks(&app, &doer.by);
        let question = format!(
            "{persona} asks that this computer joins the organization at {}.",
            way.url()
        );
        let card = says::joins(&persona, way.url(), way.is_invitation());
        let what = Belonging::Join {
            url: way.url().to_owned(),
            asked: Value::Object(asked),
        };
        let asked = ask(&app, &doer, (question, card, None), what).await?;
        return Ok((StatusCode::ACCEPTED, Json(asked)).into_response());
    }
    let answer = joins(&app, way, doer.called(&app)).await?;
    Ok((StatusCode::CREATED, Json(answer)).into_response())
}

/// `agent`: the one that does this for the owner, who told it to or said yes.
async fn joins(app: &App, way: Way, agent: Option<String>) -> Result<Value, OrgRefusal> {
    let orgs = app.org.clone();
    let what = Belonging::Join {
        url: way.url().to_owned(),
        asked: Value::Null,
    };
    let member = beside(move || join(&orgs, &way, agent.as_deref())).await?;
    is_done(app, &what).await;
    // What was shared with it before is brought up to date again.
    let org_id = member.org_id();
    artifacts::look(app, |of| of == org_id);
    Ok(json!({ "ok": true, "org": row(app, &member) }))
}

// ---- leaving one ---------------------------------------------------------------------------------

/// `DELETE /orgs/{org_id}?agents=release|keep`: leaves one. Who is bound to it is the owner's own
/// then, or stays bound, and runs no turn until it is joined again or the agent is unbound.
pub(super) async fn leave_one(
    State(app): State<App>,
    Path(org_id): Path<String>,
    RawQuery(query): RawQuery,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Belong)?;
    asker.is_confirmed(&app).await?;
    let agents = Become::read(query.as_deref())?;
    let org = joined(&app.org, &org_id)?;
    let doer = Doer::of(&app, &asker).await?;
    if doer.has_to_ask() {
        let persona = asks(&app, &doer.by);
        let release = agents == Become::Released;
        let works_there = !left::agents_of(&app, &org_id).is_empty();
        let then = match release {
            true => " The agents that work for it are to be yours alone then.",
            false => "",
        };
        let question = format!("{persona} asks that this computer leaves {org_id}.{then}");
        let called = app.org.called(&org_id);
        let card = says::leaves(&persona, called.as_deref(), works_there.then_some(release));
        let what = Belonging::Leave { org_id, release };
        let asked = ask(&app, &doer, (question, card, None), what).await?;
        return Ok(Json(asked));
    }
    let by = doer.on_behalf(&app, &org).await;
    Ok(Json(leaves(&app, &org_id, agents, by).await?))
}

/// `by`: what its server is told of who does this. Where it cannot be told, or does not answer, it is
/// left all the same, and this computer's sign-in stays there.
async fn leaves(
    app: &App,
    org_id: &str,
    agents: Become,
    by: Result<Option<OnBehalf>, OrgRefusal>,
) -> Result<Value, OrgRefusal> {
    joined(&app.org, org_id)?;
    artifacts::keeps_what_waits(app, org_id).await?;
    let (orgs, id) = (app.org.clone(), org_id.to_owned());
    let signed_out = beside(move || leave(&orgs, &id, by)).await?;
    rooms::left(app, org_id).await?;
    let released = agents.of_all(app, org_id).await;
    left::look(app, org_id).await;
    let what = Belonging::Leave {
        org_id: org_id.to_owned(),
        release: false,
    };
    is_done(app, &what).await;
    let mut answer = json!({
        "ok": true,
        "org_id": org_id,
        "signed_out_there": signed_out,
        "agents_released": released,
        "agents_still_bound": left::agents_of(app, org_id),
    });
    if !signed_out {
        answer["note"] = json!(format!(
            "This computer forgot its sign-in, and {org_id}'s server may have it still: only a \
             computer that joined with an invitation can sign itself out there, while the server \
             answers and lets it. An administrator of {org_id} can end the sign-in there."
        ));
    }
    Ok(answer)
}

// ---- inviting somebody ---------------------------------------------------------------------------

/// `POST /orgs/{org_id}/invites`: invites somebody to it.
pub(super) async fn invite_one(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    asker.is_confirmed(&app).await?;
    let whom = invitation(&fields(&body)?)?;
    let org = joined(&app.org, &org_id)?;
    // Nobody is asked for what cannot be done then.
    org.joined().device.ok_or_else(no_member_sign_in)?;
    let doer = Doer::of(&app, &asker).await?;
    let by = doer.on_behalf(&app, &org).await?;
    if doer.has_to_ask() {
        let persona = asks(&app, &doer.by);
        let email = whom["email"].as_str().unwrap_or_default();
        let (groups, rooms) = (into(&whom, "groups"), into(&whom, "room_ids"));
        let question = format!(
            "{persona} asks to invite {email} to {org_id}{}{}.",
            and_into("groups", &groups),
            and_into("rooms", &rooms)
        );
        let server = org.server();
        let rooms = beside(move || rooms::called(&server, &rooms)).await?;
        let called = app.org.called(&org_id);
        let (card, elsewhere) = says::invites(&persona, called.as_deref(), &whom, &rooms);
        let what = Belonging::Invite {
            org_id,
            asked: whom,
        };
        let asked = ask(&app, &doer, (question, card, Some(elsewhere)), what).await?;
        return Ok((StatusCode::ACCEPTED, Json(asked)).into_response());
    }
    let mut made = invites(&app, &org_id, &whom, by).await?;
    if !doer.in_person {
        made["note"] = json!(SAY_SO);
    }
    Ok((StatusCode::CREATED, Json(made)).into_response())
}

/// What somebody who is invited comes into, by its names or ids there.
fn into(whom: &Value, which: &str) -> Vec<String> {
    let all = whom[which].as_array().into_iter().flatten();
    all.filter_map(Value::as_str).map(str::to_owned).collect()
}

/// The same as an agent is told of it.
fn and_into(which: &str, all: &[String]) -> String {
    match all.is_empty() {
        true => String::new(),
        false => format!(", into the {which} {}", all.join(", ")),
    }
}

async fn invites(
    app: &App,
    org_id: &str,
    whom: &Value,
    by: Option<OnBehalf>,
) -> Result<Value, OrgRefusal> {
    let (orgs, id, asked) = (app.org.clone(), org_id.to_owned(), whom.clone());
    let made = beside(move || invite(&orgs, &id, &asked, by)).await?;
    let what = Belonging::Invite {
        org_id: org_id.to_owned(),
        asked: whom.clone(),
    };
    is_done(app, &what).await;
    Ok(made)
}

// ---- after a yes ---------------------------------------------------------------------------------

/// Does what an agent asked its owner for and they said yes to. Answers what the agent hears of it
/// beside that, where there is something that it has to know.
pub(super) async fn agreed(
    app: &App,
    what: &Belonging,
    card: &Asked,
) -> Result<Option<String>, OrgRefusal> {
    match what {
        Belonging::Join { asked, .. } => {
            let asked: &Map<String, Value> = asked.as_object().ok_or_else(no_longer_known)?;
            let way = Way::read(asked)?.agreed_to();
            let made = joins(app, way, Some(asked_as(app, card))).await?;
            let org_id = made["org"]["org_id"].as_str().unwrap_or_default();
            Ok(Some(format!(
                "This computer belongs to {org_id} now. An agent works for it once it is bound to \
                 it: pod-admin org bind --org {org_id} --session SESSION."
            )))
        }
        Belonging::Leave { org_id, release } => {
            let org = joined(&app.org, org_id)?;
            let by = agreed_to(app, &org, card).await.map(Some);
            let agents = match release {
                true => Become::Released,
                false => Become::Kept,
            };
            leaves(app, org_id, agents, by).await.map(|_| None)
        }
        Belonging::Invite { org_id, asked } => {
            let org = joined(&app.org, org_id)?;
            let by = agreed_to(app, &org, card).await?;
            let made = invites(app, org_id, asked, Some(by)).await?;
            let email = text(asked.as_object().ok_or_else(no_longer_known)?, "email");
            let link = made["join_url"].as_str().unwrap_or_default();
            Ok(Some(format!(
                "{email} is invited to {org_id}. This is the invitation, which is for them alone: \
                 {link}"
            )))
        }
    }
}

fn no_longer_known() -> OrgRefusal {
    let why = "What was asked for is not known here any more.";
    OrgRefusal::new(410, "not_known", why)
}

/// Where an organization is that somebody wants to join, as they read it.
pub(super) fn place(url: &str) -> String {
    let link = url::Url::parse(url).ok();
    let host = link.as_ref().and_then(|link| link.host_str());
    host.unwrap_or(url).to_owned()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
