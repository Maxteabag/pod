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
use clarp_kernel::artifacts::forms::{self, Sent, Submission};
use clarp_kernel::artifacts::history::{
    self, Author, Blob, Change, Fresh, History, RevisionRecord, Wanted,
};
use clarp_kernel::artifacts::render_spec::{self as spec, Catalog, J, Publish};
use clarp_kernel::artifacts::reports::{self, Page};
use clarp_kernel::artifacts::shared::{Linked, Side};
use clarp_kernel::artifacts::updates;
use clarp_kernel::artifacts::{
    self, Artifact, ArtifactBook, Ctx, Listing, Made, Maker, New, Refused, Shelf, Why,
};
use clarp_kernel::conversation::Message;
use clarp_kernel::goals::GoalBook;
use clarp_kernel::media::MediaBook;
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
#[cfg(test)]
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
pub(crate) mod sides;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod sides_tests;
mod story_guard;
mod type_routes;
mod type_store;
pub(crate) mod versions;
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
    DecisionRequest, ask_of, asked_of, decide, decision_notice, publish_request, request,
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
pub(crate) use writer::Writer;

use artifact_routes::Params;
use cache::{
    CachedArtifactsEntry, CachedInboxEntry, CachedPinnedEntry, InboxCacheKey, PinnedCacheKey,
    books_match, evict_library_vec, lookup_owner_artifacts, select_artifacts, select_pinned,
    weak_arc_eq,
};
use decision_routes::change_form;
use inbox::{InboxCursorError, select_inbox_page};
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
    /// They were left by a Host that kept no histories in them: what its artifacts were is in the
    /// agent's log, which is opened before anybody is told there is none.
    pub history_unread: bool,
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

/// Who makes a change, and what is known of it: beside what the change says, never in it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Edit {
    pub by: Author,
    /// The revision its maker read. The change is refused where the artifact has another now.
    pub expected: Option<u64>,
    /// It is a version its maker publishes, and not a state that moves on: the live data of a
    /// native layout counts too.
    pub published: bool,
}

impl Edit {
    pub fn by(by: Author) -> Self {
        Self {
            by,
            ..Self::default()
        }
    }
}

/// What is asked of one agent's artifacts.
#[derive(Debug, Clone, PartialEq)]
pub enum Want {
    Story(New, StoryGuard, Author),
    Create {
        new: New,
        by: Author,
        /// Another agent has an artifact with the id this one is to get.
        taken_elsewhere: bool,
        /// And has not thrown it away.
        live_elsewhere: bool,
    },
    /// The live browser an agent handed to its user is over ([`crate::browser_handoff`]).
    EndHandoff {
        artifact_id: String,
        handoff_id: String,
        end: browser_handoffs::End,
        /// The agent that cancelled it (`agent:<session>`); `None` where the user did.
        cancelled_by: Option<String>,
        title: String,
        /// The card's agent is the one whose browser it is, and is told.
        tells: bool,
    },
    MoveLibrary {
        artifact_id: String,
        library_id: String,
    },
    Update {
        artifact_id: String,
        data: Value,
        edit: Edit,
    },
    /// An earlier revision brought back, as a new one.
    Restore {
        artifact_id: String,
        revision: u64,
        edit: Edit,
    },
    /// Fence a local action against the data its user saw. The program runs
    /// outside the actor after this acceptance, with that exact snapshot.
    CheckNativeAction {
        artifact_id: String,
        revision: u64,
    },
    /// A request to the user.
    Request(Box<Ask>, Option<DecisionGuard>),
    GoalQuestion(Box<Ask>),
    Resolve {
        decision_id: String,
        expected_revision: i64,
        choice: Option<Value>,
        answer: Option<Value>,
        on_behalf_session: Option<String>,
        /// The sessions the owner lets answer in his place.
        designated: Vec<String>,
        /// The session of the turn that asks, where it is one; empty otherwise.
        verified: String,
        /// An agent has the session that answers in the user's place.
        known: bool,
        /// The app asks for the agent's reply to the answer to be spoken.
        synthesize_audio: bool,
        /// How long the answer is held from the agent, for its user to take it back.
        hold_ms: i64,
    },
    /// The user takes their answer back while the agent does not have it yet.
    Undo {
        decision_id: String,
        expected_revision: i64,
    },
    /// The user takes answers they sent to a form back while its agent has not started on
    /// them.
    TakeBack {
        artifact_id: String,
        submission_id: String,
    },
    Dismiss {
        decision_id: String,
        expected_revision: i64,
    },
    Snooze {
        decision_id: String,
        until: Option<i64>,
        expected_revision: Option<i64>,
    },
    Withdraw {
        decision_id: String,
        session: String,
    },
    Archive {
        artifact_id: String,
        archived: bool,
        expected_updated_at: i64,
    },
    Discard {
        artifact_id: String,
        expected_updated_at: i64,
    },
    Pin {
        artifact_id: String,
        pinned: bool,
    },
    /// What became of an artifact in the organization it is shared with ([`crate::org`]), with
    /// the pages that came along.
    Linked {
        artifact_id: String,
        linked: Box<Linked>,
        texts: Vec<(Page, String)>,
    },
    /// A user's answers to a form.
    Submit {
        artifact_id: String,
        sent: Box<Sent>,
    },
    /// A render spec published, or published again as its next revision.
    SpecPublish(Box<Publish>, Author),
    /// A user's answers to a render spec, read as the Python Host reads them. `elsewhere`
    /// is a submission under the same id in another agent's book, with its artifact's id.
    SpecSubmit {
        artifact_id: String,
        data: Box<J>,
        elsewhere: Option<Box<(String, Submission)>>,
        capable: render_spec::Access,
        /// How long the answers are held from the agent, for their user to take them back.
        hold_ms: i64,
    },
}

/// What was done: the artifact as it says itself, whether anything changed, and whether how a
/// request ended still waits to be told to its agent.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Done {
    pub artifact: Value,
    /// The artifact as its owner is shown it, where others in an organization had a part in it.
    pub shown: Option<Value>,
    pub changed: bool,
    pub delivery_pending: bool,
    /// What the one who sent answers to a form is answered.
    pub receipt: Option<Value>,
}

impl Done {
    /// How an artifact was left, and nothing that was done yet.
    fn of(artifact: &Artifact, record: &AgentRecord, goals: &GoalBook, now: i64) -> Self {
        let row = |artifact: &Artifact| artifact.public(&record.persona, goals, now);
        Self {
            artifact: row(artifact),
            shown: artifact.there.is_some().then(|| row(&artifact.as_shown())),
            ..Self::default()
        }
    }

    /// The artifact as this one may read it.
    pub(crate) fn row(self, side: Side) -> Value {
        match self.shown {
            Some(shown) if side == Side::Owner => shown,
            _ => self.artifact,
        }
    }
}

/// What carrying something out comes to, for the agent's thread: the answer, and what the
/// actor decided beside it.
pub struct Carried {
    pub said: Result<Done, Refused>,
    pub outs: Vec<Outputs>,
    /// The message an undo took out of the agent's queue, for those who watch the queue.
    pub taken_back: Option<clarp_actor::Waiting>,
}

/// The agents with what they publish, read once for one request.
struct Fleet(Vec<(Arc<Member>, Arc<View>)>);

impl Fleet {
    fn of(app: &App) -> Self {
        let directory = app.fleet.directory();
        let agents = directory.members.iter();
        Self(
            agents
                .map(|member| (member.clone(), member.agent.view()))
                .collect(),
        )
    }

    /// Collects both the full `Weak<Books>` slice for cache validation and only the members that
    /// actually hold artifacts in one pass over `directory`.
    fn with_books(directory: &Directory) -> (Self, Vec<Weak<Books>>) {
        let mut books = Vec::with_capacity(directory.members.len() + directory.janitors.len());
        let mut non_empty = Vec::new();
        for member in &directory.members {
            let view = member.agent.view();
            books.push(Arc::downgrade(&view.books));
            if view.books.artifacts.artifacts().next().is_some() {
                non_empty.push((member.clone(), view));
            }
        }
        for member in &directory.janitors {
            let view = member.agent.view();
            books.push(Arc::downgrade(&view.books));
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
        for (idx, member) in directory.members.iter().enumerate() {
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

/// What waits for the user, as `GET /attention` answers it.
pub(crate) fn inbox(app: &App, include_questions: bool, include_archived: bool) -> Value {
    let fleet = Fleet::of(app);
    let now = app.clock.now_ms();
    let shelves = fleet.shelves();
    let items = decisions::attention(&shelves, include_questions, include_archived, now);
    let snoozed_items = decisions::snoozed(&shelves, include_questions, include_archived, now);
    json!({
        "items": items,
        "count": items.len(),
        "decision_format": 2,
        "snoozed_items": snoozed_items,
        "janitor_items": app.janitors.pending(app, include_archived),
    })
}

/// What the apps' badge counts, as the agent each thing is of: every request that waits for
/// the user, each janitor that failed again and again, and everything an agent made that
/// blocks on the user and is not put away.
pub(crate) fn badge(app: &App) -> Vec<String> {
    let fleet = Fleet::of(app);
    let (shelves, now) = (fleet.shelves(), app.clock.now_ms());
    let agent_of = |row: &Value| row["agent_id"].as_str().unwrap_or("").to_string();
    let waiting = decisions::attention(&shelves, true, false, now);
    let mut items: Vec<String> = waiting.iter().map(agent_of).collect();
    items.extend(app.janitors.pending(app, false).iter().map(agent_of));
    items.extend(updates::blocking_agents(&shelves, now));
    items
}

/// One artifact by its id, as it says itself: what others in an organization made of it is the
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
    artifacts::list(&fleet.shelves(), &listing, app.clock.now_ms())
}

/// The artifacts of one session, as `GET /artifacts?session=` answers them.
pub(crate) async fn of_session(app: &App, session: &str) -> Value {
    let listing = Listing {
        session: session.trim().to_string(),
        limit: 100,
        ..Listing::default()
    };
    let mut rows = {
        let fleet = Fleet::scoped(app, &listing.session, &listing.agent_id);
        artifacts::list(&fleet.shelves(), &listing, app.clock.now_ms())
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
        artifacts::list(&fleet.shelves(), &listing, app.clock.now_ms())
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
        .merge(type_routes::routes_for::<App>())
        .merge(native_ui::routes())
        .route(
            "/artifacts/playback-history",
            axum::routing::get(listening::read),
        )
        .merge(libraries::routes())
}
