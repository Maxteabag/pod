//! The versions of an artifact, as this Host serves them: what it was, an earlier one brought
//! back, and a new one published under the id it has.
//!
//! The rules are the kernel's ([`clarp_kernel::artifacts::history`]). Here is who may ask, where
//! the bytes lie, and what is measured of a file before it takes another's place. A `PATCH`, a
//! `POST` to the artifact and the agents' `publish-version` all come to [`publish`], so that they
//! cannot disagree.

use clarp_kernel::artifacts::TRANSCRIPT;

use super::*;
use crate::bound_privacy::Reader;

mod measured;
pub(super) mod patch;

pub(super) use measured::measured;

/// A refusal about a revision: in words, with its code and the revision the artifact is at now.
pub(super) fn refused(code: &str, current: Option<u64>, message: String) -> ApiError {
    let status = match code {
        history::REVISION_NOT_FOUND => StatusCode::NOT_FOUND,
        history::REVISION_NOT_KEPT => StatusCode::GONE,
        _ => StatusCode::CONFLICT,
    };
    let mut body = json!({ "error": message, "code": code });
    if let Some(current) = current {
        body["current_revision"] = json!(current);
    }
    ApiError::custom(status, message, body)
}

fn missing() -> ApiError {
    super::refused(StatusCode::NOT_FOUND, "artifact not found")
}

/// The agent whose artifact this is, for a caller that may change it.
pub(crate) async fn changeable(
    app: &App,
    reader: &Reader,
    writer: Writer<'_>,
    id: &str,
) -> Result<Arc<Member>, ApiError> {
    let member = makers::readable(app, reader, id).await?;
    let member = member.ok_or_else(missing)?;
    native_ui::check_maker(app, &member.record, writer.turn, writer.tools).await?;
    Ok(member)
}

/// `GET /artifacts/<id>/revisions`: what an artifact was, the newest first, or one of its
/// revisions with its content (`?revision=` by its number, `?version=` by what it was called).
pub(super) async fn read(
    app: &App,
    id: &str,
    query: &HashMap<String, String>,
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let number = |key: &str, otherwise: i64| match query.get(key) {
        None => Ok(otherwise),
        Some(given) => given.trim().parse::<i64>().map_err(|_| {
            let why = format!("invalid literal for int() with base 10: '{given}'");
            super::refused(StatusCode::NOT_FOUND, why)
        }),
    };
    let (limit, offset) = (number("limit", 50)?, number("offset", 0)?);
    let wanted = match (query.get("revision"), query.get("version")) {
        (Some(given), _) => Wanted::Number(counted("revision", given)?),
        (None, Some(version)) => Wanted::Version(version),
        (None, None) => Wanted::Page { limit, offset },
    };
    let reader = crate::bound_privacy::reader_of(app, Some(principal), headers).await?;
    let access = render_spec::capable(app, headers);
    told(app, &reader, id, wanted, Some(access)).await
}

/// The number of a revision, as an address or an option says it.
pub(crate) fn counted(name: &str, given: &str) -> Result<u64, ApiError> {
    let number = given.trim().parse::<u64>().ok();
    number.filter(|number| *number > 0).ok_or_else(|| {
        let why = format!("{name} must be a whole number above 0");
        super::refused(StatusCode::BAD_REQUEST, why)
    })
}

/// What is asked for of an artifact's history. `access`: the forms this client can draw, whose
/// content it is shown; `None` where nothing is drawn.
pub(crate) async fn told(
    app: &App,
    reader: &Reader,
    id: &str,
    wanted: Wanted<'_>,
    access: Option<render_spec::Access>,
) -> Result<Value, ApiError> {
    let member = makers::readable(app, reader, id).await?;
    let member = member.ok_or_else(missing)?;
    if member.agent.view().books.history_unread {
        member.agent.queue().await?;
    }
    let view = member.agent.view();
    let book = &view.books.artifacts;
    let side = side_of(reader);
    let asked = book
        .history(id, wanted, side)
        .map_err(|why| match why.why {
            Why::Value => super::refused(StatusCode::NOT_FOUND, why.message),
            _ => conflict(why),
        })?;
    let one = match asked {
        History::Listed {
            rows,
            current,
            has_more,
        } => {
            return Ok(json!({
                "revisions": rows, "current_revision": current, "has_more": has_more,
            }));
        }
        History::One(one) => *one,
    };
    let artifact = book.get(id).ok_or_else(missing)?.for_side(side);
    let not_kept = |what: &str| {
        let why = format!(
            "{what} of revision {} is not kept on this computer",
            one.row["revision"]
        );
        let current = book.current_revision(&artifact);
        refused(history::REVISION_NOT_KEPT, Some(current), why)
    };
    let payload = match one.here.clone() {
        Some(here) => here,
        None => {
            let kept = body_of(app, &one.body).await;
            kept.ok_or_else(|| not_kept("the content"))?
        }
    };
    let mut row = one.row.clone();
    if artifact.kind == spec::KIND && access.is_some_and(|access| !access.draws(&payload)) {
        return Ok(json!({ "revision": row }));
    }
    // What others in an organization made of it may be of another kind than it is here.
    let kind = row["type"].as_str().unwrap_or(&artifact.kind);
    let mut payload = history::shown_payload(kind, payload, &view.books.media);
    if let Some(page) = &one.page {
        let content = page_of(app, page).await;
        let content = content.ok_or_else(|| not_kept("the page"))?;
        payload.insert("content".to_owned(), json!(content));
    }
    row["payload"] = Value::Object(payload);
    Ok(json!({ "revision": row }))
}

/// The payload a revision kept, read on a thread that may wait for the disk.
async fn body_of(app: &App, body: &Blob) -> Option<Map<String, Value>> {
    let (blobs, body) = (app.blobs.clone(), body.clone());
    let read = tokio::task::spawn_blocking(move || actor_ops::kept_body(blobs.as_ref(), &body));
    read.await.ok().flatten()
}

/// `POST /artifacts/<id>/restore {"revision": 3, "expected_revision": 7}`.
pub(super) async fn restore(
    app: &App,
    id: &str,
    body: &[u8],
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    events::full(principal)?;
    let data = object(body)?;
    let number = expected(&data, "revision")?;
    let number =
        number.ok_or_else(|| super::refused(StatusCode::BAD_REQUEST, "revision required"))?;
    let edit = expected(&data, "expected_revision")?;
    let reader = crate::bound_privacy::reader_of(app, Some(principal), headers).await?;
    let writer = Writer::of(principal, headers);
    let access = render_spec::capable(app, headers);
    restored(app, &reader, writer, id, (number, edit), access).await
}

/// A revision's number in a body, where it names one.
pub(crate) fn expected(data: &Map<String, Value>, key: &str) -> Result<Option<u64>, ApiError> {
    match data.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(given) => match given.as_u64().filter(|number| *number > 0) {
            Some(number) => Ok(Some(number)),
            None => counted(key, "").map(Some),
        },
    }
}

/// An earlier revision brought back, as the artifact's next one. `expected`: the revision its
/// caller read. Of an artifact that an organization has too it is brought back there, so that the
/// two have one history.
pub(crate) async fn restored(
    app: &App,
    reader: &Reader,
    writer: Writer<'_>,
    id: &str,
    (revision, expected): (u64, Option<u64>),
    access: render_spec::Access,
) -> Result<Value, ApiError> {
    let member = changeable(app, reader, writer, id).await?;
    let by = writer.author(app).await?;
    is_open(&member, id, revision, &by).await?;
    let there = crate::org::artifacts::restore(app, &by, id, revision, expected).await;
    if let Some(changed) = there.map_err(of_org)? {
        let row = left(app, &member, id, writer.side()).ok_or_else(missing)?;
        let artifact = shown(app, row, "", access).await;
        return Ok(json!({
            "artifact": artifact, "changed": changed,
            "current_revision": number_of(&member, id, writer.side()),
        }));
    }
    let edit = Edit {
        by,
        expected,
        published: true,
    };
    let want = Want::Restore {
        artifact_id: id.to_owned(),
        revision,
        edit,
    };
    let done = change_form(app, &member, id, want).await?;
    let done = done.map_err(conflict)?;
    let changed = done.changed;
    let artifact = shown(app, done.row(writer.side()), "", access).await;
    Ok(json!({
        "artifact": artifact, "changed": changed,
        "current_revision": number_of(&member, id, writer.side()),
    }))
}

/// The revision an artifact is at for whoever reads this side of it: what a next change expects.
fn number_of(member: &Member, id: &str, side: Side) -> Option<u64> {
    let view = member.agent.view();
    let book = &view.books.artifacts;
    let artifact = book.get(id)?.for_side(side);
    Some(book.current_revision(&artifact))
}

/// Refuses an agent a revision that others in an organization had a part in: it cannot read what
/// it would bring back.
async fn is_open(member: &Member, id: &str, revision: u64, by: &Author) -> Result<(), ApiError> {
    if member.agent.view().books.history_unread {
        member.agent.queue().await?;
    }
    let view = member.agent.view();
    let wanted = Wanted::Number(revision);
    let read = view.books.artifacts.history(id, wanted, sides::side_of(by));
    let closed = read.is_err_and(|why| why.why == Why::Permission);
    if !closed {
        return Ok(());
    }
    let why = "others in the organization had a part in this revision: bring it back there, with \
               `pod-admin org artifact restore`, or have the owner do it";
    let body = json!({ "error": why, "code": "owner_only" });
    Err(ApiError::custom(StatusCode::FORBIDDEN, why, body))
}

/// An artifact as it is now, for whoever changed it by a way that does not answer with it.
fn left(app: &App, member: &Member, id: &str, side: Side) -> Option<Value> {
    let view = member.agent.view();
    let artifact = view.books.artifacts.get(id)?;
    let now = app.clock.now_ms();
    Some(Done::of(artifact, &member.record, &view.books.goals, now).row(side))
}

/// A refusal of an organization's, told as this Host tells its own about revisions.
fn of_org(why: crate::org::server::OrgRefusal) -> ApiError {
    let status = StatusCode::from_u16(why.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut body = Map::clone(&why.more);
    body.insert("error".to_owned(), json!(why.message));
    body.insert("code".to_owned(), json!(why.code));
    ApiError::custom(status, why.message, Value::Object(body))
}

/// Changes what an artifact says: one revision, or none where it is refused or says nothing new.
/// `data` are the fields of a change (`title`, `summary`, `version_label`, `status`, `payload` as
/// a whole or `payload_patch`, and those of a native layout). A new recording or film is measured
/// first, where the change does not say how long it is.
pub(crate) async fn publish(
    app: &App,
    member: &Member,
    id: &str,
    mut data: Map<String, Value>,
    edit: Edit,
    access: render_spec::Access,
) -> Result<Value, ApiError> {
    let keeps_chapters = measured::fill(app, member, id, &mut data, &edit.by).await;
    let transcribed = measured::transcribed(member, id, &data, &edit.by);
    let side = sides::side_of(&edit.by);
    let want = Want::Update {
        artifact_id: id.to_owned(),
        data: Value::Object(data),
        edit,
    };
    let done = change_form(app, member, id, want).await?;
    let done = done.map_err(conflict)?;
    let changed = done.changed;
    let artifact = shown(app, done.row(side), "", access).await;
    // Chapters written for another recording are kept where they fit it, and never in silence.
    let kept = artifact["chapters"].as_array().map_or(0, Vec::len);
    let mut answer = json!({
        "artifact": artifact, "changed": changed, "current_revision": number_of(member, id, side),
    });
    if keeps_chapters && kept > 0 {
        answer["chapters_kept"] = json!(kept);
    }
    if transcribed && answer["artifact"]["payload"].get(TRANSCRIPT).is_none() {
        answer["transcript_dropped"] = json!(true);
    }
    Ok(answer)
}

/// Whether a change could be made as the artifact is now, were these the files its agent has
/// published. Nothing is kept or measured.
pub(crate) fn checked(
    app: &App,
    member: &Member,
    id: &str,
    data: Map<String, Value>,
    edit: &Edit,
    published: &MediaBook,
) -> Result<Artifact, ApiError> {
    let view = member.agent.view();
    let book = sides::ground(&view.books.artifacts, id, &edit.by);
    let mut ctx = Ctx {
        now_ms: app.clock.now_ms(),
        token_hex: &mut ids::hex,
        taken: &|_| false,
        published,
        elsewhere: &|_| false,
        page: &|_| None,
        body: &|_| None,
    };
    let next = book
        .still_at(id, edit.expected)
        .and_then(|()| book.update(id, &Value::Object(data), &mut ctx));
    next.map(|made| made.artifact).map_err(conflict)
}
