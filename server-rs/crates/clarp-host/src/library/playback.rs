//! Where the user is in each audio artifact, kept on the Host so that every device goes on
//! from the same place.
//!
//! A player reports every few seconds, and an agent's log holds an artifact whole at each
//! change, so the place is a small record of its own. It is a preference of the user, not an
//! edit: the artifact's `updated_at` stays what it was.

use std::sync::atomic::{AtomicU64, Ordering};

use clarp_artifacts::playback::{PlaybackProgress, PlaybackReport, has_playback};

use super::*;

pub(crate) const KEPT: &[crate::kept::Kind] = &[crate::kept::Kind::book(
    PROGRESS,
    crate::kept::Key::Plain,
    crate::kept::fits::<PlaybackProgress>,
)
.when_read()];

const PROGRESS: &str = "artifact-playback-progress";

/// The path under an artifact its place is read and written at.
pub(super) const PATH: &str = "/playback-progress";

/// Every place kept, read from the store once and held for the rows of the library.
#[derive(Default)]
pub(super) struct Places {
    writes: tokio::sync::Mutex<()>,
    read: tokio::sync::OnceCell<()>,
    held: Mutex<HashMap<String, PlaybackProgress>>,
    revision: AtomicU64,
}

impl Places {
    /// Moves with every change, and is part of the key of each cached library answer.
    pub(super) fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    fn get(&self, artifact_id: &str) -> Option<PlaybackProgress> {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.get(artifact_id).cloned()
    }

    fn hold(&self, places: impl IntoIterator<Item = (String, PlaybackProgress)>) {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(places);
        // After the places: an answer cached under this revision has them.
        self.revision.fetch_add(1, Ordering::Release);
    }
}

async fn places(app: &App) -> Result<&Places, crate::agent::Unavailable> {
    let places = &app.library_cache.playback;
    places
        .read
        .get_or_try_init(|| async {
            let kept = app.fleet.kept_listed(PROGRESS).await?;
            places.hold(
                kept.into_iter()
                    .filter_map(|(id, stored)| Some((id, serde_json::from_slice(&stored).ok()?))),
            );
            Ok::<_, crate::agent::Unavailable>(())
        })
        .await?;
    Ok(places)
}

/// The places for rows about to be shown. The library is still shown when they cannot be read.
async fn places_for_rows(app: &App) -> Option<&Places> {
    match places(app).await {
        Ok(places) => Some(places),
        Err(why) => {
            app.fleet.unread(PROGRESS, &why.0);
            None
        }
    }
}

pub(super) async fn add_to_rows(app: &App, rows: &mut [Value]) {
    let listened = |row: &Value| row["type"].as_str().is_some_and(has_playback);
    if !rows.iter().any(listened) {
        return;
    }
    let Some(places) = places_for_rows(app).await else {
        return;
    };
    for row in rows.iter_mut().filter(|row| listened(row)) {
        if let Some(progress) = row["artifact_id"].as_str().and_then(|id| places.get(id)) {
            row["playback_progress"] = json!(progress);
        }
    }
}

pub(super) async fn add_to_selected(app: &App, items: &mut [PreparedArtifact]) {
    let listened =
        |item: &PreparedArtifact| item.artifact().is_some_and(|art| has_playback(&art.kind));
    if !items.iter().any(listened) {
        return;
    }
    let Some(places) = places_for_rows(app).await else {
        return;
    };
    for item in items.iter_mut().filter(|item| listened(item)) {
        item.playback = places.get(&item.artifact_id);
    }
}

/// The agent whose audio this is, where the caller may read it: found and refused as
/// `GET /artifacts/<id>` does. The privacy guard sees reads alone, so a write is judged here.
async fn audio_maker(
    app: &App,
    id: &str,
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<Arc<Member>, ApiError> {
    let reader = crate::bound_privacy::reader_of(app, Some(principal), headers).await?;
    let mut fleet = Fleet::of(app);
    if fleet.holder(id, false).is_none() {
        libraries::load_owners(app, &reader, "").await?;
        fleet = Fleet::of(app);
    }
    let member = fleet
        .holder(id, false)
        .ok_or_else(|| refused(StatusCode::NOT_FOUND, "artifact not found"))?;
    if !crate::bound_privacy::may_read(&reader, &member.record) {
        return Err(crate::bound_privacy::words_refused(&member.record.persona));
    }
    let view = member.agent.view();
    if !view
        .books
        .artifacts
        .get(id)
        .is_some_and(|artifact| has_playback(&artifact.kind))
    {
        return Err(refused(
            StatusCode::BAD_REQUEST,
            "only audio artifacts have playback progress",
        ));
    }
    Ok(member.clone())
}

/// The agent whose audio this is, for a report that it is listened to: from the user's own
/// devices with full access, or from an agent in its own name, whose stretches are kept under
/// that name and never under a device of the user's.
pub(super) async fn listened_by_user(
    app: &App,
    id: &str,
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<(Arc<Member>, String), ApiError> {
    events::full(principal)?;
    let refusal = || {
        refused(
            StatusCode::FORBIDDEN,
            "playback progress comes from the user's own devices",
        )
    };
    let what = format!("report playback of {id}");
    let by = crate::controls::owner_or_agent(app, principal, headers, &what, true, refusal).await?;
    let from = match principal.device_id() {
        Some(device) => device.to_owned(),
        None if by == clarp_kernel::control::USER => "administrator".to_owned(),
        None => by,
    };
    Ok((audio_maker(app, id, principal, headers).await?, from))
}

/// `GET /artifacts/<id>/playback-progress`.
pub(super) async fn read(
    app: &App,
    id: &str,
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    audio_maker(app, id, principal, headers).await?;
    Ok(json!({ "playback_progress": places(app).await?.get(id) }))
}

/// `PUT /artifacts/<id>/playback-progress`: answered with the place that stands, which is the
/// kept one where this report is older.
pub(super) async fn write(
    app: &App,
    id: &str,
    body: &[u8],
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let (member, _) = listened_by_user(app, id, principal, headers).await?;
    let report = PlaybackReport::parse(&object(body)?)
        .map_err(|why| refused(StatusCode::BAD_REQUEST, why))?;
    let (app, id) = (app.clone(), id.to_owned());
    // Finished also when the device hangs up, so that what is held is what is stored.
    libraries::committed(async move {
        let places = places(&app).await?;
        let _turn = places.writes.lock().await;
        let current = places.get(&id);
        let now = app.clock.now_ms();
        let Some(next) = report.over(current.as_ref(), now) else {
            return Ok(json!({ "playback_progress": current, "changed": false }));
        };
        let stored = serde_json::to_vec(&next)
            .map_err(|why| refused(StatusCode::INTERNAL_SERVER_ERROR, why.to_string()))?;
        app.fleet.keep(PROGRESS, id.clone(), Some(stored)).await?;
        places.hold([(id.clone(), next.clone())]);
        app.hub.ephemeral(
            json!({
                "type": "artifact-playback-progress",
                "session": member.record.session,
                "agent_id": member.record.agent_id,
                "artifact_id": id,
                "playback_progress": next,
            }),
            now,
        );
        Ok(json!({ "playback_progress": next, "changed": true }))
    })
    .await
}
