//! The recording of a call, and the text that its people add to it.
//!
//! The organization's server records a call where both of the two want it, and writes nothing out.
//! Here it is played or saved as it comes, and no copy of it stays. Either of the two adds a text,
//! or an agent of theirs that reads their chat. The first one stands, and whoever added it corrects
//! it. Either of them also takes the recording or the text away, for both: in the organization's own
//! app, or by an agent that they told to. Otherwise the agent asks them.
//!
//! What an agent does of this is done at the server under its own name and never as its owner's own
//! act. A server that does not tell the two apart is asked for none of it.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, header};
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use clarp_kernel::artifacts::decisions::{Ask, ForAgent};
use clarp_org::{Scrub, TakenOut};
use clarp_privacy::policy::CallPart;
use serde_json::{Map, Value, json};

use super::{known, no_such_call, told};
use crate::bound_privacy::{Change, Reader, asked_no_more};
use crate::client_control::controlled;
use crate::edge::{ApiError, App};
use crate::org::artifacts::{SAID_TO_BE, told_as};
use crate::org::ask::{SAY_SO, WAITS, asked, asks};
use crate::org::members::Membership;
use crate::org::routes::{beside, by_others, fields, only, org_of};
use crate::org::says;
use crate::org::server::{OrgRefusal, Server};
use crate::org::who::{Asker, Wants};

/// The recorder writes this one kind of file.
const SOUND: &str = "audio/flac";
/// As long as a text may be that is added to a call, as it stands in a request.
const TEXT_MOST: usize = 4 * 1024 * 1024;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/orgs/{org_id}/calls/{call_id}/recording",
            get(play).delete(delete_recording),
        )
        .route(
            "/orgs/{org_id}/calls/{call_id}/transcript",
            get(super::transcript)
                .put(add)
                .delete(delete_text)
                .layer(DefaultBodyLimit::max(TEXT_MOST)),
        )
}

/// Who does something at the organization for this member, and on whose word.
struct Doer {
    /// The owner themselves, on a device that is known to be theirs.
    in_person: bool,
    /// Whoever asks: the agent, also where it has an app do this.
    by: Asker,
    /// The owner told the agent to, in their own chat with it.
    told_to: bool,
}

impl Doer {
    async fn of(app: &App, asker: &Asker) -> Result<Self, OrgRefusal> {
        asker.is_confirmed(app).await?;
        let is_driven = controlled();
        Ok(Self {
            in_person: asker.0 == Reader::Owner && !is_driven,
            by: asker.who_acts(app),
            told_to: !is_driven && asker.is_told_to(app).await?,
        })
    }

    /// Their way to the server. It is asked before anything else is: where an agent cannot do this
    /// under its own name nothing of it is asked there.
    async fn way(&self, app: &App, org: &Arc<Membership>) -> Result<Server, OrgRefusal> {
        if self.in_person {
            return Ok(org.server());
        }
        let agent = self.by.agent(app);
        let name = agent.map(|agent| told_as(&agent.record.persona));
        way_of(org, name.unwrap_or_default(), self.told_to).await
    }
}

/// The way of the agent that is called this.
async fn way_of(org: &Arc<Membership>, name: String, told_to: bool) -> Result<Server, OrgRefusal> {
    let org = org.clone();
    beside(move || {
        let card = org.card()?;
        org.server().for_its_owner(&card, &name, told_to)
    })
    .await
}

/// Refuses what a server from before calls were recorded has no word for.
async fn has_recordings(org: &Arc<Membership>) -> Result<(), OrgRefusal> {
    let org = org.clone();
    let card = beside(move || org.card()).await?;
    match card.call_recordings {
        true => Ok(()),
        false => Err(OrgRefusal::outdated()),
    }
}

/// `GET /orgs/{org_id}/calls/{call_id}/recording?speaker=USER`: what was recorded of a call, both of
/// them in one or one of them alone, as a file that is played or saved.
async fn play(
    State(app): State<App>,
    Path((org_id, call_id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    method: Method,
    headers: HeaderMap,
    asker: Asker,
) -> Result<Response, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let org = org_of(&app, &org_id)?;
    has_recordings(&org).await?;
    known(&app, &asker, &org, &call_id).await?;
    let speaker = only(query.as_deref(), &["speaker"]);
    let path = format!("/v1/calls/{call_id}/recording?{speaker}");
    let mut sound = beside(move || org.server().gives_on(&method, &path, &headers)).await?;
    for (name, value) in [
        (header::CONTENT_TYPE, SOUND),
        (HeaderName::from_static(SAID_TO_BE), SOUND),
        (header::CONTENT_DISPOSITION, "attachment"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        ),
        // It goes for everybody when one of the two deletes it.
        (header::CACHE_CONTROL, "private, no-store"),
    ] {
        let value = HeaderValue::from_static(value);
        sound.headers_mut().insert(name, value);
    }
    Ok(sound)
}

/// What somebody would have written down of a call, as it may leave this computer: one text, or piece
/// by piece with who said it and when.
fn leaving(asked: &Map<String, Value>, scrub: Scrub) -> Result<(Value, TakenOut), OrgRefusal> {
    let wrong = |why: &str| OrgRefusal::new(400, "invalid_transcript", why);
    let mut taken_out = TakenOut::default();
    let body = match (asked.get("text"), asked.get("segments")) {
        (Some(Value::String(text)), None) if !text.trim().is_empty() => {
            json!({ "text": taken_out.note(scrub.done(text)) })
        }
        (None, Some(Value::Array(pieces))) if !pieces.is_empty() => {
            let mut pieces = pieces.clone();
            for piece in &mut pieces {
                let said = piece["text"].as_str().ok_or_else(|| {
                    wrong("Every one of segments has a speaker, start_ms, end_ms and a text.")
                })?;
                piece["text"] = json!(taken_out.note(scrub.done(said)));
            }
            json!({ "segments": pieces })
        }
        _ => {
            return Err(wrong(
                "Say what was said in the call: either as one text, or as segments, each with a \
                 speaker, start_ms, end_ms and a text.",
            ));
        }
    };
    Ok((body, taken_out))
}

/// `PUT /orgs/{org_id}/calls/{call_id}/transcript` `{text}` or `{segments: [{speaker, start_ms,
/// end_ms, language, text}]}`: adds a text to a call, or corrects the one that this member added.
async fn add(
    State(app): State<App>,
    Path((org_id, call_id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let org = org_of(&app, &org_id)?;
    let (text, taken_out) = leaving(&fields(&body)?, org.scrub())?;
    has_recordings(&org).await?;
    let server = Doer::of(&app, &asker).await?.way(&app, &org).await?;
    known(&app, &asker, &org, &call_id).await?;
    let path = format!("/v1/calls/{call_id}/transcript");
    let made = beside(move || server.put(&path, &text));
    let said = json!({
        "ok": true, "org_id": org_id, "call": told(&made.await?["call"]),
        "taken_out": taken_out.row(),
    });
    Ok(Json(by_others(&asker, said)))
}

async fn delete_recording(
    State(app): State<App>,
    Path((org_id, call_id)): Path<(String, String)>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        delete(&app, &asker, (&org_id, &call_id), CallPart::Recording).await?,
    ))
}

async fn delete_text(
    State(app): State<App>,
    Path((org_id, call_id)): Path<(String, String)>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        delete(&app, &asker, (&org_id, &call_id), CallPart::Text).await?,
    ))
}

/// Takes the recording of a call, or its text, away for both of the two. The other of these stays.
async fn delete(
    app: &App,
    asker: &Asker,
    (org_id, call_id): (&str, &str),
    part: CallPart,
) -> Result<Value, OrgRefusal> {
    asker.may(app, Wants::Into(org_id))?;
    let org = org_of(app, org_id)?;
    has_recordings(&org).await?;
    let doer = Doer::of(app, asker).await?;
    if doer.in_person {
        let why = "An organization takes this from you in its app, and from an agent of yours that \
                   you tell to. Delete it there, or ask an agent to.";
        return Err(OrgRefusal::new(403, "person_required", why));
    }
    let server = doer.way(app, &org).await?;
    let call = known(app, asker, &org, call_id).await?;
    if !doer.told_to {
        return ask(app, &doer.by, &org, &call, part).await;
    }
    let call = deletes(server, call_id, part).await?;
    asked_no_more(app, |asked| {
        matches!(asked, Change::Call { org_id: org, call_id: call, part: of, .. }
            if org == org_id && call == call_id && *of == part)
    })
    .await;
    Ok(json!({ "ok": true, "org_id": org_id, "call": told(&call), "note": SAY_SO }))
}

/// Has the server do it. Answers the call as it is then.
async fn deletes(server: Server, call_id: &str, part: CallPart) -> Result<Value, OrgRefusal> {
    let what = match part {
        CallPart::Recording => "recording",
        CallPart::Text => "transcript",
    };
    let path = format!("/v1/calls/{call_id}/{what}");
    let mut made = beside(move || server.delete(&path)).await?;
    Ok(made["call"].take())
}

/// The same, as the owner said yes to on a card of this agent's.
pub(in crate::org) async fn deleted(
    app: &App,
    (org_id, call_id): (&str, &str),
    part: CallPart,
    asker_id: &str,
) -> Result<(), OrgRefusal> {
    let directory = app.fleet.directory();
    let agent = directory.by_id(asker_id);
    let name = agent.map(|agent| told_as(&agent.record.persona));
    let server = way_of(&org_of(app, org_id)?, name.unwrap_or_default(), true).await?;
    deletes(server, call_id, part).await.map(|_| ())
}

/// Asks the owner for it.
async fn ask(
    app: &App,
    asker: &Asker,
    org: &Membership,
    call: &Value,
    part: CallPart,
) -> Result<Value, OrgRefusal> {
    let agent = asker.agent(app);
    let of = agent.as_ref().map(|agent| &agent.record);
    let of = of.ok_or_else(|| OrgRefusal::new(403, "owner_only", "Only the owner does this."))?;
    let (persona, org_id) = (asks(app, asker), org.org_id());
    let call_id = call["call_id"].as_str().ok_or_else(no_such_call)?;
    let what = match part {
        CallPart::Recording => "the recording",
        CallPart::Text => "the text",
    };
    let told = ForAgent {
        question: format!(
            "{persona} asks that {what} of the call {call_id} in {org_id} is deleted."
        ),
        ..ForAgent::default()
    };
    let me = org.joined().user_id;
    let people = call["people"].as_array().into_iter().flatten();
    let other = people.filter(|one| one["user_id"] != me.as_str());
    let with = other.filter_map(|one| one["display_name"].as_str()).next();
    let with = with.unwrap_or_default().to_owned();
    let at = call["created_at"].as_i64().unwrap_or_default();
    let card = Ask {
        by_host: true,
        ..says::deletes_of_a_call(&persona, part, &with, at).ask(told)
    };
    let change = Change::Call {
        org_id: org_id.clone(),
        call_id: call_id.to_owned(),
        part,
        with,
    };
    let asked = asked(app, asker, of, change, card).await?;
    Ok(json!({
        "ok": true, "org_id": org_id, "call_id": call_id, "deleted": false, "asked": asked,
        "note": WAITS,
    }))
}
