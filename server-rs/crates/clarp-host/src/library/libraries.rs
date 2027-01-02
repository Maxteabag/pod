//! Host-wide library metadata and assignment. Artifact ownership stays with the agent's book.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

mod placements;
use super::library_tree::Tree;
use super::*;
use crate::bound_privacy::{Reader, may_read, reader_of};
use artifacts::memberships::Placement;
pub(super) use placements::edit_placement;

const KEY: &str = "artifacts.libraries";
/// The library of what came to this Host by a link, made with the first arrival. What is in it
/// can be moved out and back. Nothing else gets in, and the library itself stays as it is.
pub(crate) const RECEIVED: &str = "received";

/// Where an agent's artifact goes that is put in no other library: to its own. What came by a
/// link has no agent anybody can look at, so that one's is Received.
fn home(record: &crate::fleet::AgentRecord) -> String {
    if record.holds_received {
        RECEIVED.to_owned()
    } else {
        format!("agent:{}", record.agent_id)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Row {
    pub(super) library_id: String,
    /// The custom library this one stands in; none at the top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) parent_library_id: Option<String>,
    kind: String,
    name: String,
    description: String,
    icon: String,
    color: String,
    agent_id: Option<String>,
    session: Option<String>,
    pub(super) artifact_count: usize,
    pub(super) latest_artifact_at: Option<i64>,
    created_at: i64,
    pub(super) updated_at: i64,
    pub(super) archived_at: Option<i64>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Stored {
    pub(super) row: Row,
    // A durable hint only. Write it before the agent append so a restart can find
    // assignments without opening every archived agent. The books decide membership.
    #[serde(default)]
    owners: BTreeSet<String>,
}

pub(super) type Catalog = BTreeMap<String, Stored>;

pub(super) fn catalog(directory: &Directory) -> Result<Catalog, ApiError> {
    directory
        .setting(KEY)
        .map(serde_json::from_str)
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(|_| {
            refused(
                StatusCode::INTERNAL_SERVER_ERROR,
                "invalid artifact library store",
            )
        })
}

async fn save(app: &App, libraries: &Catalog) -> Result<(), ApiError> {
    let value = serde_json::to_string(libraries)
        .map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "invalid library store"))?;
    app.fleet.set(vec![(KEY.to_owned(), value)]).await?;
    Ok(())
}

/// Says that what stands in the libraries changed.
pub(crate) fn changed(app: &App) {
    notify(app);
}

fn notify(app: &App) {
    let cache = &app.library_cache;
    cache
        .artifacts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    cache
        .scoped_artifacts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    cache
        .pinned
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    cache
        .inbox
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    app.hub.publish(
        json!({"type": "artifact_libraries_changed"}),
        app.clock.now_ms(),
    );
}

pub(super) fn names(directory: &Directory) -> BTreeMap<String, String> {
    catalog(directory)
        .unwrap_or_default()
        .into_iter()
        .map(|(id, stored)| (id, stored.row.name))
        .collect()
}

pub(super) fn name(directory: &Directory, id: &str, persona: &str) -> String {
    if id.starts_with("agent:") {
        persona.to_owned()
    } else {
        catalog(directory)
            .unwrap_or_default()
            .remove(id)
            .map_or_else(|| id.to_owned(), |lib| lib.row.name)
    }
}

pub(super) fn name_row(directory: &Directory, row: &mut Value) {
    if let Some(id) = row["library_id"]
        .as_str()
        .filter(|id| !id.starts_with("agent:"))
    {
        row["library_name"] = json!(name(directory, id, ""));
    }
}

pub(crate) async fn load_owners(
    app: &App,
    reader: &Reader,
    library_id: &str,
) -> Result<(), ApiError> {
    let listing = Listing {
        library_id: library_id.to_owned(),
        ..Listing::default()
    };
    load_listed(app, reader, &listing).await
}

/// Persisted owners of the custom shelves, including ones whose books have not opened yet.
pub(super) fn archived_owners(directory: &Directory) -> Result<BTreeSet<String>, ApiError> {
    Ok(catalog(directory)?
        .into_values()
        .flat_map(|lib| lib.owners)
        .collect())
}

/// Opens the books of the archived agents with artifacts in the libraries that are listed.
pub(super) async fn load_listed(
    app: &App,
    reader: &Reader,
    listing: &Listing,
) -> Result<(), ApiError> {
    let library_id = listing.library_id.as_str();
    if top_level(library_id) {
        return Ok(());
    }
    let directory = app.fleet.directory();
    let libraries = catalog(&directory)?;
    let owners: BTreeSet<_> = libraries
        .iter()
        .filter(|(id, _)| {
            library_id.is_empty() || *id == library_id || listing.sublibraries.contains(*id)
        })
        .flat_map(|(_, lib)| &lib.owners)
        .collect();
    for id in owners {
        if let Some(member) = directory.by_id(id)
            && member.agent.books_if_loaded().is_none()
            && may_read(reader, &member.record)
        {
            member.agent.queue().await?;
        }
    }
    Ok(())
}

#[derive(Default, Deserialize)]
struct Fields {
    name: Option<String>,
    library_id: Option<String>,
    description: Option<String>,
    icon: Option<String>,
    color: Option<String>,
    /// Left out keeps the parent; `null` or an empty text is the top.
    #[serde(default, deserialize_with = "given")]
    parent_library_id: Option<Option<String>>,
}

fn given<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(value).map(Some)
}

impl Fields {
    fn apply(self, row: &mut Row) -> Result<(), ApiError> {
        for (given, target, field, min, max) in [
            (self.name, &mut row.name, "name", 1, 80),
            (
                self.description,
                &mut row.description,
                "description",
                0,
                400,
            ),
            (self.icon, &mut row.icon, "icon", 0, 64),
            (self.color, &mut row.color, "color", 0, 32),
        ] {
            if let Some(given) = given {
                let given = given.trim();
                if !(min..=max).contains(&given.chars().count()) {
                    return Err(refused(StatusCode::BAD_REQUEST, format!("invalid {field}")));
                }
                *target = given.to_owned();
            }
        }
        if row.name.is_empty() {
            return Err(refused(StatusCode::BAD_REQUEST, "name required"));
        }
        Ok(())
    }
}

/// An agent's own library, which stands beside the custom ones and holds none.
pub(super) fn top_level(id: &str) -> bool {
    id.starts_with("agent:")
}

/// `include_sublibraries` of a list of artifacts.
pub(super) fn include_sublibraries(query: &HashMap<String, String>) -> Result<bool, ApiError> {
    flag(query, "include_sublibraries", false)
}

fn flag(query: &HashMap<String, String>, key: &str, default: bool) -> Result<bool, ApiError> {
    match query.get(key).map(String::as_str) {
        None => Ok(default),
        Some("1" | "true") => Ok(true),
        Some("0" | "false") => Ok(false),
        Some(_) => Err(refused(StatusCode::BAD_REQUEST, format!("invalid {key}"))),
    }
}

fn valid_id(id: &str) -> bool {
    let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    (2..=63).contains(&id.len())
        && id.as_bytes().first().copied().is_some_and(alnum)
        && id.bytes().all(|b| alnum(b) || matches!(b, b'-' | b'_'))
}

fn generated_id(name: &str, libraries: &Catalog) -> String {
    let slug = name
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let prefixed = format!("lib-{}", if slug.is_empty() { "library" } else { &slug });
    let base = prefixed[..prefixed.len().min(63)].trim_end_matches('-');
    if name.bytes().any(|b| b.is_ascii_alphabetic()) && !libraries.contains_key(base) {
        return base.to_owned();
    }
    let short = base[..base.len().min(58)].trim_end_matches('-');
    loop {
        let id = format!("{short}-{}", ids::hex(2));
        if !libraries.contains_key(&id) {
            return id;
        }
    }
}

fn custom_id(id: &str) -> Result<(), ApiError> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(refused(
            StatusCode::BAD_REQUEST,
            "invalid custom library ID",
        ))
    }
}

/// Received is the Host's own: nobody makes it, changes it, removes it or puts anything in it.
pub(super) fn reject_received(id: &str) -> Result<(), ApiError> {
    if id == RECEIVED {
        Err(refused(
            StatusCode::CONFLICT,
            "Received is where shared links arrive, and cannot be changed or filled by hand. Move \
             what is in it to another library, or delete it",
        ))
    } else {
        Ok(())
    }
}

fn reject_agent_namespace(id: &str) -> Result<(), ApiError> {
    if id.starts_with("agent:") {
        Err(refused(
            StatusCode::BAD_REQUEST,
            "agent libraries belong to their owning agent",
        ))
    } else {
        Ok(())
    }
}

fn missing() -> ApiError {
    refused(StatusCode::NOT_FOUND, "artifact library not found")
}

pub(super) fn memberships(query: &HashMap<String, String>) -> Result<bool, ApiError> {
    flag(query, "memberships", false)
}

#[derive(Default)]
struct Counts {
    direct: BTreeMap<String, (usize, i64)>,
    branch: BTreeMap<String, usize>,
}

pub(super) fn still_here(libraries: &Catalog, id: &str, created: i64) -> bool {
    libraries
        .get(id)
        .is_some_and(|stored| stored.row.created_at == created)
}

pub(super) fn visible_placements<'a>(
    mut art: std::borrow::Cow<'a, Artifact>,
    libraries: &Catalog,
) -> std::borrow::Cow<'a, Artifact> {
    if art
        .memberships
        .extras()
        .iter()
        .any(|(id, at)| !still_here(libraries, id, *at))
    {
        art.to_mut()
            .memberships
            .retain(|id, at| still_here(libraries, id, at));
    }
    art
}

fn counts<'a>(
    members: impl Iterator<Item = &'a Arc<Member>>,
    reader: &Reader,
    tree: &Tree<'_>,
    libraries: &Catalog,
    all: bool,
) -> Counts {
    let mut counts = Counts::default();
    for member in members {
        if !may_read(reader, &member.record) {
            continue;
        }
        let view = member.agent.view();
        let active = member.record.archived_at_ms.is_none() && !member.record.is_janitor;
        for artifact in view
            .books
            .artifacts
            .artifacts()
            .filter(|a| artifact_is_listed(a) && a.kind != artifacts::STORY)
        {
            // The owner's inbox archive does not take an artifact out of the library.
            // A dormant maker's own shelf is hidden, but its custom placements still count.
            let primary =
                (active || artifact.in_custom_library()).then(|| artifact.effective_library_id());
            let extras = artifact
                .memberships
                .extras()
                .iter()
                .filter(|(id, at)| all && still_here(libraries, id, **at))
                .map(|(id, _)| id.clone());
            let mut branches = BTreeSet::new();
            for id in primary.into_iter().chain(extras) {
                if all {
                    let mut next = Some(id.as_str());
                    while let Some(here) = next {
                        if !branches.insert(here.to_owned()) {
                            break;
                        }
                        next = tree.visible_parent(here);
                    }
                }
                let (count, latest) = counts.direct.entry(id).or_insert((0, artifact.updated_at));
                *count += 1;
                *latest = (*latest).max(artifact.updated_at);
            }
            // When a file is in two children, count their common parent only once.
            for id in branches {
                *counts.branch.entry(id).or_default() += 1;
            }
        }
    }
    counts
}

pub(super) fn listed_rows<'a>(
    directory: &Directory,
    members: impl Iterator<Item = &'a Arc<Member>>,
    reader: &Reader,
    include_agents: bool,
    include_archived: bool,
    all: bool,
) -> Result<Vec<Value>, ApiError> {
    let libraries = catalog(directory)?;
    let tree = Tree::of(&libraries);
    let counts = counts(members, reader, &tree, &libraries, all);
    let mut rows: Vec<_> = libraries
        .values()
        .filter(|lib| include_archived || lib.row.archived_at.is_none())
        .map(|lib| library_tree::shown(&tree, &lib.row, &counts.direct))
        .collect();
    if include_agents {
        rows.extend(directory.members.iter().filter_map(|member| {
            let record = &member.record;
            if record.archived_at_ms.is_some() || record.is_janitor {
                return None;
            }
            let library_id = format!("agent:{}", record.agent_id);
            let &(artifact_count, latest) = counts.direct.get(&library_id)?;
            Some(json!(Row {
                library_id,
                parent_library_id: None,
                kind: "agent".into(),
                name: record.persona.clone(),
                description: String::new(),
                icon: "person.crop.circle".into(),
                color: "ink".into(),
                agent_id: Some(record.agent_id.clone()),
                session: Some(record.session.clone()),
                artifact_count,
                latest_artifact_at: Some(latest),
                created_at: record.created_at_ms,
                updated_at: latest,
                archived_at: None,
            }))
        }));
    }
    if all {
        for row in &mut rows {
            let branch = row["library_id"]
                .as_str()
                .and_then(|id| counts.branch.get(id))
                .copied()
                .unwrap_or(0);
            row["branch_artifact_count"] = json!(branch);
            if row["kind"] == "custom" {
                row["total_artifact_count"] = json!(branch);
            }
        }
    }
    rows.sort_by_cached_key(|row| {
        (
            row["kind"] == "agent",
            std::cmp::Reverse(row["latest_artifact_at"].as_i64()),
            row["name"].as_str().map(str::to_lowercase),
            row["library_id"].as_str().map(str::to_owned),
        )
    });
    Ok(rows)
}

async fn list(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let all = memberships(&query)?;
    let include_agents = flag(&query, "include_agents", true)?;
    let include_archived = flag(&query, "include_archived", false)?;
    let reader = reader_of(&app, Some(&principal), &headers).await?;
    load_owners(&app, &reader, "").await?;
    let directory = app.fleet.directory();
    let rows = listed_rows(
        &directory,
        directory.makers().chain(&directory.janitors),
        &reader,
        include_agents,
        include_archived,
        all,
    )?;
    let mut answer = Json(json!({"libraries": rows})).into_response();
    // The privacy guard judges no reader for this route: the list is made for one here, and
    // its tag is that reader's (`tagged`).
    let limited = matches!(
        principal,
        Principal::Device {
            scope: crate::pairing::Scope::Limited,
            ..
        }
    );
    answer
        .extensions_mut()
        .insert(crate::tagged::Caller { reader, limited });
    Ok(answer)
}

// Once a request can write, retain its lock until the fleet and agent actors reply,
// including when the HTTP client disconnects.
pub(super) async fn committed<T: Send + 'static>(
    op: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::spawn(op).await.map_err(|_| {
        refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "artifact library change interrupted",
        )
    })?
}

async fn create(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Json(fields): Json<Fields>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    events::full(&principal)?;
    committed(async move {
        let _guard = app.library_cache.library_writes.lock().await;
        let mut libraries = catalog(&app.fleet.directory())?;
        let requested = fields.library_id.clone().unwrap_or_default();
        let now = app.clock.now_ms();
        let parent = fields.parent_library_id.clone().flatten();
        let mut row = Row {
            library_id: requested,
            parent_library_id: library_tree::placed(&libraries, None, parent.as_deref())?,
            kind: "custom".into(),
            name: String::new(),
            description: String::new(),
            icon: "folder".into(),
            color: "moss".into(),
            agent_id: None,
            session: None,
            artifact_count: 0,
            latest_artifact_at: None,
            created_at: now,
            updated_at: now,
            archived_at: None,
        };
        fields.apply(&mut row)?;
        if row.library_id.is_empty() {
            row.library_id = generated_id(&row.name, &libraries);
        } else {
            custom_id(&row.library_id)?;
            reject_received(&row.library_id)?;
            if libraries.contains_key(&row.library_id) {
                return Err(refused(
                    StatusCode::CONFLICT,
                    "artifact library ID already exists",
                ));
            }
        }
        let id = row.library_id.clone();
        libraries.insert(
            id.clone(),
            Stored {
                row,
                owners: BTreeSet::new(),
            },
        );
        save(&app, &libraries).await?;
        notify(&app);
        let row = library_tree::shown(&Tree::of(&libraries), &libraries[&id].row, &BTreeMap::new());
        Ok((
            StatusCode::CREATED,
            Json(json!({"ok": true, "library": row})),
        ))
    })
    .await
}

async fn patch(
    State(app): State<App>,
    Path(id): Path<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(fields): Json<Fields>,
) -> Result<Json<Value>, ApiError> {
    events::full(&principal)?;
    reject_agent_namespace(&id)?;
    reject_received(&id)?;
    let reader = reader_of(&app, Some(&principal), &headers).await?;
    committed(async move {
        let _guard = app.library_cache.library_writes.lock().await;
        let mut libraries = catalog(&app.fleet.directory())?;
        if !libraries.contains_key(&id) {
            return Err(missing());
        }
        let moved = match &fields.parent_library_id {
            Some(parent) => Some(library_tree::placed(
                &libraries,
                Some(&id),
                parent.as_deref(),
            )?),
            None => None,
        };
        let lib = libraries.get_mut(&id).ok_or_else(missing)?;
        fields.apply(&mut lib.row)?;
        if let Some(parent) = moved {
            lib.row.parent_library_id = parent;
        }
        lib.row.updated_at = app.clock.now_ms().max(lib.row.updated_at + 1);
        let tree = Tree::of(&libraries);
        let listing = Listing {
            library_id: id.clone(),
            sublibraries: tree.below(&id).into_iter().map(str::to_owned).collect(),
            ..Listing::default()
        };
        load_listed(&app, &reader, &listing).await?;
        save(&app, &libraries).await?;
        notify(&app);
        let directory = app.fleet.directory();
        let counts = counts(
            directory.makers().chain(&directory.janitors),
            &reader,
            &tree,
            &libraries,
            false,
        )
        .direct;
        let row = library_tree::shown(&tree, &libraries[&id].row, &counts);
        Ok(Json(json!({"ok": true, "library": row})))
    })
    .await
}

async fn delete(
    State(app): State<App>,
    Path(id): Path<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    events::full(&principal)?;
    reject_agent_namespace(&id)?;
    reject_received(&id)?;
    let reader = reader_of(&app, Some(&principal), &headers).await?;
    committed(async move {
        let _guard = app.library_cache.library_writes.lock().await;
        let mut libraries = catalog(&app.fleet.directory())?;
        let promoted = library_tree::promote_children(&mut libraries, &id, app.clock.now_ms());
        libraries.remove(&id).ok_or_else(missing)?;
        // Verify every assignment before changing any of them. The hint may also
        // name agents whose artifacts have since moved away.
        load_owners(&app, &Reader::Owner, &id).await?;
        let directory = app.fleet.directory();
        let mut holders = Vec::new();
        for member in directory.makers().chain(&directory.janitors) {
            let owned: Vec<_> = member
                .agent
                .view()
                .books
                .artifacts
                .artifacts()
                .filter(|artifact| {
                    artifact.deleted_at.is_none()
                        && (artifact.library_id == id
                            || artifact.memberships.extras().contains_key(&id))
                })
                .map(|artifact| (artifact.artifact_id.clone(), artifact.library_id == id))
                .collect();
            if !owned.is_empty() {
                if !may_read(&reader, &member.record) {
                    return Err(crate::bound_privacy::words_refused(&member.record.persona));
                }
                holders.push((member, owned));
            }
        }
        let mut reassigned = 0;
        for (member, owned) in holders {
            for (artifact_id, primary) in owned {
                let done = ask_agent(
                    member,
                    Want::Place {
                        artifact_id,
                        change: Placement::DeleteLibrary {
                            id: id.clone(),
                            home: home(&member.record),
                        },
                        expected: None,
                    },
                )
                .await?;
                reassigned += usize::from(primary && done.changed);
            }
        }
        save(&app, &libraries).await?;
        notify(&app);
        Ok(Json(
            json!({"ok": true, "library_id": id, "reassigned_count": reassigned,
                "promoted_library_ids": promoted}),
        ))
    })
    .await
}

// A library ID is optional on publication. Hold this guard through the agent append
// so a concurrent deletion cannot leave a newly assigned artifact without a library.
/// Makes the library Received where there is none, and remembers who owns what is in it.
pub(crate) async fn ensure_received(app: &App, holder: &str) -> Result<(), ApiError> {
    let _guard = app.library_cache.library_writes.lock().await;
    let mut libraries = catalog(&app.fleet.directory())?;
    let now = app.clock.now_ms();
    let stored = libraries
        .entry(RECEIVED.to_owned())
        .or_insert_with(|| Stored {
            row: Row {
                library_id: RECEIVED.to_owned(),
                parent_library_id: None,
                kind: "custom".into(),
                name: "Received".into(),
                description: String::new(),
                icon: "tray.and.arrow.down".into(),
                color: "moss".into(),
                agent_id: None,
                session: None,
                artifact_count: 0,
                latest_artifact_at: None,
                created_at: now,
                updated_at: now,
                archived_at: None,
            },
            owners: BTreeSet::new(),
        });
    if stored.owners.insert(holder.to_owned()) {
        save(app, &libraries).await?;
    }
    Ok(())
}

pub(crate) async fn assignment(
    app: &App,
    requested: Option<String>,
    agent: &str,
    remember: bool,
) -> Result<(Option<String>, Option<tokio::sync::OwnedMutexGuard<()>>), ApiError> {
    let Some(id) = requested else {
        return Ok((None, None));
    };
    let own = format!("agent:{agent}");
    let guard = app.library_cache.library_writes.clone().lock_owned().await;
    if id.is_empty() || id == own {
        return Ok((Some(own), Some(guard)));
    }
    reject_agent_namespace(&id)?;
    prepare_assignment(app, &id, agent, remember).await?;
    Ok((Some(id), Some(guard)))
}

async fn prepare_assignment(
    app: &App,
    id: &str,
    agent: &str,
    remember: bool,
) -> Result<(), ApiError> {
    reject_received(id)?;
    let mut libraries = catalog(&app.fleet.directory())?;
    let target = libraries.get_mut(id).ok_or_else(missing)?;
    if remember && target.owners.insert(agent.to_owned()) {
        save(app, &libraries).await?;
    }
    Ok(())
}

pub(super) fn routes() -> Router<App> {
    use axum::routing::get;
    Router::new()
        .route("/artifact-libraries", get(list).post(create))
        .route(
            "/artifact-libraries/{library_id}",
            axum::routing::patch(patch).post(patch).delete(delete),
        )
}
