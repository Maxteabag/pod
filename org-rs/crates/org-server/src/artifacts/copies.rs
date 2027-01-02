//! A copy of something from a direct message, for others to read. One of the two makes it, or an
//! agent that they leave this to. It has files of its own and no history, and is an artifact like
//! any other from then on. It says where it is from, and the chat says that it was made.
use super::change::Stale;
use super::fields::{self, present, Body};
use super::sharing::{self, Given};
use super::{answer, files, once, told, Artifact};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use org_core::artifacts::{self, TRANSCRIPT};
use org_core::auth::Session;
use org_core::rooms::{self, Kind};
use org_core::settings::SHARE;
use org_core::{acts, ApiError, AppState};
use org_merge::Version;
use org_rooms::tell_of_copy;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
pub(super) struct CopyRequest {
    scope: String,
    scope_role: Option<String>,
    members: Option<Vec<Given>>,
    /// What they have seen. A later revision is not shared.
    expected_revision: Option<u64>,
    /// These stand in the copy in place of what is there.
    title: Option<String>,
    summary: Option<String>,
    content: Option<String>,
    #[serde(default, deserialize_with = "present")]
    payload: Option<Option<Value>>,
    /// Whoever asks again with the same one gets the copy that is there.
    client_artifact_id: Option<String>,
}

impl CopyRequest {
    /// What is to be in the copy, and whether whoever shares it took something out or put
    /// something in. What they call it is not that.
    fn applied_to(&self, there: &Version) -> Result<(Version, bool), ApiError> {
        let given =
            |given: &Option<String>, there: &String| given.as_ref().unwrap_or(there).clone();
        let mut version = Version {
            // What the server wrote of a call has rules of its own. The copy is a text like others.
            kind: there.kind.clone().filter(|kind| kind != TRANSCRIPT),
            summary: given(&self.summary, &there.summary),
            content: given(&self.content, &there.content),
            ..there.clone()
        };
        if let Some(payload) = &self.payload {
            version.payload = fields::payload(payload.clone())?;
        }
        let changed = version.summary != there.summary
            || version.content != there.content
            || version.payload != there.payload;
        if let Some(title) = &self.title {
            version.title = title.trim().to_string();
        }
        Ok((version, changed))
    }
}

pub(super) async fn copy(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Body(req): Body<CopyRequest>,
) -> Result<Response, ApiError> {
    let org_id = &state.org_id;
    let copied = session.write(&state.db, |conn, reader| {
        // It is the owner who shares, also where their agent does it.
        let sharer = || match acts::owner(conn, &reader, &SHARE)? {
            Some(owner) => Ok(owner),
            None => Session::require_person(reader.clone()),
        };
        let name = req.client_artifact_id.as_deref();
        if let Some(known) = once::sent_before(conn, &reader, name)? {
            let payload = req.payload.as_ref().and_then(Option::as_ref);
            let files = files::named_by(None, req.content.as_deref(), payload);
            files::shown_before(conn, &known, &reader, files)?;
            let copy = told(conn, &sharer()?, org_id, &known)?;
            return Ok(Ok((StatusCode::OK, copy)));
        }
        // An agent shares for its owner what it was let into itself, and nothing beyond.
        let (there, _) = Artifact::readable(conn, &reader, &id)?;
        let room = match there.room(conn)? {
            Some(room) if rooms::kind_of(conn, room)? == Some(Kind::Dm) => room,
            _ => {
                return Err(ApiError::bad_request(
                    "not_from_a_chat",
                    "only what is in a direct message is copied; share this one itself",
                ))
            }
        };
        let who = sharer()?;
        if req
            .expected_revision
            .is_some_and(|seen| seen != there.revision)
        {
            return Ok(Err(Stale::at(&there, Vec::new())));
        }
        if req.scope.starts_with("room:") {
            return Err(sharing::invalid_scope());
        }
        artifacts::authorize_publish(conn, &who, &req.scope)?;
        let (mut version, changed) = req.applied_to(&there.version)?;
        let in_vain = files::named_in_vain(conn, &there.id, &there.version)?;
        let shared = sharing::for_new(conn, &who, &req.scope, None, req.scope_role, req.members)?;
        files::take_along(conn, &reader, &mut version, room)?;
        files::check_payload(conn, &who, &version.payload, None)?;
        let file = match &version.file {
            Some(id) => Some(files::chosen(conn, &who, id, None)?),
            None => None,
        };

        let by_agent = who.by.as_ref().map(|by| by.name.clone());
        let new = Artifact::new(&who, req.scope, shared.scope_role, version, file.as_ref());
        let peer = rooms::peer(conn, room, &who.user_id)?.ok_or_else(rooms::not_found)?;
        let copy = Artifact {
            source_agent: by_agent.clone(),
            updated_by_agent: by_agent.clone(),
            copied_from: Some(json!({
                "kind": Kind::Dm.as_str(),
                "user_ids": [&who.user_id, &peer.user_id],
                "by_user_id": who.user_id,
                "by_agent": by_agent,
                "ts_ms": new.created_at,
                "changed": changed,
                "room_id": room,
                "artifact_id": there.id,
                "revision": there.revision,
            })),
            ..new
        };
        let mut shown = files::named(&copy.version);
        shown.retain(|file| !in_vain.contains(file));
        copy.publish(conn, org_id, &who, &shared, shown, "artifact.copy")?;
        let line = json!({
            "by_agent": by_agent,
            "title": copy.version.title,
            "scope": copy.scope,
            "shared_count": shared.count(),
        });
        tell_of_copy(conn, org_id, room, &who.user_id, copy.created_at, &line)?;
        once::note(conn, &reader, name, &copy.id)?;
        let copy = told(conn, &who, org_id, &copy.id)?;
        Ok(Ok((StatusCode::CREATED, copy)))
    })?;
    Ok(match copied {
        Ok((status, copy)) => {
            state.org_events.send_replace(());
            answer(status, copy)
        }
        Err(stale) => stale.into_response(),
    })
}
