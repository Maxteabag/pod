//! What agents made for the user and what they ask the user, as the Host serves it.
//!
//! The rules are in [`clarp_kernel::artifacts`]. An artifact is in the log of the agent that
//! made it, so everything that changes one is carried out on that agent's thread
//! ([`carry_out`]); what the apps read across agents (the library, the inbox, an artifact by
//! its id) is read off the books the agents publish. The routes answer as the Python Host's
//! do (`server/lib/routes/artifacts.py`): the same statuses, the same words.
//!
//! When the user answers a request, the answer is told to the agent that asked as a
//! message, and the request's mark that it was told is written in the same append: an
//! answer is told once, also across a kill of the Host between the two.

pub(crate) mod events;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use axum::extract::{Extension, Path, Query, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use clarp_actor::{Actor, ActorError, Kept, Outputs};
use clarp_kernel::artifacts::browser_handoffs;
use clarp_kernel::artifacts::decisions::{self, Ask, Given, OnBehalf};
use clarp_kernel::artifacts::form_cards;
use clarp_kernel::artifacts::forms;
use clarp_kernel::artifacts::history::{
    self, Author, Blob, Change, Fresh, History, RevisionRecord, Wanted,
};
use clarp_kernel::artifacts::render_spec::{self as spec, Catalog, J};
use clarp_kernel::artifacts::reports::{self, Page};
use clarp_kernel::artifacts::shared::{Linked, Side};
use clarp_kernel::artifacts::updates;
use clarp_kernel::artifacts::{
    self, Artifact, ArtifactBook, Ctx, Listing, Made, Maker, New, Refused, Shelf, Why,
};
use clarp_kernel::conversation::Message;
use clarp_kernel::goals::GoalBook;
use clarp_kernel::media::{Asset, MediaBook};
use clarp_kernel::push;
use clarp_kernel::python;
use clarp_kernel::turn::{Admission, Origin};
use clarp_ports::blobs::Blobs;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::agent::View;
use crate::edge::{ApiError, App, Presented, Principal};
use crate::fleet::{AgentRecord, Directory, Member};
use crate::ids;
use crate::pairing::Scope;
use crate::pusher::Requested;
use crate::render_spec;
use clarp_kernel::notify_events::Loc;

mod actor_ops;
pub(crate) use actor_ops::{kept_body, kept_page};
mod artifact_routes;
pub(crate) use artifact_routes::artifact_rest_param;
mod cache;
pub(crate) mod claims;
mod decision_routes;
mod detail;
pub(crate) mod handoffs;
mod inbox;
pub(crate) mod libraries;
mod library_tree;
pub(crate) mod listening;
mod makers;
pub(crate) mod native_ui;
mod pages;
pub(crate) mod playback;
mod port;
pub mod put_away;
pub(crate) mod sides;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod sides_tests;
mod story_guard;
mod sync;
pub(crate) use sync::MAX_KNOWN_IDS;
mod type_routes;
mod type_store;
pub(crate) mod versions;
mod want;
mod wire_rows;
mod writer;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod type_tests;

pub(crate) use actor_ops::kept_revisions;
pub use actor_ops::{carry_out, settle};
pub(crate) use artifact_routes::{change, create, posted, posted_with_library};
pub use cache::LibraryCache;
pub(crate) use cache::{
    ArtifactsCacheHint, ArtifactsCacheKey, BookWatch, cached_library_response,
    lookup_scoped_artifacts, parse_artifacts_cache_key, search_readable, store_scoped_artifacts,
};
pub(crate) use decision_routes::KEPT as DECISION_OWNERS;
pub(crate) use decision_routes::{
    DecisionRequest, app_decision, approval_choice, ask_of, asked_of, card_now, decide,
    decision_notice, publish_request, request,
};
pub use listening::Desk as ListeningDesk;
pub(crate) use makers::{Makers, holder_of, maker_of, readable, side_of};
pub(crate) use pages::{page_of, shown};
pub use port::{ArtifactsPort, routes_for};
pub use story_guard::StoryGuard;
pub(crate) use story_guard::stories_a_day;
pub(crate) use type_routes::list as list_types;
pub use type_routes::{ArtifactTypesPort, routes_for as artifact_type_routes_for};
pub use type_store::{StoredArtifactType, TypeSpec, TypeWrite};
pub use want::{Carried, Done, Edit, Want};
pub(crate) use writer::Writer;

use artifact_routes::Params;
use cache::{
    CachedArtifactsEntry, CachedInboxEntry, CachedPinnedEntry, InboxCacheKey, PinnedCacheKey,
    books_match, evict_library_vec, lookup_owner_artifacts, select_artifacts, select_pinned,
    weak_arc_eq,
};
use decision_routes::change_form;
use inbox::{InboxCursorError, select_inbox_page};
use makers::read_by;
use pages::{
    all_shown, hydrate_plan_row, hydrate_plans_for_selected, load_pages_for_selected,
    omit_plan_history, representation, spec_of,
};
use wire_rows::{
    LIBRARY_CACHE_MAX, LIBRARY_CACHE_MAX_BYTES, LIBRARY_CACHE_TOTAL_MAX_BYTES, PreparedArtifact,
    SCOPED_LIBRARY_CACHE_MAX, SCOPED_LIBRARY_CACHE_TOTAL_MAX_BYTES, WireArtifactSlice,
    WireArtifactsEnvelope, WireInboxEnvelope, artifact_is_listed, estimate_selected_json_bytes,
    library_ttl_for_selected,
};

/// An agent's books as anyone may read them without asking the agent.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Books {
    pub artifacts: ArtifactBook,
    pub goals: GoalBook,
    /// The files the agent published.
    pub media: Arc<MediaBook>,
}

/// A decision inferred from a reply must still be current when the actor writes it.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionGuard {
    pub conversation: String,
    pub head: u64,
    pub queue_revision: u64,
    /// The open cards the judge was shown: it found that none of them asks the same.
    pub shown: Vec<String>,
}

impl DecisionGuard {
    pub(crate) fn open_in(book: &ArtifactBook, now: i64) -> Vec<String> {
        book.artifacts()
            .filter(|item| item.deleted_at.is_none())
            .filter(|item| item.decision.as_ref().is_some_and(|d| d.open(now)))
            .map(|item| item.artifact_id.clone())
            .collect()
    }

    pub(crate) fn covered(&self, book: &ArtifactBook, reference: &str, now: i64) -> bool {
        book.artifacts().any(|item| {
            item.decision.as_ref().is_some_and(|decision| {
                item.reference_id == reference
                    || (item.deleted_at.is_none()
                        && decision.open(now)
                        && !self.shown.contains(&item.artifact_id))
            })
        })
    }

    /// Whether the form a request asks for no longer waits: it was answered or closed, or
    /// another open request asks for it.
    pub(crate) fn form_settled(book: &ArtifactBook, ask: &Ask, now: i64) -> bool {
        let form = ask
            .payload
            .as_ref()
            .and_then(|p| p[form_cards::FORM].as_str());
        form.is_some_and(|id| {
            !book.get(id).is_some_and(form_cards::unanswered) || book.forms_asked(now).contains(id)
        })
    }
}

pub(crate) async fn publish_story(
    target: &Member,
    body: &Map<String, Value>,
    reference_id: String,
    guard: StoryGuard,
    by: Author,
) -> Result<(), ApiError> {
    let new = New {
        kind: "story".into(),
        status: "ready".into(),
        title: said(body, "title", ""),
        summary: said(body, "summary", ""),
        payload: body.get("payload").cloned(),
        reference_id,
        ..New::default()
    };
    ask_agent(target, Want::Story(new, guard, by)).await?;
    Ok(())
}

fn is_plugin_notice(member: &Member, artifact: &Artifact) -> bool {
    member.record.session.starts_with("plugin-")
        && artifact.kind == "release"
        && artifact.reference_id.starts_with("plugin-install:")
}

/// The agents with what they publish, read once for one request.
struct Fleet(Vec<(Arc<Member>, Arc<View>)>);

impl Fleet {
    fn of(app: &App) -> Self {
        let directory = app.fleet.directory();
        Self(
            directory
                .makers()
                .map(|member| (member.clone(), member.agent.view()))
                .collect(),
        )
    }

    /// Only decision reads may consider the janitors alongside the regular roster.
    fn for_decisions(directory: &Directory) -> Self {
        Self(
            directory
                .members
                .iter()
                .chain(&directory.janitors)
                .map(|member| (member.clone(), member.agent.view()))
                .collect(),
        )
    }

    /// Collects both the full `Weak<Books>` slice for cache validation and only the members that
    /// actually hold artifacts in one pass over `directory`.
    fn with_books(directory: &Directory) -> (Self, Vec<Weak<Books>>) {
        Self::watched(directory, false)
    }

    fn watched(directory: &Directory, inbox: bool) -> (Self, Vec<Weak<Books>>) {
        let mut books = Vec::with_capacity(directory.members.len() + directory.janitors.len() + 1);
        let mut non_empty = Vec::new();
        for member in directory.makers() {
            let view = member.agent.view();
            books.push(Arc::downgrade(&view.books));
            if view.books.artifacts.artifacts().next().is_some() {
                non_empty.push((member.clone(), view));
            }
        }
        for member in &directory.janitors {
            let view = member.agent.view();
            books.push(Arc::downgrade(&view.books));
            if inbox
                && view
                    .books
                    .artifacts
                    .artifacts()
                    .any(|a| a.decision.is_some() || is_plugin_notice(member, a))
            {
                non_empty.push((member.clone(), view));
            }
        }
        (Self(non_empty), books)
    }

    /// Scoped variant of [`Self::with_books`] for `/artifacts?session=&agent_id=`.
    /// When scoped to a session or agent id, watches only the matching member(s)' `Books`
    /// handles so unrelated agent writes never bust scoped artifact queries.
    fn scoped_with_books(directory: &Directory, session: &str, id: &str) -> (Self, BookWatch) {
        if session.is_empty() && id.is_empty() {
            let (fleet, books) = Self::with_books(directory);
            return (fleet, BookWatch::All(books));
        }
        let mut watched = Vec::new();
        let mut non_empty = Vec::new();
        for (idx, member) in directory.makers().enumerate() {
            if (!session.is_empty() && member.record.session != session)
                || (!id.is_empty() && member.record.agent_id != id)
            {
                continue;
            }
            let view = member.agent.view();
            watched.push((idx, false, Arc::downgrade(&view.books)));
            if view.books.artifacts.artifacts().next().is_some() {
                non_empty.push((member.clone(), view));
            }
        }
        for (idx, member) in directory.janitors.iter().enumerate() {
            if (!session.is_empty() && member.record.session != session)
                || (!id.is_empty() && member.record.agent_id != id)
            {
                continue;
            }
            let view = member.agent.view();
            watched.push((idx, true, Arc::downgrade(&view.books)));
            if view.books.artifacts.artifacts().next().is_some() {
                non_empty.push((member.clone(), view));
            }
        }
        (Self(non_empty), BookWatch::Scoped(watched))
    }

    /// Published and moved artifacts both take their session and id from the maker
    /// of their shelf. Read just the matching shelf when either key is supplied.
    fn scoped(app: &App, session: &str, id: &str) -> Self {
        if session.is_empty() && id.is_empty() {
            return Self::of(app);
        }
        let dir = app.fleet.directory();
        let janitor = dir.janitor(if session.is_empty() { id } else { session });
        Self(
            dir.members
                .iter()
                .chain(janitor)
                .filter(|member| session.is_empty() || member.record.session == session)
                .filter(|member| id.is_empty() || member.record.agent_id == id)
                .map(|member| (member.clone(), member.agent.view()))
                .collect(),
        )
    }

    /// The roster and the one janitor whose shelf holds this decision (its exact id): a card of
    /// the Quota keeper answered by its id, as the Python Host's janitors, which are agents
    /// there, ask their owner. Never a list the roster's members make.
    fn holding(app: &App, decision_id: &str) -> Self {
        let mut fleet = Self::of(app);
        let dir = app.fleet.directory();
        let holds = |m: &&Arc<Member>| {
            let view = m.agent.view();
            view.books.artifacts.of_decision(decision_id).is_some()
        };
        if let Some(m) = dir.janitors.iter().find(holds) {
            fleet.0.push((m.clone(), m.agent.view()));
        }
        fleet
    }

    fn shelves(&self) -> Vec<Shelf<'_>> {
        self.0
            .iter()
            .map(|(member, view)| Shelf {
                maker: Maker {
                    agent_id: &member.record.agent_id,
                    session: &member.record.session,
                    persona: &member.record.persona,
                },
                artifacts: &view.books.artifacts,
                goals: &view.books.goals,
            })
            .collect()
    }

    /// The agent that has the artifact with this id. `discarded` also finds one that was
    /// discarded.
    fn holder(&self, artifact_id: &str, discarded: bool) -> Option<&Arc<Member>> {
        let has = |view: &View| {
            let found = view.books.artifacts.any(artifact_id);
            found.is_some_and(|artifact| discarded || artifact.deleted_at.is_none())
        };
        self.0
            .iter()
            .find(|(_, view)| has(view))
            .map(|(member, _)| member)
    }

    fn spec(&self, artifact_id: &str) -> Option<&Artifact> {
        self.0
            .iter()
            .find_map(|(_, view)| view.books.artifacts.any(artifact_id))
            .filter(|artifact| artifact.kind == spec::KIND)
    }

    /// The agent that asked the request with this id.
    fn asker(&self, decision_id: &str) -> Option<&(Arc<Member>, Arc<View>)> {
        let asked = |view: &View| view.books.artifacts.of_decision(decision_id).is_some();
        self.0.iter().find(|(_, view)| asked(view))
    }
}

fn refused(status: StatusCode, message: impl Into<String>) -> ApiError {
    ApiError::new(status, message)
}

/// A refusal of the rules as the routes answer it: what the caller may not do is forbidden,
/// everything else is a conflict with what is there.
pub(crate) fn conflict(why: Refused) -> ApiError {
    let status = match why.why {
        Why::BadRequest => StatusCode::BAD_REQUEST,
        Why::Permission => StatusCode::FORBIDDEN,
        Why::Value | Why::Integrity => StatusCode::CONFLICT,
        Why::Spec(_) => return render_spec::said(why),
        Why::Revision { code, current } => return versions::refused(code, current, why.message),
    };
    ApiError::new(status, why.message)
}

/// The body of a request, which has to be a JSON object.
fn object(body: &[u8]) -> Result<Map<String, Value>, ApiError> {
    match serde_json::from_slice(body) {
        Ok(Value::Object(fields)) => Ok(fields),
        _ => Err(refused(StatusCode::BAD_REQUEST, "json object required")),
    }
}

/// A field as the text it is, where what says nothing is no text.
fn said(data: &Map<String, Value>, key: &str, otherwise: &str) -> String {
    match data.get(key) {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(value) if decisions::says_yes(value) => value.to_string(),
        _ => otherwise.to_string(),
    }
}

/// A field that has to be a whole number, and is no truth value.
fn whole(data: &Map<String, Value>, key: &str) -> Result<Value, ApiError> {
    match data.get(key) {
        Some(value) if value.is_i64() || value.is_u64() => Ok(value.clone()),
        _ => Err(refused(
            StatusCode::BAD_REQUEST,
            format!("{key} must be an integer"),
        )),
    }
}

/// Why what came by a link was not filed.
pub(crate) enum NotFiled {
    /// It is no artifact as they are here.
    Refused(String),
    /// Its holder could not write it now.
    Later(String),
}

/// Files what came by a link with its holder, in one write and by the rules for every artifact
/// that is made here. One that is there already is left as it is.
pub(crate) async fn file_received(holder: &Member, new: New) -> Result<(), NotFiled> {
    let id = new.artifact_id.clone();
    if holder.agent.view().books.artifacts.any(&id).is_some() {
        return Ok(());
    }
    let want = Want::Create {
        new,
        by: Author::Unknown,
        taken_elsewhere: false,
        live_elsewhere: false,
    };
    match holder.agent.artifact(want).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(why)) => Err(NotFiled::Refused(why.message)),
        Err(why) => Err(NotFiled::Later(why.0)),
    }
}

/// Whether what came by a link would be filed, by the same rules, with these files of its own.
/// It is asked before anything of it is kept.
pub(crate) fn would_take(app: &App, new: &New, files: &[Asset]) -> Result<(), String> {
    let (book, mut published) = (ArtifactBook::default(), MediaBook::new());
    for file in files {
        published.apply(file);
    }
    let maker = Maker {
        agent_id: "",
        session: "",
        persona: "",
    };
    let mut ctx = Ctx {
        now_ms: app.clock.now_ms(),
        token_hex: &mut ids::hex,
        taken: &|_| false,
        published: &published,
        elsewhere: &|_| false,
        page: &|_| None,
        body: &|_| None,
    };
    let made = book.create(maker, new, &mut ctx);
    made.map(|_| ()).map_err(|why| why.message)
}

async fn ask_agent(member: &Member, want: Want) -> Result<Done, ApiError> {
    member.agent.artifact(want).await?.map_err(conflict)
}

/// Keep a validated widget snapshot in the selected conversation's artifact journal.
pub(crate) async fn publish_widget(
    app: &App,
    target: &Member,
    detail: &clarp_widgets::WidgetDetail,
    caption: Option<&str>,
    turn: Option<&str>,
) -> Result<Value, ApiError> {
    let trace = crate::turn_identity::publishing_trace(app, turn, &target.record.agent_id).await?;
    let new = New {
        kind: "widget".to_owned(),
        status: "ready".to_owned(),
        title: detail.identity.title.clone(),
        summary: caption
            .or(detail.identity.subtitle.as_deref())
            .unwrap_or_default()
            .to_owned(),
        payload: Some(json!({"widget_id": detail.identity.id, "widget": detail})),
        source_trace_id: trace,
        ..New::default()
    };
    let saved = ask_agent(
        target,
        Want::Create {
            new,
            // A widget has no history, and nobody who wrote it.
            by: Author::Unknown,
            taken_elsewhere: false,
            live_elsewhere: false,
        },
    )
    .await?;
    Ok(json!({"artifact": saved.artifact}))
}

/// Owner-visible lifecycle notices use the ordinary release artifact and
/// the janitor's journal. Replaying an outbox row after a crash is harmless.
pub(crate) async fn plugin_notice(
    member: &Member,
    reference: &str,
    title: String,
    id: &str,
    version: &str,
    digest: &str,
) -> Result<(), ApiError> {
    if member
        .agent
        .view()
        .books
        .artifacts
        .artifacts()
        .any(|a| a.reference_id == reference)
    {
        return Ok(());
    }
    let new = New {
        kind: "release".into(),
        status: "ready".into(),
        title,
        summary: format!("Version {version} · {id}"),
        reference_id: reference.to_owned(),
        payload: Some(json!({"version":version,"plugin_id":id,"digest":digest})),
        ..New::default()
    };
    ask_agent(
        member,
        Want::Create {
            new,
            by: Author::Unknown,
            taken_elsewhere: false,
            live_elsewhere: false,
        },
    )
    .await?;
    Ok(())
}

/// What waits for the user, as `GET /attention` answers it. `side`: for whom it is read.
pub(crate) fn inbox(
    app: &App,
    side: Side,
    include_questions: bool,
    include_archived: bool,
) -> Value {
    let fleet = Fleet::for_decisions(&app.fleet.directory());
    let now = app.clock.now_ms();
    let shelves = fleet.shelves();
    let (questions, archived) = (include_questions, include_archived);
    let items = decisions::attention(&shelves, side, questions, archived, now);
    let snoozed_items = decisions::snoozed(&shelves, side, questions, archived, now);
    json!({
        "items": items,
        "count": items.len(),
        "decision_format": 2,
        "snoozed_items": snoozed_items,
        "janitor_items": app.janitors.pending(app, include_archived),
    })
}

/// What the Live Activity counts, as the agent each thing is of: every request that waits for
/// the user, each janitor that failed again and again, and everything an agent made that
/// blocks on the user and is not put away.
pub(crate) fn badge(app: &App) -> Vec<String> {
    let fleet = Fleet::of(app);
    let (shelves, now) = (fleet.shelves(), app.clock.now_ms());
    let agent_of = |row: &Value| row["agent_id"].as_str().unwrap_or("").to_string();
    let waiting = decisions::attention(&shelves, Side::Owner, true, false, now);
    let mut items: Vec<String> = waiting.iter().map(agent_of).collect();
    items.extend(app.janitors.pending(app, false).iter().map(agent_of));
    items.extend(updates::blocking_agents(&shelves, now));
    items
}

/// One artifact by its id, as agents read it: what others in an organization made of it is the
/// owner's to read, and whoever asks here may be an agent.
pub(crate) fn find(app: &App, artifact_id: &str) -> Option<Value> {
    detail::Source::find(app, artifact_id, Side::Agent)
        .map(|source| source.row(app.clock.now_ms()))
        .or_else(|| find_janitor(app, artifact_id))
}

fn find_janitor(app: &App, artifact_id: &str) -> Option<Value> {
    let directory = app.fleet.directory();
    let now_ms = app.clock.now_ms();
    for member in &directory.janitors {
        let view = member.agent.view();
        if let Some(art) = view.books.artifacts.get(artifact_id) {
            return Some(art.public(&member.record.persona, &view.books.goals, now_ms));
        }
    }
    // What reached the owner of a janitor that fails, while it is not discarded.
    let alert = app.janitors.alert(artifact_id);
    let alert = alert.filter(|alert| alert.deleted_at.is_none())?;
    Some(alert_row(app, &alert))
}

/// What reached the owner of a janitor that fails, as an artifact of the janitor is shown.
fn alert_row(app: &App, alert: &Artifact) -> Value {
    let directory = app.fleet.directory();
    let mut janitor = directory.janitors.iter();
    let persona = janitor.find(|m| m.record.agent_id == alert.agent_id);
    let persona = persona
        .map(|m| m.record.persona.clone())
        .unwrap_or_default();
    let goals = clarp_kernel::goals::GoalBook::default();
    alert.public(&persona, &goals, app.clock.now_ms())
}

/// The decisions asked in one session, the newest hundred, as rows (with `payload` and
/// `decision`): what the Quota keeper reads its owner's answers from.
pub(crate) fn decisions_of(app: &App, session: &str) -> Vec<Value> {
    let listing = Listing {
        session: session.to_string(),
        kind: "decision".to_string(),
        limit: 100,
        by_creation: true,
        ..Listing::default()
    };
    let fleet = Fleet::scoped(app, session, "");
    let (shelves, now) = (fleet.shelves(), app.clock.now_ms());
    artifacts::list(&shelves, Side::Owner, &listing, now)
}

/// The artifacts of one session, as `GET /artifacts?session=` answers who reads them.
pub(crate) async fn of_session(app: &App, side: Side, session: &str) -> Value {
    let listing = Listing {
        session: session.trim().to_string(),
        limit: 100,
        ..Listing::default()
    };
    let mut rows = {
        let fleet = Fleet::scoped(app, &listing.session, &listing.agent_id);
        artifacts::list(&fleet.shelves(), side, &listing, app.clock.now_ms())
    };
    for row in &mut rows {
        hydrate_plan_row(app, row).await;
    }
    json!({ "artifacts": all_shown(app, rows, "", render_spec::Access::default()).await })
}

/// The artifacts of one session filtered by artifact kind.
pub(crate) async fn of_session_kind(app: &App, session: &str, kind: &str) -> Vec<Value> {
    let listing = Listing {
        session: session.trim().to_string(),
        kind: kind.trim().to_lowercase(),
        limit: 100,
        ..Listing::default()
    };
    let rows = {
        let fleet = Fleet::scoped(app, &listing.session, &listing.agent_id);
        artifacts::list(&fleet.shelves(), Side::Agent, &listing, app.clock.now_ms())
    };
    all_shown(app, rows, "", render_spec::Access::default()).await
}

/// A request to `/artifacts` or `/decisions` that is not a read, whose body holds half of a
/// UTF-16 pair in any text or key, is refused here with one sentence, before any route
/// looks at it, and nothing is kept (the Python Host's `request_texts`, R79). A render spec's
/// own requests are left to the contract's refusals, which name the field (R71).
pub(crate) async fn texts(
    State(app): State<App>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if request.method() == axum::http::Method::GET {
        return next.run(request).await;
    }
    let path = request.uri().path().to_string();
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, clarp_kernel::request_body::JSON_LIMIT).await else {
        return crate::edge::too_large(true);
    };
    let data = render_spec::body(&bytes);
    let lone =
        matches!(&data, Some(J::Object(_))) && data.as_ref().is_some_and(spec::json::holds_lone);
    if lone && !spec_request(&app, &path, data.as_ref()) {
        eprintln!(
            "clarp-host: requestTextRefused {}",
            path.split('/').nth(1).unwrap_or_default()
        );
        return refused(StatusCode::BAD_REQUEST, spec::UNSTORABLE).into_response();
    }
    let request = axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes));
    next.run(request).await
}

/// Whether a request is a render spec's own: one made (`type` render_spec), or one to a
/// render spec that is there.
fn spec_request(app: &App, path: &str, data: Option<&J>) -> bool {
    if path == "/artifacts" {
        return data.and_then(J::object).is_some_and(render_spec::is_spec);
    }
    let Some(rest) = path.strip_prefix("/artifacts/") else {
        return false;
    };
    let rest = percent_decoded(rest);
    let id = rest.trim_matches('/').split('/').next().unwrap_or_default();
    spec_of(app, id).is_some_and(|spec| spec.deleted_at.is_none())
}

/// A part of a path with its `%XX` read, as Python's `unquote` reads it.
fn percent_decoded(part: &str) -> String {
    clarp_artifacts::projection::percent_decode_path(part)
}

/// The routes of the library, custom artifact types, and the inbox.
pub fn routes() -> Router<App> {
    routes_for::<App>()
        .route("/artifact-sync", axum::routing::post(sync::read))
        .merge(type_routes::routes_for::<App>())
        .merge(native_ui::routes())
        .route(
            "/artifacts/playback-history",
            axum::routing::get(listening::read),
        )
        .merge(libraries::routes())
}
